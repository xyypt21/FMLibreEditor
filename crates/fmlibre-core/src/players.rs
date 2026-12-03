use std::collections::HashMap;

use fmlibre_mem::{Module, Process, is_user_pointer};
use serde::Serialize;

use crate::calibrate::ArrayRef;
use crate::date::FmDate;
use crate::details::{ATTRIBUTE_GROUPS, Attribute, POSITIONS};
use crate::filter::attribute_keys;
use crate::index::{Listed, SearchIndex};
use crate::profile::{ContractLayout, Layout, PlayerLayout};
use crate::text::{Memo, display_name, is_name_like, read_fm_string, read_name_entry};
use crate::youth_intake::MADE_BY_GAME;

/// The fields shown in player lists.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerSummary {
    pub uid: u32,
    /// Display name: the common name if set, otherwise first and last name.
    pub name: String,
    /// Full birth name, when FM stores one.
    pub full_name: Option<String>,
    pub date_of_birth: Option<FmDate>,
    /// Age on the in-game date, when both dates are known.
    pub age: Option<u16>,
    pub nation: Option<String>,
    /// The nation's UID, e.g. for its flag.
    pub nation_uid: Option<u32>,
    /// Address of the nation object, which the nation field points at.
    #[serde(skip)]
    pub nation_address: u64,
    pub club: Option<String>,
    /// The club's UID, e.g. for its logo.
    pub club_uid: Option<u32>,
    /// Positions rated 15 or more (see [`crate::POSITIONS`] keys), best first.
    pub positions: Vec<&'static str>,
    pub contract_expires: Option<FmDate>,
    pub current_ability: u16,
    pub potential_ability: i16,
    /// All 15 position ratings, in [`crate::POSITIONS`] order.
    #[serde(skip)]
    pub position_ratings: [u8; 15],
    /// The attributes as FM shows them (1–20), in [`crate::ATTRIBUTE_GROUPS`] order, for the list's filters; 0 for
    /// one the layout does not place.
    #[serde(skip)]
    pub attributes: Vec<u8>,
    /// Whether his club has put him on the transfer list, and on the loan list.
    #[serde(skip)]
    pub transfer_listed: bool,
    #[serde(skip)]
    pub loan_listed: bool,
    /// His transfer value in pounds, where the layout places it (see [`PlayerLayout::transfer_value`]).
    #[serde(skip)]
    pub transfer_value: Option<i32>,
    /// Whether this is a woman, for the list's filter; unknown where the layout does not place the gender flags.
    #[serde(skip)]
    pub woman: Option<bool>,
    /// Whether the game made him (a newgen), for the list's filter and the youth intakes; unknown where the layout does
    /// not place the game's mark (see [`PlayerLayout::made_by_game`]).
    #[serde(skip)]
    pub made_by_game: Option<bool>,
    /// Address of the player object in the game process.
    #[serde(skip)]
    pub address: u64,
    /// How far this object's person block is shifted (see [`PlayerLayout::person_block_shifts`]).
    #[serde(skip)]
    pub shift: u64,
}

impl Listed for PlayerSummary {
    fn uid(&self) -> u32 {
        self.uid
    }

