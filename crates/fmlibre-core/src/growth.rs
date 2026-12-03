//! FM27 成长工具的定向读取：俱乐部、球队、球员与已同意的转会。
//!
//! 每次读取都从游戏自己给出的指针开始（训练经理的经理列表、俱乐部的球队列表），
//! 因此不会扫描整张表。唯一的例外是转会经理：在已读取的版本中，其静态指针位于
//! 训练经理之前一个固定距离；如果该检查失败，再按类名查找一次。
//!
//! 这些读取原本在 `fm27-game-read` 里，只使用 core 的公开 API；放在这里之后，
//! 布局知识（`Layout` 的字段偏移）与读取逻辑在同一处维护，成长工具只保留窗口需要的包装。

use std::collections::HashMap;
use std::sync::Mutex;

use fmlibre_mem::{Process, is_user_pointer};

use crate::details::POSITIONS;
use crate::locate::Manager;
use crate::players::PLAYABLE_RATING;
use crate::profile::{ContractLayout, PlayerLayout};
use crate::rtti;
use crate::session::Session;
use crate::text::{is_name_like, read_fm_string, read_name_entry};
use crate::{FmDate, PointerList};

/// 存档中最多允许列出的经理数量；超过这个数量说明训练经理不是编辑器能理解的对象。
const MOST_MANAGERS: u64 = 64;
/// 读取单个俱乐部时允许的最大球队数量；实际俱乐部通常只有几支球队。
const MOST_TEAMS: u64 = 16;
/// 转会经理的报价列表最多允许的条目数。
const MOST_OFFERS: u64 = 200_000;
/// 在目前已读取的版本中，转会经理的静态指针位于训练经理之前这个距离。
const TRAINING_TO_TRANSFER: u64 = 0x9C8;
/// 报价已同意、正在等待转会日期时的状态值。
const AGREED: u8 = 19;
/// 租借报价的类型值。
const LOAN: u8 = 1;
/// 生日最晚的合理年份，与校准使用同一个上限。
const LATEST_BIRTH_YEAR: u16 = 2100;

/// 俱乐部对象自身记录的俱乐部身份：UID、名称和地址；读取时不经过俱乐部总表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClubIdentity {
    pub uid: u32,
    pub name: String,
    pub address: u64,
}

/// 从某支球队的名单中读出的球员，不经过游戏的球员总表：只包含成长工具需要的字段，
/// 以及对象地址，这样后续写入时无需再次读取名单。
#[derive(Debug, Clone)]
pub struct TeamPlayer {
    pub uid: u32,
    pub name: String,
    pub date_of_birth: Option<FmDate>,
    pub current_ability: u16,
    pub potential_ability: i16,
    /// 俱乐部是否已将他挂牌出售，以及是否列入租借名单。
    pub transfer_listed: bool,
    pub loan_listed: bool,
    /// 他能踢的位置（评分至少为 [`PLAYABLE_RATING`]），按能力从高到低，使用 [`POSITIONS`] 的键。
    pub positions: Vec<&'static str>,
    /// 他目前效力的球队（指针可读时）；用于判断球员是否被租借到其他俱乐部。
    pub team: Option<u64>,
    /// 合同所属的球队（指针可读时）；用于识别租借在外的球员的雇主。
    pub employer_team: Option<u64>,
    pub address: u64,
    /// 该对象的人员区块偏移量（见 [`PlayerLayout::person_block_shifts`]）。
    pub shift: u64,
}

/// 游戏已同意、将在之后某天执行的转会或租借。
#[derive(Debug, Clone)]
pub struct AgreedMove {
    /// 球员，从报价指向的对象读取。
    pub player: TeamPlayer,
    pub uid: u32,
    pub name: String,
    /// 他加入的球队，以及目前雇用他的球队（没有时为 0）。
    pub buyer_team: u64,
    pub seller_team: u64,
    /// 游戏执行转会的日期。
    pub move_day: Option<FmDate>,
    /// 是否为租借。
    pub loan: bool,
}

/// 读取位于 `address` 的俱乐部，不经过俱乐部总表；对象不是俱乐部时返回 `None`。
pub fn club_at(session: &Session, address: u64) -> Option<ClubIdentity> {
    let c = &session.layout.club;
    if !is_user_pointer(address) {
        return None;
    }
    let uid = session.process.read_u32(address + c.uid).ok().filter(|&uid| uid != 0)?;
    let name = read_fm_string(&session.process, session.process.read_u64(address + c.name).ok()?)?;
    is_name_like(&name).then_some(ClubIdentity { uid, name, address })
}

