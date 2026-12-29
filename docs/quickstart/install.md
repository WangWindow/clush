# 安装

## 发布包

从 [GitHub Releases](https://github.com/WangWindow/clush/releases) 下载对应架构的压缩包（如 `clush-linux-x86_64.tar.gz`），校验并解压：

```bash
sha256sum -c clush-linux-x86_64.tar.gz.sha256
tar xzf clush-linux-x86_64.tar.gz
cd clush-linux-x86_64
```

压缩包内已经包含官方静态 `mihomo` 内核：

```text
clush-linux-x86_64/
├── clush          # 静态 musl 前端（CLI + TUI）
├── mihomo         # 官方静态 mihomo 内核
├── README.md
├── config.example.toml
├── LICENSE
└── RELEASE.txt
```

放到同一目录即可直接运行；也可以安装到系统路径：

```bash
sudo install -Dm755 clush /usr/local/bin/clush
sudo install -Dm755 mihomo /usr/local/bin/mihomo
```

`clush` 只查找名为 `mihomo` 的内核，顺序为：`--core` / `CLUSH_CORE` → `config.toml` 的 `core.path` → 与 `clush` 同目录的 `mihomo` → `PATH` 中的 `mihomo`。

## 目录与环境变量

| 项 | 说明 |
| --- | --- |
| 默认数据目录 | `$XDG_CONFIG_HOME/clush` 或 `~/.config/clush` |
| `--home <DIR>` / `CLUSH_HOME` | 指定数据目录 |
| `--core <PATH>` / `CLUSH_CORE` | 指定 mihomo 内核路径 |

首次运行时会自动创建数据目录、`config.toml` 和随机 API secret。

## TUN 权限 {#tun}

TUN 模式需要 root 或 `CAP_NET_ADMIN`，且系统存在 `/dev/net/tun`。

- 交互终端下（包括 TUI 的 TUN 开关），启动已启用 TUN 的核心或为独立后台运行的核心切换 TUN 时，如果当前用户缺少权限，`clush` 会通过 `sudo setcap cap_net_admin,cap_net_bind_service+ep <mihomo>` 请求为内核授予能力，并由 sudo 提示输入密码（TUI 会临时退出全屏界面，确认后自动继续）；成功后自动继续原操作。非交互环境（无终端）不会等待输入，而是直接报错并给出命令。
- 也可以手动授予内核能力：

  ```bash
  sudo setcap cap_net_admin,cap_net_bind_service+ep /usr/local/bin/mihomo
  ```

- 使用 systemd 时推荐在 unit 中设置 `AmbientCapabilities=CAP_NET_ADMIN CAP_NET_BIND_SERVICE`，由服务继承权限，详见 [后台运行与 systemd](background.md)。

返回 [快速开始](index.md) · [文档索引](../index.md)
