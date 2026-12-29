# 界面与浮层

## 主界面

### Controls

由上到下排列：

| 控件 | 作用 |
| --- | --- |
| `Core [ ● ON ] / [ ○ OFF ]` | 启动/停止核心；点击整行或按 `s` |
| `TUN mode [ ● ON ] / [ ◐ ARM ] / [ ○ OFF ]` | 开关 TUN；核心运行中重启生效；点击整行或按 `t` |
| `System proxy [ ● ON ] / [ ◐ ARM ] / [ ○ OFF ]` | 开关 System proxy；核心停止时为 `ARM` 待生效；点击整行或按 `p` |
| `Routing mode  Rule │ Global │ Direct` | 三段式模式控件，点击任一段直接切换；按 `m` 循环切换 |
| `[↻ Update] [▶ Test] [↓ GeoIP] [↓ GeoSite] [↓ All geo]` | 更新当前订阅、测速当前分组、更新 GeoIP、更新 GeoSite、更新全部 Geo |

状态含义：

- `ON`：当前实际生效。
- `ARM`：偏好已开启，但核心未运行（启动后生效）。
- `OFF`：关闭。

TUN 缺少权限时，如果核心独立运行在后台，交互终端会临时退出全屏调用 `sudo setcap` 提示输入密码；如果核心由 systemd 以 `--foreground` 托管，则只保存偏好并提示重启服务。

### Website test

终端高度 ≥30 且宽度 ≥78（例如 110×32）时显示：

- 四个探测卡片：**Apple / GitHub / Google / YouTube**。
- 点击卡片会对当前节点运行对应 URL 的延迟探测。
- 显示 `click to test`、`testing…`、`NNN ms`（按延迟阈值着色）或 `timeout` / `failed`。
- 标题栏右侧 `[▶ Test all]` 可同时启动四个探测。
- 终端较矮时自动隐藏该区域，把空间留给节点列表。

### Subscriptions

- **宽屏（终端宽度约 ≥102 列）**：左侧面板显示全部订阅列表，包含激活标记 `●`、名称、id、更新时间和 URL（过长截断）。
- **窄屏**：显示当前激活订阅、运行摘要和当前代理。
- 单击列表行选中，500ms 内再次点击同一行（双击）激活订阅。
- 标题栏右侧的 `[≡ Manage]` 打开订阅管理浮层；空间足够时还会显示 `[ⓘ Details]`。点击顶栏的当前订阅名称同样可以打开订阅管理。
- 没有订阅时提示按 `S` 或点击 `[≡ Manage]` 添加。

### Nodes

- **分组栏**：`‹ Group › [i/N] 类型 · current: 节点 · mode`，`‹`/`›` 可点击，或按 `h`/`l`、方向键、`[`/`]` 切换分组。
- **节点列表**：
  - 每行显示选中路由标记 `●/○`、节点名、类型与延迟，延迟按 ≤300ms / ≤800ms / 更高着色。
  - 当前选择节点加粗；鼠标单击节点行立即切换（Selector 组）；自动组（URLTest/Fallback/LoadBalance 等）会提示不可手动选择。
  - 测速结果会立即显示；未测试节点显示 mihomo 已缓存的延迟或 `-`。
  - 支持滚动；键盘移动或滚轮会自动把当前节点保持在可见范围内。
- **测试工具栏**：空间足够时显示 `[▶ Test node] [▶ Test all] [✎ Custom test]`，分别测试当前节点、当前分组全部节点，或打开自定义 URL 与超时的测速表单。
- **节点编辑**：标题栏右侧 `[✎ Edit]` 或按 `e` 打开 Node masks 面板，可屏蔽/恢复节点；被屏蔽的节点会从节点列表、代理组和自动选择中隐藏，但节点定义仍保留在订阅中。
- 切换路由模式后会自动把焦点移到对应分组（global 模式优先 GLOBAL）。

## 浮动面板

### Subscriptions 管理面板

按 `S` 或点击顶栏订阅/`[≡ Manage]` 打开：

