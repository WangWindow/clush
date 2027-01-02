# 订阅、节点、规则、测速与 Geo

## 订阅管理 `sub`

### `sub add [--name NAME] [--use] [--interval MINUTES | --at HH:MM] <URL>`

添加订阅，立即下载、识别格式、校验并写入快照。

| 参数/选项 | 说明 |
| --- | --- |
| `<URL>` | `http://`、`https://` 或 `file:///absolute/path` |
| `-n, --name <NAME>` | 显示名称；省略时从主机名或文件名派生唯一名称 |
| `--use` | 立即设为当前订阅（兼容别名 `--use-now`） |

可以在添加时指定 `--interval` 或 `--at`，直接为这条订阅开启自动更新。

首个订阅自动设为当前订阅；核心正在运行时自动加载新配置，失败则恢复原配置。

```bash
clush sub add --name Main "https://example.com/sub?token=..." --use
clush sub add "https://example.com/sub2"
clush sub import "file:///etc/clush/test.yaml" --name Test
```

### 自动更新 { #auto-update }

每条订阅都有独立的开关和时间，默认关闭。升级后，已有订阅也保持关闭。省略订阅名或 ID 时，命令只作用于当前激活的订阅。

```bash
clush sub auto on Main --interval 120   # Main 每 120 分钟更新
clush sub auto on Test --at 03:30       # Test 每天本地时间 03:30 更新
clush sub auto status Main              # 查看开关、时间和是否在等待核心启动
clush sub auto off Main                 # 关闭，保留时间设置
clush sub auto on Main                  # 恢复之前的设置
clush sub update --all                  # 立即更新全部订阅，包括未开启自动更新的订阅
```

