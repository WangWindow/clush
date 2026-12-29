# mihomo 内核

`clush` 只支持 **mihomo** 内核，不接入其他 Clash 系实现。订阅、规则、代理组、延迟测试和 TUN 的行为都以 mihomo 为准。

## 内核查找

`clush` 按以下顺序查找 `mihomo`：

1. `--core <PATH>` / 环境变量 `CLUSH_CORE`
2. `config.toml` 中的 `core.path`
3. 与 `clush` 可执行文件同目录的 `mihomo`
4. `PATH` 中的 `mihomo`

找不到时直接报错，不会回退到其他内核。发布包已经把静态 `mihomo` 和 `clush` 放在同一目录。

```bash
clush core path       # 查看实际使用的内核路径
clush core version    # 查看内核版本
clush core validate   # 按当前订阅和配置校验，不影响运行中的核心
```

## 运行配置

`clush` 会把当前订阅快照、规则覆写和 `config.toml` 合并生成运行配置 `runtime/config.yaml`，启动核心时交给 mihomo 使用。

以下顶层字段由 `clush` 接管，订阅里的同名设置会被覆盖：

```text
mixed-port, allow-lan, bind-address, mode, log-level,
external-controller, secret, tun, rules,
geodata-mode, geo-auto-update, profile
```

需要了解的覆盖行为：

- 混合代理端口由 `[proxy]` 的 `mixed_port` 决定；订阅中的 `port`、`socks-port`、`redir-port`、`tproxy-port` 会被移除。
- `profile.store-selected: true` 与 `profile.store-fake-ip: true` 强制开启，其余 `profile` 设置保留。
- Geo 数据使用 `clush geo update` 管理；自动更新关闭，Geo 文件放在 clush 数据目录。
- 订阅中的 `tun` 设置会被替换为 `[tun]` 的配置。
- `dns`、`hosts`、`proxies`、`proxy-providers`、`proxy-groups`、`rule-providers`、`sniffer` 等订阅内容原样保留。

## 规则覆写如何生效

规则覆写通过 `clush rules` 管理：

- `prepend`（默认）：自定义规则在前，订阅规则在后。
- `append`：订阅规则在前，自定义规则在后。
- `replace`：只使用自定义规则；自定义规则为空时视作未覆写，继续使用订阅规则。
- 合并后没有任何规则时，会自动补充 `MATCH,DIRECT`。

## 节点屏蔽（mask）

节点屏蔽是覆盖层，不会删除订阅快照里的节点：

- 被屏蔽的节点仍保留在 `runtime/config.yaml` 的 `proxies` 列表中，但会从所有 `proxy-groups` 的 `proxies` 成员列表里移除。
- 使用 `include-all`、`include-all-proxies`、`include-all-providers` 或 `use` 引入节点的分组会追加 `exclude-filter`，过滤掉被屏蔽节点的名称（保留原有过滤表达式）。
- 存在被屏蔽的内联节点时，运行配置会生成一个显式的 `GLOBAL` 分组，排除被屏蔽节点和组；取消所有屏蔽后恢复 mihomo 默认的全局分组。
- 如果某个分组屏蔽后没有任何成员，会自动补入 `DIRECT` 并输出警告，避免配置无法加载。
- 屏蔽列表按订阅保存在 `node-overrides.yaml`；订阅更新后仍生效，删除订阅时清理。

## TUN

启用 TUN 需要 root 或 `CAP_NET_ADMIN`，并且系统存在 `/dev/net/tun`。

- 交互终端中缺少权限时，`clush` 会通过 `sudo setcap` 请求为 `mihomo` 授权并提示输入密码；非交互环境会直接给出需要执行的命令。
- 独立后台核心运行中切换 TUN 时，会重启核心使新配置生效；启动失败会恢复原配置并尝试恢复原核心。
- 使用 systemd 前台托管时，切换 TUN 只保存偏好，需要重启服务生效。
- systemd 服务可通过 `AmbientCapabilities` 授予权限，详见 [后台运行与 systemd](../quickstart/background.md)。

## 相关参考

- [配置参考](configuration.md)：`config.toml` 字段与默认值
- [命令行：核心与系统命令](../cli/command.md)：启动、停止、诊断和 TUN 命令
- [后台运行与 systemd](../quickstart/background.md)：长期运行与权限配置

返回 [参考总览](index.md) · [配置参考](configuration.md) · [文档索引](../index.md)