    fn names(&self) -> String {
        match &self.full_name {
            Some(full) => format!("{} {full}", self.name),
            None => self.name.clone(),
        }
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    fn rank(&self) -> i32 {
        i32::from(self.current_ability)
    }
}

impl PlayerSummary {
    /// Takes what changes as the game moves on and the records of a career follow (his abilities, transfer value and
    /// attributes) from `now`, the same player read again from the same object; nothing from another.
    pub fn take_values(&mut self, now: &PlayerSummary) {
        if now.uid != self.uid || now.address != self.address {
            return;
        }
        self.current_ability = now.current_ability;
        self.potential_ability = now.potential_ability;
        self.transfer_value = now.transfer_value;
        self.attributes.clone_from(&now.attributes);
    }
}

/// Players with a search index over their names.
pub type PlayerIndex = SearchIndex<PlayerSummary>;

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

/// Reads every player in the players array; ages are computed for `today`. Only reads memory.
pub fn read_players(
    process: &Process,
    module: &Module,
    array: &ArrayRef,
    layout: &Layout,
    today: Option<FmDate>,
) -> fmlibre_mem::Result<Vec<PlayerSummary>> {
    let p = &layout.player;
    let c = &layout.contract;
    let (begin, count) = array.locate(process, module)?;
    let pointers = process.read_bytes(begin, (count * 8) as usize)?;
    let plain_len = p.end() as usize;
    let mut buf = Vec::with_capacity(plain_len + p.max_shift() as usize);
    let mut contract_buf = vec![0u8; c.end() as usize];
    let attribute_offsets: Vec<Option<u64>> =
        attribute_keys(ATTRIBUTE_GROUPS).map(|key| p.attributes.get(key).copied()).collect();

    // The person-block shift is a property of the object's class, so decide it once per vtable.
    let mut shifts: HashMap<u64, u64> = HashMap::new();
    // Many players share first names, clubs and nations; resolve each pointer once.
    let mut names = Memo::default();
    let mut clubs = Memo::default();
    let mut club_uids: HashMap<u64, Option<u32>> = HashMap::new();
    let mut nations = Memo::default();
    let mut nation_uids: HashMap<u64, Option<u32>> = HashMap::new();

    let mut players = Vec::with_capacity(count as usize);
    for chunk in pointers.as_chunks::<8>().0 {
        let object = u64::from_le_bytes(*chunk);
        if !is_user_pointer(object) {
            continue;
        }
        buf.resize(plain_len, 0);
        if process.read_into(object, &mut buf).is_err() {
            continue;
        }
        let class = u64::from_le_bytes(buf[..8].try_into().expect("8 bytes"));
        let shift = *shifts.entry(class).or_insert_with(|| person_shift(process, p, c, object));
        if shift > 0 {
            buf.resize(plain_len + shift as usize, 0);
            if process.read_into(object, &mut buf).is_err() {
                continue;
            }
        }

        let at = |offset: u64| p.at(offset, shift) as usize;
        let u16_at = |offset: u64| u16::from_le_bytes([buf[at(offset)], buf[at(offset) + 1]]);
        let u32_at = |offset: u64| u32::from_le_bytes(buf[at(offset)..at(offset) + 4].try_into().expect("4 bytes"));
        let u64_at = |offset: u64| u64::from_le_bytes(buf[at(offset)..at(offset) + 8].try_into().expect("8 bytes"));

        let uid = u32_at(p.uid);
        let full_name = read_fm_string(process, u64_at(p.full_name));
        let mut name_part = |offset| names.get(u64_at(offset), |entry| read_name_entry(process, entry));
        let (common, first, last) = (name_part(p.common_name), name_part(p.first_name), name_part(p.last_name));
        let name = display_name(common, first, last, full_name.as_ref(), uid);

        let team = u64_at(p.team);
        let club = clubs.get(team, |team| club_of_team(process, layout, team));
        let club_uid = *club_uids.entry(team).or_insert_with(|| club_uid_of_team(process, layout, team));
        let nation_ptr = u64_at(p.nation);
        let nation = nations.get(nation_ptr, |nation| nation_name(process, layout, nation));
        let nation_uid = *nation_uids.entry(nation_ptr).or_insert_with(|| nation_uid(process, layout, nation_ptr));

        let date_of_birth = FmDate::from_raw(u16_at(p.date_of_birth), u16_at(p.date_of_birth + 2));
        let mut position_ratings = [0u8; POSITIONS.len()];
        position_ratings.copy_from_slice(&buf[at(p.positions)..at(p.positions) + POSITIONS.len()]);
        let attributes = attribute_offsets
            .iter()
            .map(|offset| offset.map_or(0, |offset| Attribute::from_raw(buf[at(offset)]).value))
            .collect();
        // The contract in one read: its end date, and the listings.
        let contract = u64_at(p.contract);
        let has_contract = is_user_pointer(contract) && process.read_into(contract, &mut contract_buf).is_ok();
        let contract_u16 =
            |offset: u64| u16::from_le_bytes([contract_buf[offset as usize], contract_buf[offset as usize + 1]]);
        let contract_expires =
            has_contract.then(|| FmDate::from_raw(contract_u16(c.expires), contract_u16(c.expires + 2))).flatten();
        let listing = if has_contract { contract_buf[c.listing as usize] } else { 0 };
        players.push(PlayerSummary {
            uid,
            name,
            full_name,
            date_of_birth,
            age: date_of_birth.zip(today).and_then(|(born, today)| born.age_on(today)),
            nation_uid: nation.as_ref().and(nation_uid),
            nation,
            nation_address: nation_ptr,
            club_uid: club.as_ref().and(club_uid),
            club,
            positions: natural_positions(&position_ratings),
            contract_expires,
            current_ability: u16_at(p.current_ability),
            potential_ability: u16_at(p.potential_ability) as i16,
            position_ratings,
            attributes,
            transfer_listed: listing & 1 != 0,
            loan_listed: listing & 2 != 0,
            transfer_value: p.transfer_value.map(|offset| u32_at(offset) as i32),
            woman: p.gender.map(|offset| is_woman(buf[at(offset)])),
            made_by_game: p.made_by_game.map(|offset| buf[at(offset)] & MADE_BY_GAME != 0),
            address: object,
            shift,
        });
    }
    Ok(players)
}

/// 把 `object` 当作球员读取，并按对象类名缓存找到的偏移量到 `shifts`。
pub(crate) fn read_player(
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

/// A nation as the editor offers it for a person's nation field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Nation {
    /// Address of the nation object: what a nation field holds.
    pub address: u64,
    /// For its flag.
    pub uid: Option<u32>,
    pub name: String,
}

/// The nations `people` belong to, given as (nation address, name, UID): each once, by name, accents and case
/// ignored. A nation without a name is left out; the game names every nation that has people.
pub fn nations<'a>(people: impl IntoIterator<Item = (u64, Option<&'a str>, Option<u32>)>) -> Vec<Nation> {
    let mut seen: HashMap<u64, Nation> = HashMap::new();
    for (address, name, uid) in people {
        if let Some(name) = name.filter(|_| is_user_pointer(address)) {
            seen.entry(address).or_insert_with(|| Nation { address, uid, name: name.to_owned() });
        }
    }
    let mut out: Vec<Nation> = seen.into_values().collect();
    out.sort_by_cached_key(|nation| (crate::text::fold(&nation.name), nation.address));
    out
}