也可以在 [TUI 订阅管理面板](../tui/pages.md#subscriptions_1) 里选中订阅，按 `A` 设置。按 `U` 或点击 `[↻ All]` 可以手动更新全部订阅，保留各自的开关和时间设置。

```text
clush sub auto [on|off|status] [TARGET] [--interval MINUTES | --at HH:MM] [--json]
```

- `on` 时可选择一种时间。首次开启时若未指定，默认为每 360 分钟。只运行 `clush sub auto` 可查看当前订阅的设置。
- `--interval` 接受正整数分钟，从上次成功更新算起。手动更新成功后重新计时。
- `--at` 使用系统本地时间，范围为 `00:00` 到 `23:59`。如果今天的指定时刻已过，且上次成功更新早于该时刻，后台任务会补更一次。例如设置为 `03:30`，早上 8 点启动核心时会补更。如果已在早上 7 点手动更新成功，当天就不会再自动更新。
- 核心运行且至少有一条订阅开启自动更新时，所有订阅共用一个后台进程。它按列表顺序更新到期的订阅，每轮完成后等待 5 秒再检查。停止核心或关闭最后一条自动更新后，进程会在本轮结束后的下一次检查时退出。
- 退出 TUI 或断开 SSH 后仍会自动更新。下次启动核心时会检查到期的订阅。内置后台模式和 `start --foreground` 均支持。
- 自动更新时，如果内容没变，只记录成功时间。如果内容有变化，则替换对应快照，只有当前订阅变更时才热重载核心。失败时保留旧快照，继续处理其他订阅，5 分钟后再检查失败项。用 `clush logs` 查看记录。

`sub list` 的 `AUTO` 列中，`off` 表示关闭，`120m` 表示每 120 分钟，`03:30` 表示每天 03:30。`sub auto`、`sub list` 和 `sub show` 的 JSON 输出都包含 `auto_update`，其中有 `enabled` 和 `interval_minutes` 或 `daily_at`。

### 其他子命令

| 命令 | 说明 |
| --- | --- |
| `sub list [--json]` | 列出订阅；`*` 表示当前激活 |
| `sub show <TARGET> [--json]` | 显示 URL、时间、快照路径、proxy/group/provider/rule 数量 |
| `sub use <TARGET>` | 切换当前订阅；运行中自动加载，失败恢复原配置 |
| `sub update [TARGET...] [--all]` | 更新指定订阅；不带参数更新当前订阅；`--all` 更新全部；单个失败不影响其他项，最终退出码非 0 |
| `sub rename <TARGET> <NEW_NAME>` | 只修改显示名称，保留当前节点和运行配置 |
| `sub remove <TARGET>` | 删除；若删除当前订阅，自动切换到下一个订阅；删空时停止核心并清理运行配置 |

修改会完整生效或保持修改前状态；操作失败时会恢复原配置，不会留下半成品。

## 订阅格式兼容转换

`sub add/update`（以及 TUI 添加/更新）下载后自动识别输入格式：

| 输入格式 | 识别方式 | 结果 |
| --- | --- | --- |
| Clash / mihomo YAML | 顶层为 YAML mapping 且包含 `proxies`/`proxy-providers`/`proxy-groups` | 原样保存 |
| base64(Clash YAML) | 整体 base64 解码后为有效 Clash YAML | 解码后保存 |
| 代理 URI 列表 | 每行一个 `scheme://...`，自动忽略空行、注释与未知行 | 转换为 Clash YAML |
| base64(代理 URI 列表) | 整体 base64 解码后按行解析 | 转换为 Clash YAML |
| Shadowsocks SIP008 JSON | 含 `servers` 数组的 JSON（明文或 base64） | 转换为 Clash YAML |

### 支持的 URI 协议

| 协议 | 主要字段与兼容点 |
| --- | --- |
| `ss` | SIP002（base64/百分号编码 userinfo）、旧版 base64；`obfs-local`/`simple-obfs`、`v2ray-plugin` 插件参数 |
| `ssr` | origin 等协议、base64 密码、`obfsparam`/`protoparam`/`remarks` |
| `vmess` | base64 JSON；WS、gRPC、H2/HTTP2、TCP、TCP+HTTP 伪装；TLS、SNI、ALPN、fingerprint |
| `vless` | TLS、REALITY（`pbk`/`sid`，缺省 fingerprint 时使用 `chrome`）、`flow`、WS/gRPC/H2/TCP |
| `trojan` | 密码、SNI、WS/gRPC/H2、跳过证书校验、ALPN、fingerprint |
| `hysteria2` / `hy2` | 密码、SNI、`insecure`、`obfs`/`obfs-password`、`up`/`down`、`mport`/`ports` |
| `hysteria` | `auth`、`protocol`、`peer`、带宽、`obfs`/`obfsParam` |
| `tuic` | `uuid:password`、拥塞控制、UDP relay mode、ALPN、SNI、`allow_insecure` 等 |
| `socks` / `socks5` | 可省略用户名和密码，兼容 base64 userinfo 与旧版 base64 整体载荷 |
| `http` / `https` | 需显式指定端口（包括 80 和 443）的 HTTP 代理，可带用户名密码、TLS、SNI |
| `anytls` | 密码、SNI、跳过证书校验、fingerprint、ALPN |

### 转换规则

生成的最小 Clash 配置包含：

```yaml
proxies: [...]
proxy-groups:
  - name: Proxy
    type: select
    proxies: [节点..., DIRECT]
rules:
  - MATCH,Proxy
```

- 节点名称清理控制字符后最多 80 个字符，包含去重后缀；空名称使用 `node-N`。
- 重名自动追加 `-2`、`-3`；避开 `DIRECT`、`REJECT`、`GLOBAL`、`Proxy` 等保留名。
- 空行、注释、未知协议、单条损坏 URI 会被跳过；全部无效才报错。
- 目前不支持 sing-box JSON 等非 SIP008 的 JSON 订阅。

### 下载与校验限制

- 本地订阅限普通文件。单个订阅响应上限 32 MiB，请求超时 60 秒；UA 为 `[core] user_agent`（默认 `clash.meta`）。
- HTTPS 使用 rustls + ring + webpki-roots，不依赖系统 OpenSSL。
- 下载失败、格式不支持或新快照无法生成有效配置时，不会覆盖已有快照，也不会破坏正在运行的配置。

## 节点与模式

### `node list [GROUP] [--json]`

不带分组时列出所有分组（类型、当前选中节点、节点数量）；带分组时列出节点、类型、延迟（来自 mihomo 缓存）。

### `node use`

```bash
clush node use [-g GROUP] <NODE>       # 按名称；节点在多个非 GLOBAL 组出现时需要 -g
clush node use -g GROUP --index <N>    # 按组内 1 起始序号
```

- 不带 `-g` 时，在非 `GLOBAL` 分组中查找唯一包含该节点的分组；`GLOBAL` 仅作为兜底。
- `--index` 必须配合 `--group`，且与节点名互斥；索引从 1 开始，`0` 会被拒绝。
- 选择结果会被保存，重启核心后仍然生效。

### 节点屏蔽（mask）

`mask` 用于隐藏不想要的节点，但**不会删除节点定义**：

```bash
clush node mask "香港 02" "剩余流量"   # 屏蔽节点（可一次指定多个）
clush node unmask "香港 02"           # 取消指定节点的屏蔽
clush node unmask --all               # 取消当前订阅的全部屏蔽
clush node masked                     # 查看当前订阅已屏蔽的节点
clush node masked --json
```

- 屏蔽针对当前激活的订阅保存，订阅更新后仍然有效；删除订阅时会一并清理。
- 被屏蔽的节点会保留在订阅快照和生成的运行配置 `proxies` 中，但会从所有代理组成员列表中移除，并对 `include-all` / `include-all-proxies` / 代理集合组应用名称过滤；同时不会出现在 `GLOBAL` 中，因此无法被选中或自动测速使用。
- 取消屏蔽后节点立即恢复到原来的代理组。
- 如果某个分组的所有节点都被屏蔽，会临时添加 `DIRECT` 以保证配置有效并给出警告。
- 核心正在运行时自动热重载，无需手动重启；`node mask|unmask --json` 输出 `subscription_id`、`subscription_name`、`masked`、`changed`、`active`、`reloaded`、`warnings`。

### `mode [rule|global|direct] [--json]`

不带参数时优先读取运行中核心的实际模式，否则输出配置中的模式。切换时写入 `config.toml` 并调用 `PATCH /configs`，失败不会持久化。

## 测速 `test`

```text
clush test [-g GROUP] [-a|--all] [--node NODE]...
           [--url URL] [--timeout MS] [--concurrency N] [--json]
```

| 选项 | 默认 | 说明 |
| --- | --- | --- |
| `-g, --group` | 第一个非 `GLOBAL` 分组 | 指定分组 |
| `-a, --all` | - | 测 `GLOBAL`（全部节点与分组），与 `--group` 互斥 |
| `--node <NODE>` | 整组 | 只测指定节点，可重复 |
| `--url` | `https://www.gstatic.com/generate_204` | 探测 URL |
| `--timeout` | 5000 ms | 单节点超时，范围 100–60000 |
| `--concurrency` | 8 | 并发数，范围 1–64 |

每个目标调用 `GET /proxies/{name}/delay?timeout=...&url=...`，节点名会进行 URI 编码。失败会标记为 timeout 或带错误信息的 failed，不会中断其他节点。

```bash
clush test
clush test --all --concurrency 16
clush test -g Proxy --node DIRECT --node "香港 01"
clush test --url https://cp.cloudflare.com/generate_204 --timeout 3000 --json
```

## 规则覆写 `rules`

| 命令 | 说明 |
| --- | --- |
| `rules list [--json]` | 显示覆写模式、自定义规则与生效规则总数 |
| `rules add <RULE>` | 追加一条规则（写入前校验类型与字段） |
| `rules remove <INDEX>` | 删除指定序号（1 起始） |
| `rules mode [prepend\|append\|replace]` | 查看/设置覆写模式 |
| `rules clear` | 清空全部自定义规则 |

**模式语义**：

- `prepend`（默认）：自定义规则在前，订阅规则在后。
- `append`：订阅规则在前，自定义规则在后。
- `replace`：只使用自定义规则；自定义规则为空时视作未覆写，保留订阅规则。
- 最终无任何规则时自动补 `MATCH,DIRECT`。

支持的规则类型与 mihomo 一致，包括 `DOMAIN`、`DOMAIN-SUFFIX`、`DOMAIN-KEYWORD`、`DOMAIN-REGEX`、`IP-CIDR`、`IP-CIDR6`、`GEOIP`、`GEOSITE`、`RULE-SET`、`AND/OR/NOT`、`PROCESS-NAME`、`DST-PORT`、`MATCH` 等。`rules add` 会先做语法校验；目标分组是否存在等由 mihomo 加载时检查，失败会恢复原规则并提示错误。

```bash
clush rules add 'DOMAIN-SUFFIX,ads.example.com,REJECT'
clush rules mode replace
clush rules list
clush rules clear
```

## Geo 数据库 `geo`

### `geo status [--json]`

显示每个文件的文件名、存在状态、大小、更新时间与来源 URL。

### `geo update [geoip|geosite|mmdb|asn|all] [--url URL]`

不带目标时更新 `all`。`--url` 只能用于单一目标。

| 目标 | 默认保存文件名 | 默认来源（`[geo]` 可覆盖） |
| --- | --- | --- |
| `geoip` | `GeoIP.dat` | MetaCubeX/meta-rules-dat `geoip.dat` |
| `geosite` | `GeoSite.dat` | MetaCubeX/meta-rules-dat `geosite.dat` |
| `mmdb` | `Country.mmdb` | MetaCubeX/meta-rules-dat `country.mmdb` |
| `asn` | `ASN.mmdb` | MetaCubeX/meta-rules-dat `GeoLite2-ASN.mmdb` |

- 每个文件上限 128 MiB，超时 300 秒。
- `.dat` 校验首字节为 protobuf 标签 `0x0a` 且大小 ≥1 KiB；`.mmdb` 校验尾部 256 KiB 内包含 `MaxMind.com` 标记；HTML/JSON 错误页会被拒绝。
- 全部下载并校验通过后才替换旧文件并记录来源信息；任一文件失败不会破坏现有数据。
- 独立后台核心运行时会自动重启加载新数据；systemd 前台服务需执行 `sudo systemctl restart clush`。

```bash
clush geo update geoip
clush geo update all
clush geo status
clush geo update geoip --url https://mirror.example.com/geoip.dat
```

返回 [命令行总览](index.md) · [核心与系统命令](command.md) · [文档索引](../index.md)
