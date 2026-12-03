# 使用说明

## 步骤

1. 启动 FM27，并载入一个存档。
2. 运行 `fm27-growth-gui.exe`。
3. 程序自动连接并开始监听，日志会显示游戏日期和“watching”。
4. 修改左侧设置，点 `Preview next settlement` 可以查看下一次结算会改哪些球员。
5. 游戏内点 **Continue** 推进月份，程序会在新月份写入 CA。
6. 关闭窗口时自动保存设置。

## 窗口

```text
左侧                          右侧
设置                          Summary 状态行
  Monthly CA gain             计划/结算表格：球员、年龄、CA、PA、上限、变化
  Max age                     Log 日志面板
  Age 1 / Ratio 1
  Age 2 / Ratio 2
按钮
  Preview next settlement
  Growth rules
```

- 年龄显示为 1 位小数；
- 表格列出本次计划或结算的全部改动，可双向滚动；
- 日志最多保留 2000 行；
- `Growth rules` 打开规则说明窗口。

## 状态

| 状态 | 含义 |
| --- | --- |
| `waiting for the game…` | 还没有找到 FM27 |
| `connected; waiting for a save to watch` | 已连接，但读不到游戏日期（通常还在主菜单） |
| `watching the in-game month` | 正在监听，下个月份会写入 CA |

## 设置文件

```text
%APPDATA%\fm27-growth\settings.json
```

没有 `APPDATA` 时保存到当前目录的 `fm27-growth-settings.json`。

内容是 JSON；缺失字段使用默认值，因此旧版本设置可以直接读取：

```json
{
  "monthly_gain": 2,
  "max_age": 23,
  "apa_shortfall_years": 2.0,
  "aca_growth_years": 0.5,
  "cap": { "age70": 18, "age80": 20, "age90": 22 },
  "sell_age": null,
  "formation": "GK 1, WBL 1, WBR 1, DC 3, MC 2, AML 1, AMR 1, ST 1"
}
```

增长窗口保存 `monthly_gain`、`max_age` 和 `cap`。阵型不再写回这个文件，而是单独保存在 `formation.json`（见[阵容窗口](#阵容窗口)）；`settings.json` 里的 `formation` 只在 `formation.json` 缺失或无效时作为后备。阵容窗口的 **ACA / APA settings** 可以修改 `monthly_gain`、`max_age`、`sell_age`、`apa_shortfall_years`、`aca_growth_years` 和 `cap`，关闭阵容窗口时保存；`sell_age` 为 `null` 时沿用原来的 `max_age - apa_shortfall_years`。两个窗口都只写自己改过的字段，不会覆盖对方的修改。

## 常见问题

**一直 waiting for the game**

- 确认 FM27 正在运行；
- 程序每 3 秒重试一次，相同的错误只写一次日志；
- 若游戏版本与 profile 不匹配，日志会显示原因。

**Connected 但无法开始监听**

- 需要先载入存档，并处于可以读到游戏日期的界面；
- 程序会自动重试，不需要手动操作。

**中文显示成方块**

- 程序会依次尝试 `msyh.ttc`、`simhei.ttf`、`simsun.ttc`；
- 如果系统没有这些字体，请安装任意一款 Windows 中文字体。

**写入后数值没变**

- 已到 `Max age`、已到年龄上限或已到 PA 的球员不会变化；
- 失败原因会写在日志里，最多列出 5 条。

**构建时报“拒绝访问”**

- 程序正在运行，先关闭 `fm27-growth-gui.exe` 再构建。

## 阵容窗口

`fm27-squad-gui.exe` 是独立的窗口，只读游戏，显示 ACA/APA、阵型缺口和可出售球员。

1. 启动 FM27 并载入存档；
2. 运行 `fm27-squad-gui.exe`；
3. 程序自动连接，每 30 秒读取一次；
4. 在 Positions 表格的 `Starters` 列调整每个位置的首发人数，可设为 0，合计必须为 11；
5. 合计不为 11 时会显示错误，不会应用；
6. 阵型启动时从 `%APPDATA%\fm27-growth\formation.json` 读取，关闭窗口时自动保存；
7. `Refresh` 立即读取；自动读取固定每 30 秒一次，没有暂停。

规则和表格含义见[阵容窗口](squad.md)。

共同点：

- 只读，不写游戏内存；
- 中文字体回退与增长窗口相同；
- 增长设置与增长窗口共用 `%APPDATA%\fm27-growth\settings.json`；
- 阵型单独保存在 `%APPDATA%\fm27-growth\formation.json`。