/// Whether the gender flags of a player or member of staff (see [`crate::PlayerLayout::gender`]) are a woman's. The
/// flag 0x10 is set for every player of a women's club and for no player of a men's club; among staff, for women, and
/// not for the men who work for women's clubs. The other flags are not known.
pub fn is_woman(flags: u8) -> bool {
    flags & 0x10 != 0
}

/// Rating from which FM calls a position one the player can play ("accomplished").
pub const PLAYABLE_RATING: u8 = 15;

/// 生日最晚的合理年份，与校准使用同一个上限。
const LATEST_BIRTH_YEAR: u16 = 2100;

/// Positions rated at least [`PLAYABLE_RATING`], best first.
pub(crate) fn natural_positions(ratings: &[u8; POSITIONS.len()]) -> Vec<&'static str> {
    let mut playable: Vec<(u8, usize)> =
        ratings.iter().enumerate().filter(|&(_, &r)| r >= PLAYABLE_RATING).map(|(i, &r)| (r, i)).collect();
    playable.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    playable.into_iter().map(|(_, i)| POSITIONS[i]).collect()
}

/// The name of the club a team belongs to.
pub(crate) fn club_of_team(process: &Process, layout: &Layout, team: u64) -> Option<String> {
    let club = process.read_u64(team + layout.team.club).ok()?;
    read_fm_string(process, process.read_u64(club + layout.club.name).ok()?)
}

/// The UID of the club a team belongs to.
pub(crate) fn club_uid_of_team(process: &Process, layout: &Layout, team: u64) -> Option<u32> {
    if !is_user_pointer(team) {
        return None;
    }
    let club = process.read_u64(team + layout.team.club).ok().filter(|&club| is_user_pointer(club))?;
    process.read_u32(club + layout.club.uid).ok()
}