/// 从训练经理的列表读取人类经理执教的俱乐部，只保留拥有自己球队的俱乐部。仅读取内存。
pub fn human_clubs(session: &Session) -> Result<Vec<ClubIdentity>, String> {
    let familiarity = session.layout.familiarity.as_ref().ok_or("this build does not place the training manager")?;
    let place = session.manager_place(Manager::Training).ok_or("the training manager was not found")?;
    let process = &session.process;
    let root = process.read_u64(session.plugin.base + place.rva).map_err(|error| error.to_string())?;
    if !is_user_pointer(root) {
        return Err("the training manager's pointer is not one the editor understands".to_owned());
    }
    let first = process.read_u64(root + familiarity.managers).map_err(|error| error.to_string())?;
    let last = process.read_u64(root + familiarity.managers + 8).map_err(|error| error.to_string())?;
    if !is_user_pointer(first) || last < first || last - first > 8 * MOST_MANAGERS {
        return Err("the training manager's list of managers is not one the editor understands".to_owned());
    }
    let mut clubs: Vec<ClubIdentity> = Vec::new();
    for at in (first..last).step_by(8) {
        let Ok(keeper) = process.read_u64(at) else {
            continue;
        };
        if !is_user_pointer(keeper) {
            continue;
        }
        let Ok(address) = process.read_u64(keeper + familiarity.club) else {
            continue;
        };
        let Some(club) = club_at(session, address) else {
            continue;
        };
        if clubs.iter().any(|seen| seen.address == club.address) {
            continue;
        }
        // 俱乐部会列出自己的球队，调用方随后会遍历这些球队。
        if team_objects_at(session, club.address, club.uid).is_ok_and(|teams| !teams.is_empty()) {
            clubs.push(club);
        }
    }
    if clubs.is_empty() && first != last {
        return Err("the training manager's clubs are not ones the editor understands".to_owned());
    }
    Ok(clubs)
}

/// 读取位于 `club`、UID 为 `uid` 的俱乐部的球队；每支球队都必须指回该俱乐部。
pub fn team_objects_at(session: &Session, club: u64, uid: u32) -> Result<Vec<u64>, String> {
    let (c, t) = (&session.layout.club, &session.layout.team);
    let not_a_club = || format!("the object is not the club with UID {uid}");
    if !is_user_pointer(club) || session.process.read_u32(club + c.uid).map_err(|error| error.to_string())? != uid {
        return Err(not_a_club());
    }
    let Some(list) = PointerList::read(&session.process, club + c.teams).map_err(|error| error.to_string())? else {
        return Ok(Vec::new());
    };
    if list.len() > MOST_TEAMS {
        return Err(not_a_club());
    }
    let teams = list.elements(&session.process).map_err(|error| error.to_string())?;
    for &team in &teams {
        if !is_user_pointer(team) || session.process.read_u64(team + t.club).map_err(|error| error.to_string())? != club
        {
            return Err(not_a_club());
        }
    }
    Ok(teams)
}

/// 读取该俱乐部运营的其他俱乐部的高级球队（例如 B 队），返回球队地址。
pub fn linked_team_addresses(session: &Session, club: u64) -> Vec<u64> {
    let (c, t) = (&session.layout.club, &session.layout.team);
    let Some(offset) = c.linked_teams else {
        return Vec::new();
    };
    let Ok(Some(list)) = PointerList::read(&session.process, club + offset) else {
        return Vec::new();
    };
    if list.len() > MOST_TEAMS {
        return Vec::new();
    }
    let Ok(entries) = list.elements(&session.process) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter(|&team| {
            if !is_user_pointer(team) {
                return false;
            }
            let Ok(owner) = session.process.read_u64(team + t.club) else {
                return false;
            };
            is_user_pointer(owner)
                && owner != club
                && session.process.read_u32(owner + c.uid).is_ok_and(|uid| uid != 0)
                && PointerList::read(&session.process, owner + c.teams).ok().flatten().is_some_and(|own| {
                    own.len() <= MOST_TEAMS && own.elements(&session.process).is_ok_and(|teams| teams.contains(&team))
                })
        })
        .collect()
}

