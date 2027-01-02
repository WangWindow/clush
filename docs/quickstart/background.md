# 后台运行与 systemd

`clush` 支持两种后台运行方式，任选一种，**不要将两者混用**。

两种方式都支持[按订阅自动更新](../cli/sub.md#auto-update)。只要核心在运行，关闭 TUI 后仍会按计划更新。所有订阅都关闭自动更新时，后台只需运行原有的核心及其管理程序。

## 内置后台模式

适合交互式服务器或临时使用，无需编写 systemd unit：

```bash
clush start       # 后台启动核心（幂等，等待核心就绪后返回）
clush status
clush stop        # 停止核心并撤销生效的 System proxy
```

- `start` 会让核心脱离终端在后台运行，退出 `clush`、关闭 TUI 或断开 SSH 都不会停止核心。
- 日志写入数据目录的 `core.log`，用 `clush logs -f` 跟随。
- 机器重启后不会自动启动；需要开机自启请使用 systemd。

## systemd 服务

推荐使用 systemd 管理长期运行的代理：开机自启、异常退出自动重启、日志进入 journald。核心以前台模式 `start --foreground` 运行，由 systemd 监督：

```ini
# /etc/systemd/system/clush.service
[Unit]
Description=clush mihomo proxy
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
# 换成你的用户名/用户组，并保持与平时执行 clush 的用户一致
User=YOUR_USER
Group=YOUR_GROUP
Environment=CLUSH_HOME=/home/YOUR_USER/.config/clush
ExecStart=/usr/local/bin/clush start --foreground
Restart=on-failure
RestartSec=3

# 仅在启用 TUN 时需要：让服务和子进程 mihomo 拥有 CAP_NET_ADMIN
AmbientCapabilities=CAP_NET_ADMIN CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_BIND_SERVICE

[Install]
WantedBy=multi-user.target
```

说明：

- `clush` 与 `mihomo` 都安装在 `/usr/local/bin/` 时无需额外路径配置；内核在其他位置时，将 `ExecStart` 改为 `/usr/local/bin/clush --core /path/to/mihomo start --foreground`。
- 使用自己的普通用户运行服务，命令行与 TUI（`clush`）就能直接读写同一个 `~/.config/clush`；`User=` 对应的 `HOME` 不是预期目录时，用 `Environment=CLUSH_HOME=...` 明确指定。
- 服务运行期间仍可在另一个终端使用 TUI/CLI 查看状态、切换节点与模式、更新订阅。
- 前台模式下，使用 `journalctl -u clush -f` 查看 `mihomo` 日志。订阅自动更新记录仍写入 `core.log`，可用 `clush logs` 查看。

启用并检查服务：

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now clush
systemctl status clush
journalctl -u clush -f
```

### 在服务运行时操作

- **关闭/重开 TUI 或 CLI 不会影响服务**：退出 `clush` 后核心继续在后台运行。
- **启停、重启核心请使用 systemd**：`sudo systemctl restart clush` / `sudo systemctl stop clush`。服务运行时不要用 `clush start`、`clush stop`、`clush restart` 或 TUI 的 Core 开关去停止核心，否则会绕开 systemd 的进程管理。
- **切换 TUN**：在服务运行时执行 `clush tun on` / `clush tun off`（或 TUI 开关）会只保存偏好并提示需要重启；随后执行：

  ```bash
  clush tun on
  sudo systemctl restart clush
  ```

  服务 unit 中已设置 `AmbientCapabilities=CAP_NET_ADMIN` 时，重启后 TUN 即可生效，无需额外提权。也可以把权限只授予内核二进制（`sudo setcap`），见 [TUN 权限](install.md#tun)。
- **更新订阅/切换节点/切换模式**：运行中的核心会直接应用新配置，不需要重启服务。
- **更新 Geo 数据库**：核心运行中更新后，需要重启服务加载新数据库：

  ```bash
  clush geo update all
  sudo systemctl restart clush
  ```
- **修改端口、控制器、TUN 配置**：编辑 `~/.config/clush/config.toml` 后执行 `sudo systemctl restart clush`。

### 需要重启什么？

| 场景 | 命令 |
| --- | --- |
| 只重启核心（内置后台模式） | `clush restart` |
| 重启 systemd 服务（含核心） | `sudo systemctl restart clush` |
| 仅重载前台核心配置（systemd 管理时） | 同上；`clush` 无法替代服务重启 |
| 重新加载 systemd unit 文件 | `sudo systemctl daemon-reload` |
| 重新打开 TUI/CLI | 直接再次运行 `clush`，无需重启服务 |

返回 [快速开始](index.md) · [文档索引](../index.md)
