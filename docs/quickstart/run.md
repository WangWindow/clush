# 运行

以下示例假设当前目录包含 `clush` 与 `mihomo`，并使用默认数据目录 `~/.config/clush`。

## 1. 检查环境

```bash
./clush doctor
```

`doctor` 检查配置、mihomo 内核、核心状态、端口、TUN 权限、System proxy 后端和 Geo 文件；存在失败项时退出码非 0。

## 2. 添加订阅

```bash
./clush sub add --name Main "https://example.com/subscription?token=..." --use
```

- 支持 Clash YAML、base64 Clash YAML、明文/base64 代理 URI 列表、Shadowsocks SIP008 JSON，下载后自动归一化为 Clash YAML 快照。
- `--name` 可省略，此时从 URL 主机名或文件名派生唯一名称。
- 首个订阅会自动激活；`--use` 强制设为当前订阅。
- 下载或转换失败不会留下半成品，也不会覆盖旧快照。

```bash
./clush sub list
./clush sub show Main
./clush sub update --all
```

## 3. 更新 Geo 数据

订阅规则通常引用 `GEOIP` / `GEOSITE`，首次使用建议更新：

```bash
./clush geo update geoip
./clush geo update geosite      # 规则用到 GEOSITE 时
./clush geo update all          # 一次性更新 GeoIP/GeoSite/MMDB/ASN
./clush geo status
```

Geo 文件下载并校验通过后才会替换旧文件；独立后台核心运行时会自动重启加载新数据，systemd 前台模式会提示重启服务。

## 4. 启动、停止、重启

```bash
./clush start                   # 后台运行，幂等
./clush status                  # 状态与诊断信息
./clush restart                 # 重启
./clush stop                    # 停止并撤销生效的 System proxy
./clush start --foreground      # 前台运行（调试 / systemd）
```

`start` 会先检查配置和端口、确认核心能正常加载并等待就绪；失败时输出 `core.log` 尾部。若使用 systemd 托管核心，请改用 `systemctl` 启停，见 [后台运行与 systemd](background.md)。

## 5. 测速与切换节点

```bash
./clush node list                       # 列出分组
./clush node list Proxy                 # 列出某组节点及延迟
./clush node use -g Proxy DIRECT        # 按名称切换节点
./clush node use -g Proxy --index 2     # 按 1 起始序号切换
./clush test                            # 测第一个非 GLOBAL 分组
./clush test --all                      # 测 GLOBAL 全部成员
./clush test -g Proxy --url https://www.gstatic.com/generate_204 --timeout 3000
./clush mode global                     # rule | global | direct
```

## 6. 打开 TUI

```bash
./clush
```

TUI 使用单屏主界面：顶部为 Core/TUN/System proxy 开关、Rule/Global/Direct 模式与操作按钮，下方同时显示订阅面板和节点列表；Website test 在空间足够时显示。按 `e` 编辑节点屏蔽（mask）、`S` 打开浮动订阅管理、`i` 查看详情、`?` 查看帮助；日志和规则覆写使用命令行。退出 TUI 后核心继续在后台运行。详见 [TUI 总览](../tui/index.md)。

## 7. System proxy

无图形界面的服务器默认使用 `env` 后端：

```bash
./clush system-proxy on
eval "$(./clush env)"                         # 当前 shell 生效
eval "$(./clush shell-hook --shell bash)"     # 写入 ~/.bashrc / ~/.zshrc 以持久化
./clush system-proxy off
```

- 开启后生成 `proxy.env` / `proxy.fish`，包含 `http_proxy`、`https_proxy`、`all_proxy`、对应大写变量和 `no_proxy`。
- `stop` 或 `system-proxy off` 会删除生效文件，但保留配置中的期望状态；下次 `start` 会自动重新发布。
- 桌面环境可设置 `[system_proxy] backend = "gsettings"` 或 `"auto"`，通过 GNOME gsettings 设置并在关闭/停止时恢复原值。

## 8. TUN 模式

```bash
./clush tun on       # 核心运行中：先检查权限，再重启核心
./clush tun status
./clush tun off
./clush start --tun
```

核心运行中启用 TUN 时，权限不足不会停掉正在运行的核心；交互终端会通过 sudo 请求为 `mihomo` 授予 `CAP_NET_ADMIN`（`sudo setcap`），非交互环境则直接报错并给出命令。配置项见 [配置参考](../reference/configuration.md#tun)。

## 9. systemd 服务

使用 systemd 可以实现开机自启和异常退出自动重启。完整的 unit 示例、普通用户与权限（TUN 的 `AmbientCapabilities`）、日志查看以及何时需要重启服务，见 [后台运行与 systemd](background.md)。

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now clush
systemctl status clush
```

返回 [快速开始](index.md) · [文档索引](../index.md)