/// The name of a nation object.
pub(crate) fn nation_name(process: &Process, layout: &Layout, nation: u64) -> Option<String> {
    read_fm_string(process, process.read_u64(nation + layout.nation.name).ok()?)
}

/// The UID of a nation object, e.g. for its flag.
pub(crate) fn nation_uid(process: &Process, layout: &Layout, nation: u64) -> Option<u32> {
    is_user_pointer(nation).then(|| process.read_u32(nation + layout.nation.uid).ok()).flatten()
}

/// 判断该对象的人员区块偏移：给每个候选打分，取得分最高的一个。
/// 分数相同时保留较小的偏移，普通球员因此优先。
pub(crate) fn person_shift(process: &Process, p: &PlayerLayout, c: &ContractLayout, object: u64) -> u64 {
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

/// How many of a player's name parts (full name, first, last) decode under `shift`;
/// zero when the UID is unset.
pub(crate) fn name_score(process: &Process, p: &PlayerLayout, object: u64, shift: u64) -> u32 {
    if !process.read_u32(object + p.at(p.uid, shift)).is_ok_and(|uid| uid != 0) {
        return 0;
    }
    let pointer_at = |offset: u64| process.read_u64(object + p.at(offset, shift)).unwrap_or(0);
    let named = |text: Option<String>| u32::from(text.is_some_and(|t| is_name_like(&t)));
    named(read_fm_string(process, pointer_at(p.full_name)))
        + named(read_name_entry(process, pointer_at(p.first_name)))
        + named(read_name_entry(process, pointer_at(p.last_name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(uid: u32, address: u64, ability: u16, attribute: u8) -> PlayerSummary {
        PlayerSummary {
            uid,
            name: "A".to_owned(),
            full_name: None,
            date_of_birth: None,
            age: Some(20),
            nation: None,
            nation_uid: None,
            club: Some("Club".to_owned()),
            club_uid: Some(9),
            positions: vec!["st"],
            contract_expires: None,
            current_ability: ability,
            potential_ability: 150,
            position_ratings: [1; POSITIONS.len()],
            nation_address: 0,
            attributes: vec![attribute; ATTRIBUTE_GROUPS.iter().map(|(_, keys)| keys.len()).sum()],
            transfer_listed: false,
            loan_listed: false,
            transfer_value: Some(1_000),
            woman: None,
            made_by_game: None,
            address,
            shift: 0,
        }
    }

    #[test]
    fn a_list_row_takes_the_values_read_again() {
        let mut listed = summary(7, 0x1000, 120, 10);
        let mut now = summary(7, 0x1000, 126, 12);
        now.potential_ability = 155;
        now.transfer_value = Some(2_000);
        now.club = Some("Another".to_owned());
        listed.take_values(&now);
        assert_eq!((listed.current_ability, listed.potential_ability, listed.transfer_value), (126, 155, Some(2_000)));
        assert_eq!(listed.attributes, now.attributes);
        // Only the values the records follow: the club stays as the lists read it.
        assert_eq!(listed.club.as_deref(), Some("Club"));
        // Another object, or another player, gives nothing.
        let mut other = summary(7, 0x1000, 120, 10);
        other.take_values(&summary(7, 0x2000, 140, 15));
        other.take_values(&summary(8, 0x1000, 140, 15));
        assert_eq!((other.current_ability, other.attributes[0]), (120, 10));
    }

    #[test]
    fn nations_are_listed_once_by_name() {
        let people = [
            (0x2_0000, Some("Türkiye"), Some(1)),
            (0x3_0000, Some("Brazil"), Some(2)),
            (0x2_0000, Some("Türkiye"), Some(1)),
            (0x4_0000, None, Some(3)),
            (0, Some("Nowhere"), None),
            (0x5_0000, Some("Österreich"), Some(4)),
        ];
        let names: Vec<String> = nations(people).into_iter().map(|n| n.name).collect();
        assert_eq!(names, ["Brazil", "Österreich", "Türkiye"]);
    }
}