/// 读取球队名单中的球员，从球员对象直接读取，不经过游戏的球员总表。
pub fn team_players(session: &Session, team: u64) -> Result<Vec<TeamPlayer>, String> {
    let Some(list) =
        PointerList::read(&session.process, team + session.layout.team.players).map_err(|error| error.to_string())?
    else {
        return Ok(Vec::new());
    };
    let objects = list.elements(&session.process).map_err(|error| error.to_string())?;
    let mut shifts: HashMap<u64, u64> = HashMap::new();
    Ok(objects
        .into_iter()
        .filter_map(|object| {
            read_player(&session.process, &session.layout.player, &session.layout.contract, object, &mut shifts)
        })
        .collect())
}

/// 把 `object` 当作球员读取，并按对象类名缓存找到的偏移量到 `shifts`。
pub fn read_player(
    process: &Process,
    p: &PlayerLayout,
    c: &ContractLayout,
    object: u64,
    shifts: &mut HashMap<u64, u64>,
) -> Option<TeamPlayer> {
    if !is_user_pointer(object) {
        return None;
    }
    let class = process.read_u64(object).ok()?;
    let shift = *shifts.entry(class).or_insert_with(|| person_shift(process, p, c, object));
    let at = |offset: u64| object + p.at(offset, shift);
    let uid = process.read_u32(at(p.uid)).ok().filter(|&uid| uid != 0)?;
    let u16_at =
        |offset: u64| process.read_bytes(at(offset), 2).ok().map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]));
    let u64_at = |offset: u64| process.read_u64(at(offset)).unwrap_or(0);
    let positions = process
        .read_bytes(at(p.positions), POSITIONS.len())
        .ok()
        .map(|bytes| {
            let mut ratings = [0u8; POSITIONS.len()];
            ratings.copy_from_slice(&bytes);
            natural_positions(&ratings)
        })
        .unwrap_or_default();
    let team = Some(u64_at(p.team)).filter(|&team| is_user_pointer(team));
    let contract = Some(u64_at(p.contract)).filter(|&contract| is_user_pointer(contract));
    let employer_team =
        contract.and_then(|contract| process.read_u64(contract + c.team).ok()).filter(|&team| is_user_pointer(team));
    let listing = contract
        .and_then(|contract| process.read_bytes(contract + c.listing, 1).ok())
        .and_then(|bytes| bytes.first().copied())
        .unwrap_or(0);
    let full_name = read_fm_string(process, u64_at(p.full_name));
    let (common, first, last) = (
        read_name_entry(process, u64_at(p.common_name)),
        read_name_entry(process, u64_at(p.first_name)),
        read_name_entry(process, u64_at(p.last_name)),
    );
    Some(TeamPlayer {
        uid,
        name: display_name(common, first, last, full_name.as_ref(), uid),
        date_of_birth: FmDate::from_raw(u16_at(p.date_of_birth)?, u16_at(p.date_of_birth + 2)?),
        current_ability: u16_at(p.current_ability)?,
        potential_ability: u16_at(p.potential_ability)? as i16,
        transfer_listed: listing & 1 != 0,
        loan_listed: listing & 2 != 0,
        positions,
        team,
        employer_team,
        address: object,
        shift,
    })
}