- 工具栏按钮：`[⊕ Add] [✎ Edit] [✓ Use] [↻ Update] [↻ All] [✕ Delete] [✕ Close]`（窄终端自动分成两行）。
- 订阅列表：`●/○` 当前激活标记、名称、id、更新时间、URL。单选行后按 `Enter` 或点击 `[✓ Use]` 激活；再次点击同一行（双击）也可激活。
- `n` 添加、`e` 编辑、`d`/`Delete` 删除、`u` 更新选中、`U` 更新全部、`j`/`k` 移动、`Esc`/`q` 关闭。
- 添加/编辑使用表单浮层：名称可留空（按 URL 自动派生），URL 必填，支持 `https://`、`http://`、`file:///absolute/path` 与粘贴。
- 删除会弹出确认框；删除当前订阅时，会自动切换到下一个订阅，删空时停止核心并清理运行配置。
- 空状态提供添加提示与支持的格式说明。

### Node masks 节点编辑面板

按 `e` 或点击 Nodes 标题栏的 `[✎ Edit]` 打开：

- 列出当前订阅的全部节点（包括代理集合中已加载的节点和当前被屏蔽但不在运行配置中的节点）。
- 每行显示 `●`（未屏蔽）或 `⊘`（已屏蔽）、节点名、类型和 `masked` 标记。
- 用 `j`/`k`、方向键、`PgUp`/`PgDn`、`Home`/`End` 移动，`Space`/`Enter` 或点击行切换屏蔽状态；也支持 `x`/`m` 切换。
- 顶部显示已屏蔽数量和本次修改数量；按 `a` 或点击 `[✓ Apply]` 保存并应用到运行中的核心，`Esc` 或点击 `[✕ Cancel]` 放弃修改。
- **屏蔽不是删除**：节点定义保留在订阅快照和生成的运行配置 `proxies` 中，但会从所有代理组成员、`GLOBAL` 以及自动/代理集合选择中隐藏；取消屏蔽即可恢复。
- 如果某个分组的所有节点都被屏蔽，会自动临时添加 `DIRECT` 并给出提示，保证配置仍可加载。

### Details 详情面板

按 `i` 或点击 `[ⓘ Details]` 打开，可滚动查看：

- 当前订阅与更新时间
- 当前代理组/节点
- 运行规则数与分组数、规则覆写数量与模式
- Mixed proxy 地址与是否允许局域网
- 控制器地址与 API 版本
- Core binary 路径
- Geo 数据状态与各 Geo 文件的大小/更新时间
- 当前 Proxy URL

按 `j`/`k`、`PgUp`/`PgDn`、`Home`/`End` 或滚轮滚动；`Esc`/`Enter`/`i`/`q` 或点击 `[✕ Close]`/面板外关闭。

### Help 帮助面板

按 `?` 打开，列出全部快捷键和使用说明；`j`/`k` 或上下键滚动，`Esc`/`Enter`/`?`/`q` 或点击 `[✕ Close]`/面板外关闭。

### 确认框与表单

| 弹窗 | 键盘 | 鼠标 |
| --- | --- | --- |
| 确认框 | `←`/`→`/`Tab` 切换按钮，`Enter` 确认焦点按钮，`y` 确认，`n`/`Esc` 取消 | 点击 `[✕ Cancel]` / `[✕ Delete]` |
| 表单弹窗 | `Tab`/`Shift-Tab` 或上下键切换输入框，`Enter` 提交，`Esc` 取消，方向键/Home/End 移动光标，Ctrl-U/A/E/W 编辑 | 点击输入框聚焦，点击 `[✓ Save]`/`[⊕ Add]`/`[▶ Run test]` 提交或 `[✕ Cancel]` 取消 |

## 不在 TUI 中提供的内容

- **日志**：TUI 不显示日志。在终端查看即可：

  ```bash
  clush logs -n 100
  clush logs -f
  # 或直接查看文件
  cat ~/.config/clush/core.log
  ```

- **规则覆写**：保持一个全局覆写列表，通过命令行维护：

  ```bash
  clush rules list
  clush rules add 'DOMAIN-SUFFIX,ads.example.com,REJECT'
  clush rules mode prepend
  ```

  详见 [订阅/节点/规则/Geo](../cli/sub.md#rules)。

返回 [TUI 总览](index.md) · [快捷键与鼠标](shortcuts.md) · [文档索引](../index.md)
