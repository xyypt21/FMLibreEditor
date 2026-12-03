# 阵容窗口

`fm27-squad-gui.exe` 是独立的阵容窗口：只读游戏，显示 ACA/APA、阵型缺口和可出售球员。它和增长窗口共用同一份设置文件，但规则层是 `crates/fm27-growth-model`，两个窗口不会各自维护一套算法。

## ACA 与 APA

```text
ca_after_years(ca, years) = round(ca + monthly_gain × 12 × years)

年龄未知或 age >= max_age：
    APA = CA
    ACA = CA

否则：
    APA = min(PA, ca_after_years(CA, max_age - age), ca_after_years(CA, apa_shortfall_years))
    ACA = max(CA, min(ca_after_years(CA, aca_growth_years), cap(age, PA), APA))
```

- `cap` 与增长窗口相同，是阶梯上限，不做线性插值；
- 默认 `monthly_gain = 2`、`max_age = 23`、`apa_shortfall_years = 2.0`、`aca_growth_years = 0.5`；
- 这些参数在窗口的 **ACA / APA settings** 里修改，表格会立即按新参数重算，关闭窗口时写入共享的设置文件；
- 这两个 `*_years` 只影响预测，不改变实际写入。

## 阵型与深度配额

阵型不再单独输入，直接在 Positions 表格的 `Starters` 列修改每个位置的首发人数：

- 每个位置一行，始终显示 FM 的 15 个位置：`GK SW DL DC DR DM ML MC MR AML AMC AMR ST WBL WBR`；
- 数量可以为 0，例如 `AML 0`，表示该位置不使用，配额为 0，不计缺口；
- 所有位置的数量合计必须是 11；不满足时显示错误，不会应用，也不会保存无效阵型；
- 守门员配额固定为 2；
- 其他启用位置的配额 = 首发人数 × 2 + 2，所以 1 人需要 4 个，2 人需要 6 个，3 人需要 8 个；0 人则为 0；
- 合计为 11 时立即按上次读取的球员重算。

阵型保存在固定文件 `%APPDATA%\fm27-growth\formation.json`，启动时读取，关闭窗口时自动保存。文件是一个 JSON 对象，键为位置代码，值为首发人数：

```json
{
  "GK": 1,
  "DC": 3,
  "MC": 2,
  "AMC": 1,
  "ST": 4,
  "AML": 0
}
```

没写的位置按 0 处理，所有数量合计必须为 11。文件缺失或无效时，回退到 `settings.json` 里的 `formation`，再回退到默认阵型。

## 选人

1. 排除“租借在外”的球员，租借到本队的球员保留；
2. 排除已同意在之后转出或租出（买方不是本队）的球员；
3. 加入已同意在之后转入或租入（买方是本队、目前不在本队名单中）的球员；
4. 能踢某位置的条件是游戏给该位置的评分 ≥ 15；
5. 按 ACA 从高到低排序，ACA 相同按 APA 从高到低；
6. 从最好的球员开始，只要他能踢的位置还有空位就放进去；一个球员可以同时占多个位置；
7. 没有填入任何位置的球员进入“落选”列表。

已挂牌（transfer listed）的球员仍参与深度计算，只在出售列表中被排除。

## 地板、薄弱与覆盖

```text
floor    = 已填槽位 APA 从低到高排序后，第 ceil(20% × 槽位数) 个的值
weak     = 某位置已选球员中 APA <= floor 的人数
cover    = 落选、能踢该位置、APA > floor 的球员，按 APA 从高到低
missing  = max(weak 数 - cover 数, 0)
score    = 没有 cover 的薄弱球员逐个 (floor - APA + 1) 之和
```

- `floor` 按“已填槽位”统计：一个球员占多个位置时会重复计入；
- `floor` 相同值的球员都算薄弱；
- 一个薄弱球员最多配一个 cover，两个最多配两个；cover 先抵消最薄弱的球员；
- 表格只显示 `Filled`（已填/配额）、`High`（最高 APA）、`Low`（最低 APA）；底部 `Needs depth` 按 `score` 从高到低列出缺少深度的位置，并附 `missing` 人数。

## 出售

落选球员满足以下任一条件时列出：

```text
age > max_age
或
age > sell_age 且 APA <= floor
```

`sell_age` 可以在 **ACA / APA settings** 里单独设置，修改后保存到 `settings.json` 的 `sell_age`；未设置时沿用原来的 `max_age - apa_shortfall_years`。年龄未知的球员不列出。窗口按年龄从大到小排列。

已挂牌（transfer listed）的球员不列出，因为俱乐部已经在卖他。租借挂牌（loan listed）目前不影响出售列表。

深度和出售使用同一份过滤后的名单（见“选人”），所以已同意转出/转入的球员在两边表现一致。

## 窗口与刷新

```text
顶部     Refresh | Rules | 状态 / 更新时间 / 日期
指标条   players / in squad / floor / loaned out / leaving / joining
左侧     Positions：Starters 编辑列（按门将/后卫/中场/前场分组）、Filled、High、Low、Needs depth 汇总
右侧     Sell candidates 表格（占一半宽度，按年龄从大到小）
```

- 自动连接，找不到游戏时每 3 秒重试；
- 每 30 秒读取一次，`Refresh` 立即读取；
- 读取失败时顶部显示错误，保留上一次结果；
- 转会读取失败时显示 `transfers not read: ...`，深度与出售按未过滤的名单计算；
- 修改 `Starters` 且合计为 11 时立即应用；
- 启动时读取 `formation.json`，关闭窗口时保存最后一个有效阵型；未达到 11 的编辑不会保存。

## 设置

阵型单独保存在：

```text
%APPDATA%\fm27-growth\formation.json
```

启动时读取，退出时写入；文件无效时回退到 `settings.json` 的 `formation`，再回退到默认阵型。

增长相关设置仍与增长窗口共用：

```text
%APPDATA%\fm27-growth\settings.json
```

增长窗口只保存 `monthly_gain`、`max_age` 和 `cap`，阵容窗口只保存自己改过的 `monthly_gain`、`max_age`、`sell_age`、`apa_shortfall_years`、`aca_growth_years` 和 `cap`；两边都先重新读取文件再写回，不会互相覆盖。
