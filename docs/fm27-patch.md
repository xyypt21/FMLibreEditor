# FM27 下游补丁说明

这个分支（`xyypt21/FMLibreEditor` 的 `develop`）在官方上游之上加了一层很小的下游补丁，
供 FM27 的成长工具使用。补丁不提交给上游 tozmoz，
只在本仓库维护。

## 基线与提交

- 基线：上游 `eb17f8f06007a570e550401358f6fa331bfb7610`（FM27 原先锁定的提交）。
- 分支：`develop`。
- 提交：

```text
01a5a06  Expose PointerList so targeted readers can walk the game's lists
b56fdd3  Add targeted FM27 reads to the core
f8f3c67  Fold the targeted reads into the club, player, squad and transfer modules
```

前两个提交先公开了 `PointerList`，再把 FM27 的定向读取整体搬进 core；第三个提交把这些读取
拆回各自的领域模块，并删掉搬迁过程中产生的重复实现。最终没有遗留 `growth.rs`。

## 为什么需要这些补丁

FM27 的成长窗口只读取少量对象：

- 人类经理执教的俱乐部；
- 俱乐部的球队与关联球队（B 队）；
- 某支球队名单里的球员；
- 游戏已同意、尚未执行的转会和租借。

上游的对应读取都是批量接口：

- `read_clubs` 读取整张俱乐部表；
- `read_players` 读取整张球员表；
- `squad::team_objects` / `linked_teams` 需要 `ClubSummary` / `ClubIndex`，而索引来自全量读取；
- 没有读取“已同意报价”的接口。

因此补丁在 core 内新增按地址读取的入口，全部从游戏自己给出的指针出发，不扫描全表。补丁只使用
现有的 layout 字段，没有新增 profile/TOML 配置。

## 改动明细

### `crates/fmlibre-core/src/transfer.rs`

**公开 `PointerList`**

把 `PointerList` 及其读取方法从私有改为公开，并补上 `is_empty`：

```rust
pub struct PointerList { /* begin, end, capacity */ }

impl PointerList {
    pub fn read(process: &Process, header: u64) -> Result<Option<Self>, MoveError>;
    pub fn read_or_empty(process: &Process, header: u64) -> Result<Option<Self>, MoveError>;
    pub fn read_up_to(process: &Process, header: u64, longest: u64) -> Result<Option<Self>, MoveError>;
    pub fn len(&self) -> u64;
    pub fn is_empty(&self) -> bool;
    pub fn elements(&self, process: &Process) -> Result<Vec<u64>, MoveError>;
}
```

列表头是 24 字节的 `(begin, end, capacity)`，小端 `u64`；`elements` 按 8 字节读出元素。
下游因此可以直接遍历球队、球员、报价等列表，而不必复制这段解析逻辑。

**读取已同意的转会与租借**

游戏把所有转会谈判都存成“报价”对象，挂在一个报价列表上，这个列表属于唯一的转会经理。
列表里大部分报价是待回复、已拒绝或已过期，只有 **state = 19** 表示双方已同意、等待到约定
日期执行。

这里并不是扫描数据库：只读取转会经理自己的报价列表，从中筛出 state = 19 的少数报价。

```rust
pub struct AgreedMove {
    pub player: TeamPlayer,
    pub uid: u32,
    pub name: String,
    pub buyer_team: u64,
    pub seller_team: u64,
    pub move_day: Option<FmDate>,
    pub loan: bool,
}

impl Session {
    pub fn agreed_moves(&self) -> Result<Vec<AgreedMove>, MoveError>;
}
```

读取步骤：

1. 找到转会经理（见下文），读它的报价列表；
2. 逐个报价读 state，不是 19 的直接跳过；
3. state 是 19 时，校验报价是转会还是租借；
4. 读球员、买方、卖方和执行日期；
5. 执行日期必须晚于游戏当前日期，避免把当天已执行或遗留的旧记录算进来；
6. 同一球员有多条已同意报价时，只保留移动日期最晚的一条。

昂贵的操作（按类名找对象、反推球员、读取球员字段）只发生在 state = 19 的少数报价上，
所以遍历整份报价列表的代价很小。

`MoveError::NoTransfers` 用于转会经理或报价列表不可理解的情况。

转会经理查找有两个来源：

1. 已读取版本中，转会经理的静态指针位于训练经理之前固定距离 `0x9C8`；先按这个关系读，
   再用 `rtti::class_of` 校验类名；
2. 校验失败时，用 `rtti::vtables` + `rtti::objects` 按类名查找唯一对象。

查找结果按插件基址、经理地址和 vtable 缓存；vtable 变化（例如读档后游戏重建经理）时自动重找。
只对 state = 19 的少量报价做 RTTI 校验，避免每次刷新都扫描插件。

### `crates/fmlibre-core/src/clubs.rs`

**新增按地址读取俱乐部**

```rust
pub struct ClubIdentity {
    pub uid: u32,
    pub name: String,
    pub address: u64,
}

impl Session {
    pub fn club_at(&self, address: u64) -> Option<ClubIdentity>;
    pub fn human_clubs(&self) -> Result<Vec<ClubIdentity>, String>;
}
```

