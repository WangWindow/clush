# 与 Clash Verge Rev 的对照

`clush` 的 TUI 交互参考了 **Clash Verge Rev** 的使用习惯（单页开关、分段模式、Website test、分组/节点切换），但本项目是独立的终端工具，与 Clash Verge Rev 相互独立。

## 场景对照

| Clash Verge Rev（桌面） | clush（终端/服务器） |
| --- | --- |
| 托盘菜单快速开关 System proxy / TUN、切换代理模式 | 主界面 Controls 开关与 Rule/Global/Direct 分段控件；`clush tun on/off`、`clush system-proxy on/off`、`clush mode` |
| 首页「当前节点」卡片 | Nodes 面板的分组栏与当前节点高亮；主界面直接切换 |
| 首页「代理模式」分段按钮 | 主界面 `Rule │ Global │ Direct` 三段控件 |
| 首页「网络设置」开关列表 | 主界面 `Core` / `TUN mode` / `System proxy` 三个开关行 |
| 首页「网站测试」卡片 | 主界面 `Website test`：Apple / GitHub / Google / YouTube 卡片 + `[▶ Test all]` |
| 代理页分组下的节点卡片网格 | 主界面 Nodes 面板：分组栏 + 节点列表（名称、类型、延迟颜色） |
| 订阅页订阅卡片与新建/导入 | 主界面 Subscriptions 面板 + 浮动管理面板（列表、工具栏与表单） |
| 设置页的分类开关列表 | 主界面 Controls 与 `config.toml`；常用系统开关集中在主界面 |
| 系统托盘常驻 | 后台运行的 mihomo + CLI/TUI；关闭 TUI 或终端后核心继续运行 |

## 使用方式差异

- **终端优先**：全部操作都在命令行或终端界面内完成，适合 SSH 和无图形界面的服务器，不依赖桌面环境。
- **单屏主界面**：控制开关、模式、订阅和节点都在同一界面；订阅管理、详情、帮助以浮动面板打开，不需要切换页面。
- **自适应布局**：宽终端双栏显示详情，窄终端使用紧凑详情；终端高度不足时隐藏 Website test，保证开关和状态栏可用。
- **状态栏**：状态项会随终端宽度自动裁剪，在 64 列终端下仍保留 Core、TUN、Sysproxy、Mode。
- **System proxy 差异**：桌面版直接修改系统/桌面代理；`clush` 在没有桌面环境时默认生成 `proxy.env` / `proxy.fish` 供 shell 加载，也支持 GNOME `gsettings`。
- **内核限定**：只使用 mihomo，不提供多内核切换。

返回 [参考总览](index.md) · [TUI 总览](../tui/index.md) · [文档索引](../index.md)
