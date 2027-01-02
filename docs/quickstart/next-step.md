# 下一步

完成基础运行后，可以按需求继续阅读：

| 需求 | 推荐阅读 |
| --- | --- |
| 查看每个命令的参数与 JSON 输出 | [命令行总览](../cli/index.md) |
| 为某条订阅设置更新间隔或每日更新时间 | [订阅自动更新](../cli/sub.md#auto-update) |
| 规则覆写、订阅转换格式、节点切换细节 | [订阅/节点/规则/Geo](../cli/sub.md) |
| 用键盘/鼠标操作 TUI、了解响应式布局 | [TUI 总览](../tui/index.md) · [快捷键](../tui/shortcuts.md) |
| 后台运行、systemd 服务与 TUN 提权 | [后台运行与 systemd](background.md) |
| 修改端口、控制器、TUN、System proxy 与 Geo 源 | [配置参考](../reference/configuration.md) |
| 了解数据文件、备份迁移与重置 | [数据目录](../reference/data-layout.md) |
| 了解内核查找、运行配置覆盖与 TUN | [mihomo 内核](../reference/mihomo.md) |
| 对比 Clash Verge Rev 的使用习惯 | [Clash Verge Rev 对照](../reference/clash-verge-rev.md) |

## 常见维护任务

```bash
# 切换订阅（运行中的核心自动加载新配置，失败恢复原配置）
./clush sub use Backup

# 重命名订阅 / 查看订阅详情
./clush sub rename Main Backup
./clush sub show Main

# 更新全部订阅，逐项报告失败
./clush sub update --all

# 查看/跟随核心日志
./clush logs -n 100
./clush logs -f

# 让 TUI 退出后核心继续运行（默认），或显式停止
./clush
./clush stop
```

遇到问题时先运行：

```bash
./clush doctor
./clush core validate
./clush logs -n 100
```

返回 [快速开始](index.md) · [文档索引](../index.md)