/// 读取游戏已同意、将在约定日期执行的转会和租借（状态为 19 的报价）。
pub fn agreed_moves(session: &Session) -> Result<Vec<AgreedMove>, String> {
    let Some(t) = session.layout.transfers.as_ref() else {
        return Ok(Vec::new());
    };
    let Some(manager) = transfer_manager(session, &t.manager_class) else {
        return Ok(Vec::new());
    };
    let offers = PointerList::read_up_to(&session.process, manager + t.offers, MOST_OFFERS)
        .map_err(|error| error.to_string())?
        .ok_or("the transfer manager's offers are not a list the editor understands")?;
    let transfer_class = rtti::mangled(&t.offer_class);
    let loan_class = t.loan.as_ref().map(|loan| rtti::mangled(&loan.offer_class));
    let identity = session.layout.player.identity();
    let today = session.game_date();
    let mut shifts: HashMap<u64, u64> = HashMap::new();
    let mut moves: Vec<AgreedMove> = Vec::new();
    for offer in offers.elements(&session.process).map_err(|error| error.to_string())? {
        if !is_user_pointer(offer) {
            continue;
        }
        let Ok(state) = session.process.read_bytes(offer + t.offer_state, 1) else {
            continue;
        };
        if state[0] != AGREED {
            continue;
        }
        // 平台能读出类名时，报价必须是转会或租借；读不出类名时，由状态和字段判断。
        if let Some(name) = rtti::class_of(&session.process, &session.plugin, offer)
            && name != transfer_class
            && loan_class.as_ref() != Some(&name)
        {
            continue;
        }
        let Ok(person) = session.process.read_u64(offer + t.offer_person) else {
            continue;
        };
        let Ok(buyer) = session.process.read_u64(offer + t.offer_buyer) else {
            continue;
        };
        // 报价指向球员的身份区块，该区块位于球员对象起始处偏移 `identity` 字节的位置。
        let Some(object) = person.checked_sub(identity).filter(|_| is_user_pointer(person)) else {
            continue;
        };
        if !is_user_pointer(buyer) {
            continue;
        }
        let seller = session.process.read_u64(offer + t.offer_seller).unwrap_or(0);
        let word = session.process.read_u32(offer + t.offer_move_day).unwrap_or(0);
        let move_day = FmDate::from_raw((word & 0xFFFF) as u16, (word >> 16) as u16);
        // 只有当转会日期仍在未来时，报价才算等待执行：游戏会在当天执行（状态 20），
        // 而遗留的已同意旧记录不属于即将发生的转会。
        if let Some(today) = today
            && move_day.is_none_or(|day| day <= today)
        {
            continue;
        }
        let Some(player) =
            read_player(&session.process, &session.layout.player, &session.layout.contract, object, &mut shifts)
                .filter(|player| player.uid != 0)
        else {
            continue;
        };
        let kind = session.process.read_bytes(offer + t.offer_kind, 1).map(|byte| byte[0]).unwrap_or(0);
        let (uid, name) = (player.uid, player.name.clone());
        moves.push(AgreedMove {
            player,
            uid,
            name,
            buyer_team: buyer,
            seller_team: seller,
            move_day,
            loan: kind == LOAN,
        });
    }
    // 同一名球员可能有多条已同意的报价；只保留日期最晚的一条。
    moves.sort_by_key(|moved| (moved.uid, std::cmp::Reverse(moved.move_day)));
    moves.dedup_by_key(|moved| moved.uid);
    Ok(moves)
}

/// 返回评分至少为 [`PLAYABLE_RATING`] 的位置，按评分从高到低排列。
fn natural_positions(ratings: &[u8; POSITIONS.len()]) -> Vec<&'static str> {
    let mut playable: Vec<(u8, usize)> =
        ratings.iter().enumerate().filter(|&(_, &r)| r >= PLAYABLE_RATING).map(|(i, &r)| (r, i)).collect();
    playable.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    playable.into_iter().map(|(_, i)| POSITIONS[i]).collect()
}

/// FM 显示的姓名：优先常用名，其次名 + 姓，再次完整姓名。
fn display_name(
    common: Option<String>,
    first: Option<String>,
    last: Option<String>,
    full: Option<&String>,
    uid: u32,
) -> String {
    common
        .or_else(|| match (first, last) {
            (Some(first), Some(last)) => Some(format!("{first} {last}")),
            (first, last) => first.or(last),
        })
        .or_else(|| full.cloned())
        .unwrap_or_else(|| format!("UID {uid}"))
}

/// 判断该对象的人员区块偏移：给每个候选打分，取得分最高的一个。
/// 分数相同时保留较小的偏移，普通球员因此优先。
fn person_shift(process: &Process, p: &PlayerLayout, c: &ContractLayout, object: u64) -> u64 {
    let mut best = (0, 0);
    for &shift in &p.person_block_shifts {
        let score = shift_score(process, p, c, object, shift);
        if score > best.0 {
            best = (score, shift);
        }
    }
    best.1
}

