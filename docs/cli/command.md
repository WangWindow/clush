# 核心与系统命令

## 启动与日常控制

### `clush [tui]`

不带子命令或执行 `clush tui` 打开终端界面。退出 TUI 时，若核心正在运行，核心保持在后台继续运行。详见 [TUI](../tui/index.md)。

### `clush start [OPTIONS]`

后台启动核心（幂等）：

| 选项 | 说明 |
| --- | --- |
| `--foreground` | 附着到当前终端运行（用于 systemd 或调试） |
| `--tun` / `--no-tun` | 启动前启用/禁用 TUN 偏好（互斥） |

启动前会检查配置和端口、校验运行配置，并等待核心就绪；失败时会停止启动并显示日志尾部。成功后会应用已启用的 System proxy。

```bash
clush start
clush start --tun
clush start --foreground
```

使用 systemd 时请通过 systemd 启停服务，不要同时混用 `clush start` / `clush stop`，详见 [后台运行与 systemd](../quickstart/background.md)。

### `clush stop`

停止核心并撤销生效的 System proxy。只会停止当前数据目录中由 `clush` 启动的核心；如果状态记录已经过期，会清理记录而不会误停其他进程。

```bash
clush stop
```

### `clush restart [OPTIONS]`

停止后重新启动，接受与 `start` 相同的 `--foreground`、`--tun`、`--no-tun` 选项。systemd 服务请使用 `sudo systemctl restart clush`。

### `clush status [--json]`

显示核心进程、控制器地址、混合端口、模式、当前订阅、规则统计、TUN、System proxy 与 Geo 概况。

JSON 输出中，运行中和过期记录的 `secret` 均为空字符串；订阅和 Geo URL 会隐藏用户凭据、查询参数和片段。URL 路径仍然可见，分享前请检查路径中是否包含令牌。`sub list` 和 `sub show` 仍显示完整订阅 URL。

### `clush doctor [--json]`

检查项：

| 检查 | 失败/警告条件 |
| --- | --- |
| `config` | 配置文件无法解析或校验失败 |
| `core` | 找不到 mihomo，或无法运行 `mihomo -v` |
| `subscription` | 无订阅（WARN）；无法生成运行配置（FAIL） |
| `core state` | 状态记录过期（WARN） |
| `ports` | 核心未运行且端口或控制器地址被占用（FAIL） |
| `tun` | 缺少 `/dev/net/tun`，或当前环境与 mihomo 均无 `CAP_NET_ADMIN`（未启用 TUN 时 WARN，启用时 FAIL） |
| `system proxy` | 选择了 `gsettings` 但没有可用的 GNOME 会话（启用时 FAIL） |
| `geo data` | 部分或全部 Geo 文件缺失（WARN） |

存在 `FAIL` 项时退出码非 0。

### `clush logs [-n N] [-f]`

查看或跟随 `core.log`；启动时如果日志超过 5 MiB，会轮转到 `core.log.1`。

```bash
clush logs -n 200
clush logs -f
```

### `clush core path|version|validate [--json]`

- `core path`：输出实际使用的 mihomo 路径。
- `core version`：输出路径和 `mihomo -v` 首行。
- `core validate`：按当前订阅、规则覆写和配置生成临时配置并校验；不会影响运行中的核心或 `runtime/config.yaml`。

```bash
clush core path --json
clush core version
clush core validate
```

## TUN

### `clush tun [on|off|status] [--json]`

- 核心未运行时，`on/off` 只保存偏好，下次启动核心时生效。
- 独立后台核心运行中，`on` 会检查 `/dev/net/tun` 和 `CAP_NET_ADMIN` 权限；交互终端中缺少权限时会通过 `sudo setcap` 请求为 mihomo 授权（由 sudo 提示输入密码），成功后重启核心。失败时会恢复原配置并尝试恢复原核心。
- 前台运行的核心（例如 systemd 服务）不会被 `clush` 内部重启：`on/off` 只保存偏好并返回 `restart_required: true`，随后需要重启服务生效。
- `--json` 输出：`desired`、`running`、`active`、`stack`、`device`、`auto_route`、`auto_detect_interface`、`strict_route`、`mtu`、`dns_hijack`、`restarted`、`restart_required`、`pid`、`warnings`。

```bash
clush tun on
clush tun status --json
clush tun off
```

## System proxy

### `clush system-proxy [on|off|status] [--json]`（别名 `sysproxy`、`sys-proxy`）

- `backend = "env"`（默认，适合服务器）：生成 `proxy.env` 与 `proxy.fish`。
- `backend = "gsettings"` / `"auto"`：设置 GNOME 的 HTTP/HTTPS/SOCKS 代理和忽略列表，修改前备份原设置，关闭或停止核心时恢复。
- 核心未运行时 `on` 会保存偏好但不立即生效；停止核心或 `off` 会撤销当前生效的代理设置，但保留偏好。

```bash
clush system-proxy on
clush system-proxy status --json
clush system-proxy off
```

### `clush env [--shell bash|zsh|fish]`

输出当前 shell 可用的代理环境脚本。核心运行且 System proxy 生效时输出 `export`/`set -gx`，否则输出 `unset`/`set -e`。

```bash
eval "$(clush env)"
clush env --shell fish | source
```

### `clush shell-hook [--shell bash|zsh|fish]`

输出 shell 启动时加载 `proxy.env` / `proxy.fish` 的片段（文件不存在时静默跳过）：

```bash
# ~/.bashrc 或 ~/.zshrc
eval "$(clush shell-hook --shell bash)"

# fish: config.fish
clush shell-hook --shell fish | source
```

返回 [命令行总览](index.md) · [订阅/节点/规则/Geo](sub.md) · [文档索引](../index.md)
