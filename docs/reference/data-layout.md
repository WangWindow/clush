# 数据目录

默认数据目录为 `~/.config/clush`（遵循 `$XDG_CONFIG_HOME`），可用 `--home` 或环境变量 `CLUSH_HOME` 指定其他位置。首次运行时会自动创建目录、`config.toml` 和随机 API secret。

## 文件说明

```text
~/.config/clush/
├── config.toml              应用配置（端口、TUN、System proxy、Geo 源等）
├── subscriptions.toml       订阅列表、URL、各订阅的自动更新设置与当前激活的订阅
├── subscriptions/<id>.yaml  每个订阅最近一次成功下载并转换后的快照
├── overrides.yaml           规则覆写模式与自定义规则
├── node-overrides.yaml      各订阅的节点屏蔽（mask）列表
├── runtime/config.yaml      当前生成的 mihomo 运行配置（自动生成）
├── geo.meta.toml            Geo 文件的来源与更新时间
├── GeoIP.dat / GeoSite.dat  Geo 数据库
├── Country.mmdb / ASN.mmdb  MMDB / ASN 数据库
├── cache.db                 mihomo 的节点选择与 fake-ip 缓存
├── core.state               后台核心运行状态（由 clush 维护）
├── .auto-update.lock        防止同一数据目录重复运行自动更新任务
├── core.log                 后台核心日志和订阅自动更新记录
├── core.log.1               轮转后的旧日志
├── proxy.env / proxy.fish   生效的 System proxy 环境文件
└── gsettings-proxy.backup   GNOME 代理原设置备份（仅 gsettings 后端使用）
```

除 `config.toml` 外，建议通过 `clush` 命令或 TUI 修改其他内容，不要手工编辑 `runtime/config.yaml` 或 `core.state`。

## 备份与迁移

1. 停止核心（以及正在运行的 systemd 服务）。
2. 备份整个数据目录即可同时保存订阅、规则、Geo 数据、配置和缓存。
3. 迁移到新机器时复制到相同路径，或用 `--home <DIR>` / `CLUSH_HOME` 指向新位置。

数据目录包含订阅 URL、控制器 secret 和代理配置，请妥善保管，不要公开分享。

## 重置

停止核心后删除数据目录，下一次运行 `clush` 命令时会重新创建默认配置和新的随机 secret。订阅需要重新添加；记下原订阅 URL 以便恢复。

## 订阅快照

所有订阅在保存前都会归一化为 Clash YAML：

- 原生 Clash / mihomo YAML 直接保存；
- base64 YAML 解码后保存；
- 代理 URI 列表（明文或 base64）以及 SIP008 JSON 会转换为包含 `proxies`、`Proxy` 选择组和 `MATCH,Proxy` 规则的最小 Clash 配置。

不会保留原始下载内容；可运行 `clush sub update` 手动刷新快照，或为每条订阅设置 [自动更新](../cli/sub.md#auto-update)。

## 修改失败时

修改订阅、规则或配置失败时，`clush` 会恢复修改前的文件，并让运行中的核心继续使用旧配置；不会留下半成品。修改 `config.toml` 后，独立后台模式可执行 `clush restart`，systemd 服务请执行 `sudo systemctl restart clush`。

返回 [参考总览](index.md) · [配置参考](configuration.md) · [文档索引](../index.md)