/// 某个候选偏移的可信度，0 表示基本可以排除。
///
/// 只有随人员区块移动的字段参与判断，因此不同候选会得到不同结果：
///
/// - 合同必须指回本对象的身份区块，这是最强判据：偏移读对时两个独立字段必然吻合；
/// - 生日必须是真实日期：一年中的第 1..=366 天，年份在合理范围内；
/// - 姓名片段只是辅助，不能单独决定结果。
fn shift_score(process: &Process, p: &PlayerLayout, c: &ContractLayout, object: u64, shift: u64) -> u32 {
    let at = |offset: u64| object + p.at(offset, shift);
    if !process.read_u32(at(p.uid)).is_ok_and(|uid| uid != 0) {
        return 0;
    }
    let mut score = 1;

    // 合同保存着身份区块的起始地址；读对偏移时它必须等于 object + identity + shift。
    if let Ok(contract) = process.read_u64(at(p.contract))
        && is_user_pointer(contract)
        && process.read_u64(contract + c.owner).is_ok_and(|owner| owner == object + p.identity() + shift)
    {
        score += 8;
    }

    // 生日是真实日期时加分：读错偏移通常得到 0、越界的日或荒唐的年份。
    // 与校准一致：`FmDate::from_raw` 校验日，年份上限为 [`LATEST_BIRTH_YEAR`]。
    if let Ok(bytes) = process.read_bytes(at(p.date_of_birth), 4)
        && let Some(born) =
            FmDate::from_raw(u16::from_le_bytes([bytes[0], bytes[1]]), u16::from_le_bytes([bytes[2], bytes[3]]))
        && born.year <= LATEST_BIRTH_YEAR
    {
        score += 4;
    }

    score + name_score(process, p, object, shift)
}

/// 在 `shift` 下能读出多少个像名字的姓名片段（完整姓名、名、姓）；UID 未设置时返回 0。
/// 单独看它并不可靠，只作为 [`shift_score`] 的辅助信号。
fn name_score(process: &Process, p: &PlayerLayout, object: u64, shift: u64) -> u32 {
    if !process.read_u32(object + p.at(p.uid, shift)).is_ok_and(|uid| uid != 0) {
        return 0;
    }
    let pointer_at = |offset: u64| process.read_u64(object + p.at(offset, shift)).unwrap_or(0);
    let named = |text: Option<String>| u32::from(text.is_some_and(|t| is_name_like(&t)));
    named(read_fm_string(process, pointer_at(p.full_name)))
        + named(read_name_entry(process, pointer_at(p.first_name)))
        + named(read_name_entry(process, pointer_at(p.last_name)))
}

/// 转会经理缓存：找到它时所属的插件基址，以及经理地址和 vtable；该基址下没找到时记录 `None`。
type KeptManager = Option<(u64, Option<(u64, u64)>)>;

/// 游戏中唯一的转会经理；只要 vtable 仍在就继续使用（读档后游戏会创建新的经理）。
/// 连类都找不到的基址也会记住，避免每次刷新都重复搜索。
fn transfer_manager(session: &Session, class: &str) -> Option<u64> {
    static KEPT: Mutex<KeptManager> = Mutex::new(None);
    let base = session.plugin.base;
    let mut kept = KEPT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((kept_base, found)) = *kept
        && kept_base == base
    {
        match found {
            Some((manager, vtable)) if session.process.read_u64(manager).ok() == Some(vtable) => {
                return Some(manager);
            }
            None => return None,
            // vtable 变了：游戏创建了新的经理，需要重新查找。
            Some(_) => {}
        }
    }
    let found = find_transfer_manager(session, class)
        .and_then(|manager| session.process.read_u64(manager).ok().map(|vtable| (manager, vtable)));
    *kept = Some((base, found));
    found.map(|(manager, _)| manager)
}

/// 查找转会经理：优先使用目前已读取版本中位于训练经理之前的静态指针；该检查失败时，
/// 再查找该类唯一的对象。
fn find_transfer_manager(session: &Session, class: &str) -> Option<u64> {
    let (process, plugin) = (&session.process, &session.plugin);
    let expected = rtti::mangled(class);
    let before_training = session
        .profile
        .as_ref()
        .and_then(|profile| profile.training_manager)
        .and_then(|rva| rva.checked_sub(TRAINING_TO_TRANSFER));
    if let Some(rva) = before_training
        && let Ok(manager) = process.read_u64(plugin.base + rva)
        && is_user_pointer(manager)
        && rtti::class_of(process, plugin, manager).is_some_and(|name| name == expected)
    {
        return Some(manager);
    }
    let vtables = rtti::vtables(process, plugin, class);
    if vtables.is_empty() {
        return None;
    }
    let objects = rtti::objects(process, plugin, &vtables).ok()?;
    let managers: Vec<u64> = objects.into_values().flatten().collect();
    match managers[..] {
        [one] => Some(one),
        _ => None,
    }
}
