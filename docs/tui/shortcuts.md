# 快捷键与鼠标

## 全局

| 按键/鼠标 | 作用 |
| --- | --- |
| `?` | 打开或关闭帮助 |
| `i` | 打开 Details 详情面板 |
| `S` | 打开 Subscriptions 订阅管理面板 |
| `e` | 打开 Node masks 节点编辑面板 |
| `q` / `Ctrl-C` | 退出 TUI（后台任务运行中会阻止退出；核心继续后台运行） |
| 鼠标点击 | 开关、模式、按钮、节点行、订阅行和浮动面板控件 |
| 鼠标滚轮 | 移动节点/订阅选择，滚动详情与帮助 |

## 主界面

| 按键/鼠标 | 作用 |
| --- | --- |
| `s` / 点击 Core 行 | 启动或停止核心 |
| `t` / 点击 TUN 行 | 开关 TUN 模式 |
| `p` / 点击 System proxy 行 | 开关 System proxy |
| `m` / 点击 `Rule`/`Global`/`Direct` | 切换或直接设置路由模式 |
| 点击 `[↻ Update]` / `u` | 更新当前订阅 |
| `U` | 更新全部订阅 |
| 点击 `[▶ Test]` / `a` / `T` | 测速当前分组 |
| 点击 `[↓ GeoIP]` / `g` | 更新 GeoIP.dat |
| `G` / 点击 `[↓ All geo]` | 更新全部 Geo 数据 |
| 点击 `[↓ GeoSite]` | 更新 GeoSite.dat |
| `h`/`l`、`←`/`→`、`[`/`]`、点击分组栏箭头 | 上一个 / 下一个分组 |
| `j`/`k`、`↑`/`↓`、滚轮 | 上下移动节点 |
| `Home`/`End` | 跳到首/尾节点 |
| `PgUp`/`PgDn` | 每次移动 10 个节点 |
| `Enter` / 单击节点行 | 在 Selector 分组中切换节点（立即生效） |
| `d` / 点击 `[▶ Test node]` | 测试当前节点 |
| 点击 `[▶ Test all]` | 测试当前分组全部节点 |
| `c` / 点击 `[✎ Custom test]` | 打开自定义 URL 与超时的测速弹窗 |
| 点击 Website test 卡片 | 对当前节点探测 Apple / GitHub / Google / YouTube |
| 点击 `[▶ Test all]`（Website test） | 同时探测四个网站 |
| `r` | 刷新状态与分组 |
| 点击 `[≡ Manage]` / 顶栏当前订阅 | 打开 Subscriptions 管理面板 |
| 点击 `[ⓘ Details]` | 打开 Details 详情面板 |
| 点击 Nodes 标题栏 `[✎ Edit]` | 打开 Node masks 节点编辑面板 |
| 双击订阅列表中的订阅行 | 激活该订阅（宽屏订阅列表） |

## Subscriptions 管理面板

| 按键/鼠标 | 作用 |
| --- | --- |
| `j`/`k`、`↑`/`↓`、滚轮 | 移动选中项 |
| `g` / `G`、`Home`/`End` | 首/尾 |
| `Enter` / 点击 `[✓ Use]` | 激活选中的订阅 |
| 双击订阅行 | 激活该订阅 |
| `n`/`a` / 点击 `[⊕ Add]` | 打开添加订阅弹窗 |
| `e` / 点击 `[✎ Edit]` | 编辑选中订阅 |
| `A` | 编辑选中订阅，焦点直接移到自动更新开关 |
| `d`/`Delete` / 点击 `[✕ Delete]` | 打开删除确认框 |
| `u` / 点击 `[↻ Update]` | 更新选中订阅 |
| `U` / 点击 `[↻ All]` | 更新全部订阅 |
| `r` | 刷新状态 |
| `Esc` / `q` / 点击 `[✕ Close]` / 面板外 | 关闭面板 |
| `?` / `i` | 在此面板上打开 Help / Details |

## Node masks 节点编辑面板

| 按键/鼠标 | 作用 |
| --- | --- |
| `j`/`k`、`↑`/`↓`、`PgUp`/`PgDn`、`Home`/`End`、滚轮 | 移动选中节点（`g`/`G` 也可跳到首/尾） |
| `Space` / `Enter` / `x` / `m` / 点击节点行 | 切换该节点的屏蔽状态（不删除节点） |
| `a` / 点击 `[✓ Apply]` | 保存并应用屏蔽列表；核心运行时自动重载 |
| `Esc` / `q` / 点击 `[✕ Cancel]` | 放弃本次修改并关闭面板 |

## Details 与 Help 面板

| 按键/鼠标 | 作用 |
| --- | --- |
| `j`/`k`、`↑`/`↓`、`PgUp`/`PgDn`、`Home`/`End`、滚轮 | 滚动内容 |
| `Esc`、`Enter`、`q` | 关闭 |
| 点击 `[✕ Close]` 或面板外区域 | 关闭 |

## 确认框

| 按键/鼠标 | 作用 |
| --- | --- |
| `←`/`→`、`Tab`、`Shift-Tab` | 在 Cancel 与确认按钮间切换 |
| `Enter` | 执行当前焦点按钮 |
| `y` / `n` | 确认 / 取消 |
| `Esc` | 取消 |
| 点击 `[✕ Cancel]` 或 `[✕ Delete]` | 取消 / 执行 |

## 表单（Add/Edit subscription、Custom speed test）

| 按键/鼠标 | 作用 |
| --- | --- |
| `Tab`/`Shift-Tab`、`↑`/`↓` | 切换字段 |
| `Space`（聚焦 Auto-update 时）或点击开关 | 开关这条订阅的自动更新。时间栏填间隔分钟数或每日时刻 `HH:MM` |
| `←`/`→`、`Home`/`End` | 移动光标 |
| `Backspace`/`Delete` | 删除字符 |
| `Ctrl-U`/`Ctrl-A`/`Ctrl-E`/`Ctrl-W` | 清空/行首/行尾/删前一个词 |
| `Enter` | 提交（校验失败时弹窗保留并显示错误） |
| `Esc` | 取消 |
| 点击输入框 | 聚焦对应字段 |
| 点击 `[✓ Save]`/`[⊕ Add]`/`[▶ Run test]` 或 `[✕ Cancel]` | 提交 / 取消 |
| 粘贴（bracketed paste） | 插入当前聚焦输入框 |

## 日志与规则

TUI 中没有日志和规则页面：

- 日志：`clush logs -f`、`clush logs -n 100` 或 `cat ~/.config/clush/core.log`。
- 规则覆写：`clush rules list|add|remove|mode|clear`，维护一个全局覆写列表。

返回 [TUI 总览](index.md) · [界面与浮层](pages.md) · [文档索引](../index.md)
