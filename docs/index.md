# clush

面向 **Linux 终端** 的代理管理工具。单个 musl 静态可执行文件 `clush`，自带命令行与终端界面，**只使用 mihomo 内核**。

[GitHub 仓库](https://github.com/WangWindow/clush) · [Releases](https://github.com/WangWindow/clush/releases) · [在线文档](https://modestwang.cn/clush/)

<div class="hero-badges" markdown>
![版本](https://img.shields.io/badge/version-0.1.0-0891b2)
![内核](https://img.shields.io/badge/kernel-mihomo-0e7490)
![链接](https://img.shields.io/badge/link-static%20musl-155e75)
</div>

## 文档索引

本页是全部文档的入口。**首次使用请从「快速开始」开始**；需要查命令、TUI 或配置细节时直接进入对应章节。

<div class="grid cards" markdown>

-   **快速开始**

    ---

    安装发布包、配置第一个订阅并启动代理，或配置后台运行与 systemd 服务。

    [快速开始总览](quickstart/index.md) · [安装](quickstart/install.md) · [运行](quickstart/run.md) · [后台运行与 systemd](quickstart/background.md) · [下一步](quickstart/next-step.md)

-   **命令行**

    ---

    全局选项、子命令约定、JSON 输出与每个命令的完整用法。

    [CLI 总览](cli/index.md) · [核心与系统命令](cli/command.md) · [订阅/节点/规则/Geo](cli/sub.md)

-   **TUI**

    ---

    单屏主界面与浮动面板：控制开关、订阅、节点、详情与快捷键。

    [TUI 总览](tui/index.md) · [界面与浮层](tui/pages.md) · [快捷键与鼠标](tui/shortcuts.md)

-   **参考**

    ---

    内核查找、配置文件、数据目录与 Clash Verge Rev 使用习惯对照。

    [参考总览](reference/index.md) · [mihomo 内核](reference/mihomo.md) · [配置](reference/configuration.md) · [数据目录](reference/data-layout.md)

</div>

## 核心特性

- **只使用 mihomo 内核**：订阅、规则、TUN 与延迟测试均按 mihomo 的行为工作，不接入其他内核。
- **静态 musl 单文件**：单个可执行文件即可运行，不依赖 glibc 或 OpenSSL。
- **订阅兼容转换**：自动识别 Clash YAML、base64 YAML、明文/base64 代理 URI 列表和 Shadowsocks SIP008 JSON。
- **单屏 TUI**：主界面同时显示控制开关、订阅与节点列表（以及自适应 Website test），订阅管理、详情和帮助以浮动面板打开；底部为自适应状态栏。
- **规则、Geo 与测速**：规则覆写 `prepend/append/replace`，Geo 数据库更新，默认或自定义 URL 的并发延迟测试。
- **节点屏蔽（mask）**：节点定义保留在订阅中，可随时屏蔽/恢复某些节点，屏蔽期间不会出现在代理组或自动选择中。
- **后台与可靠性**：支持内置后台模式和 systemd 服务；修改失败时自动恢复原配置，并避免误停其他进程。

## 发布包

发布包 `clush-linux-<arch>.tar.gz` 解压后包含：

```text
clush-linux-x86_64/
├── clush          # 静态 musl 前端（CLI + TUI）
├── mihomo         # 官方静态 mihomo 内核
├── README.md
├── config.example.toml
├── LICENSE
└── RELEASE.txt
```

完整使用说明见上方索引。
