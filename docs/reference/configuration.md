# 配置参考

配置文件为数据目录下的 `config.toml`，首次运行自动生成并校验。带注释示例见仓库根目录 [`config.example.toml`](https://github.com/WangWindow/clush/blob/main/config.example.toml)（发布包内同样包含该文件）。

## `[core]`

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `path` | 无 | mihomo 二进制路径；相对路径相对于数据目录 |
| `log_level` | `"info"` | `debug`、`info`、`warning`、`error`、`silent` |
| `startup_timeout_secs` | `12` | 启动后等待核心就绪的最长秒数（1–300） |
| `stop_timeout_secs` | `8` | 停止时等待核心正常退出的秒数，超时后强制结束（1–120） |
| `user_agent` | `"clash.meta"` | 下载订阅与 Geo 数据时的 User-Agent |

## `[proxy]`

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `mixed_port` | `7890` | HTTP + SOCKS5 混合入站端口（1–65535） |
| `allow_lan` | `false` | 允许其他设备使用代理 |
| `bind_address` | `"127.0.0.1"` | 监听地址；可设 `"0.0.0.0"` 或 `"*"`；仅允许 IP/主机名字符 |
| `mode` | `"rule"` | 默认路由模式：`rule` / `global` / `direct` |
| `controller` | `"127.0.0.1:9090"` | mihomo 控制器地址（供外部面板或 API 工具连接）；不能与 `mixed_port` 同端口 |
| `secret` | 自动生成 | 控制器访问密钥；留空时首次运行自动生成 |

## `[test]`

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `url` | `"https://www.gstatic.com/generate_204"` | 延迟探测 URL |
| `timeout_ms` | `5000` | 单节点超时（100–60000） |
| `concurrency` | `8` | 并发探测数（1–64） |

## `[tun]`

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `enable` | `false` | 期望开关；由 `clush tun on/off` 或 `start --tun` 修改 |
| `stack` | `"mixed"` | `mixed` / `system` / `gvisor` / `mips` |
| `device` | `""` | 网卡名称；留空使用 mihomo 默认值 |
| `auto_route` | `true` | 自动设置全局路由 |
| `auto_detect_interface` | `true` | 自动检测出口网卡 |
| `strict_route` | `false` | 严格路由 |
| `mtu` | `9000` | 576–65535 |
| `dns_hijack` | `["any:53", "tcp://any:53"]` | 必须非空 |

启用 TUN 需要 root 或 `CAP_NET_ADMIN` 且存在 `/dev/net/tun`。交互终端中 `clush tun on` 或启动启用 TUN 的核心时，缺少权限会通过 `sudo setcap` 提示授权；systemd 服务推荐使用 `AmbientCapabilities=CAP_NET_ADMIN`，见 [后台运行与 systemd](../quickstart/background.md)。

## `[system_proxy]`

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `enable` | `false` | 期望开关；核心运行时生效 |
| `backend` | `"env"` | `env`（shell 文件）/ `gsettings`（GNOME）/ `auto` |
| `no_proxy` | 常见本地地址与私网 CIDR | 不能包含空格、引号、反斜杠或控制字符 |

- `env` 写出 `proxy.env`（POSIX）与 `proxy.fish`（fish），停止核心/关闭时删除但保留偏好。
- `gsettings` 设置 GNOME 的 HTTP/HTTPS/SOCKS 代理和忽略列表，首次修改前备份原值到 `gsettings-proxy.backup`，关闭或停止时恢复。
- `auto`：检测到 `gsettings` 与 D-Bus 会话时用 `gsettings`，否则用 `env`。

## `[geo]`

| 字段 | 默认值 |
| --- | --- |
| `geoip_url` | `https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geoip.dat` |
| `geosite_url` | `https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geosite.dat` |
| `mmdb_url` | `https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/country.mmdb` |
| `asn_url` | `https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/GeoLite2-ASN.mmdb` |

对应保存为 clush 数据目录下的 `GeoIP.dat`、`GeoSite.dat`、`Country.mmdb`、`ASN.mmdb`。

## 校验与持久化

- 配置字段在每次读取时校验；非法值给出明确错误并拒绝启动/修改。
- `clush` 自动修改配置的命令（`tun`、`system-proxy`、`mode`、`start --tun` 等）会写回 `config.toml`。
- 手工修改 `config.toml` 后，若独立后台核心正在运行请执行 `clush restart`；若由 systemd 以 `start --foreground` 托管，请执行 `sudo systemctl restart clush`。

返回 [参考总览](index.md) · [数据目录](data-layout.md) · [文档索引](../index.md)