- `club_at` 直接读俱乐部对象的 UID 和名称，不经过俱乐部总表；
- `human_clubs` 从训练经理的经理列表出发，取每名经理执教的俱乐部，只保留拥有自己球队的俱乐部；
- 经理列表数量上限为 `MOST_MANAGERS = 64`，超过则视为对象不可理解；
- 返回 `String` 错误，保留 FM27 原有的提示文本。

### `crates/fmlibre-core/src/players.rs`

**新增单球员读取**

```rust
pub struct TeamPlayer { /* 见下 */ }

pub(crate) fn read_player(
    process: &Process,
    p: &PlayerLayout,
    c: &ContractLayout,
    object: u64,
    shifts: &mut HashMap<u64, u64>,
) -> Option<TeamPlayer>;
```

`TeamPlayer` 只包含成长工具需要的字段：UID、姓名、生日、CA/PA、挂牌与租借状态、可踢位置、
当前球队、合同所属球队、对象地址与人员区块偏移。它不依赖球员总表。

**统一人员区块偏移的判定**

上游原先的 `person_shift` 只看姓名能否解析。补丁把它扩展为给每个候选偏移打分：

- 合同必须指回本对象的身份区块（`contract + owner == object + identity + shift`），加分最多；
- 生日必须是真实日期，年份不超过 `LATEST_BIRTH_YEAR = 2100`；
- 姓名片段作为辅助信号。

`person_shift` 的签名因此增加 `&ContractLayout`：

```rust
pub(crate) fn person_shift(
    process: &Process,
    p: &PlayerLayout,
    c: &ContractLayout,
    object: u64,
) -> u64;
```

这一改动同时影响 `read_players`、`health.rs` 和 `edit.rs` 的调用点：批量读取现在也用同一套
更强的判据。姓名信号仍然保留，所以偏移判定只会更稳，不会因此漏掉原本能识别的球员。

### `crates/fmlibre-core/src/squad.rs`

**按地址读取球队**

```rust
impl Session {
    pub fn team_objects_at(&self, club: u64, uid: u32) -> Result<Vec<u64>, MoveError>;
    pub fn team_players(&self, team: u64) -> Result<Vec<TeamPlayer>, MoveError>;
}
```

- `team_objects_at` 与原来的 `team_objects` 逻辑相同，只是入参是俱乐部地址和 UID，不要求
  `ClubSummary`；每支球队都必须指回该俱乐部；
- `team_objects(&ClubSummary)` 改为委托 `team_objects_at`，因此也经过了一致的俱乐部指针检查；
- `team_players` 读取球队名单，逐个交给 `players::read_player`，不经过球员总表。

**关联球队（B 队）**

```rust
impl Session {
    pub fn linked_team_addresses(&self, club: u64) -> Vec<u64>;
}
```

新增私有的 `linked_team_entries`，统一完成校验并返回
`(球队地址, 所属俱乐部地址, UID, 在所属俱乐部球队列表中的位置)`：

- 球队必须指向另一个俱乐部；
- 该俱乐部必须有非零 UID；
- 球队必须出现在所属俱乐部自己的球队列表里。

`linked_team_addresses` 只取球队地址；原有的 `linked_teams(&ClubSummary, &ClubIndex)` 改为复用
同一份校验，再按 UID 从 `ClubIndex` 取出 `ClubSummary` 和位置。这样两处不再各写一遍关联球队的
判断逻辑。

### `crates/fmlibre-core/src/lib.rs`

导出新增的公开类型：

- `ClubIdentity`
- `TeamPlayer`
- `AgreedMove`
- `PointerList`

### `crates/fmlibre-core/src/edit.rs`、`health.rs`

跟随 `person_shift` 的新签名传入 `ContractLayout`。除此之外没有改动这两个模块的行为。

## FM27 如何使用

FM27 的 `fm27-game-read` 不再包含读取实现，只保留连接和日期格式化，并重新导出类型。
六个读取都是 `Session` 的固有方法：

```rust
session.club_at(address);
session.human_clubs()?;
session.team_objects_at(club, uid)?;
session.linked_team_addresses(club);
session.team_players(team)?;
session.agreed_moves()?;
```

## 验证

在 `develop` 分支上：

```text
cargo fmt --all -- --check
cargo clippy -p fmlibre-core --all-targets -- -D warnings
cargo test -p fmlibre-core
```

251 个测试通过，clippy 无警告。

## 与上游同步

```powershell
git fetch upstream
git rebase upstream/main
cargo fmt --all -- --check
cargo clippy -p fmlibre-core --all-targets -- -D warnings
cargo test -p fmlibre-core
git push --force-with-lease origin develop
```

补丁面集中在：

- `transfer.rs` 的 `PointerList` 可见性与已同意转会读取；
- `clubs.rs` / `players.rs` / `squad.rs` 的新增读取；
- `person_shift` 的签名和判据。

冲突通常落在 `transfer.rs` 的 `PointerList` 附近，以及 `players.rs` 的 `person_shift` 调用点。
如果上游已经提供同类接口，优先删除本仓库的重复实现，改为调用上游接口。

## 回退

补丁不影响上游原有行为，回退只需把 FM27 的依赖指回上游提交，并删除本分支的三个提交。
没有写入逻辑，也没有改动游戏数据，回退不会留下状态。
