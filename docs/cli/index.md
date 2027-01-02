# 命令行

所有子命令都支持 `--help`。本页介绍全局约定，具体命令见：

- [核心与系统命令](command.md)：`tui`、`start/stop/restart/status`、`core`、`logs`、`doctor`、`tun`、`system-proxy`、`env`、`shell-hook`
- [订阅、节点、规则、测速与 Geo](sub.md)：`sub`、`node`、`mode`、`test`、`rules`、`geo`

## 全局选项

全局选项可以放在子命令之前或之后：

| 选项 | 环境变量 | 说明 |
| --- | --- | --- |
| `--home <DIR>` | `CLUSH_HOME` | 数据目录；默认 `~/.config/clush`（遵循 `$XDG_CONFIG_HOME`） |
| `--core <PATH>` | `CLUSH_CORE` | mihomo 内核路径，优先级最高 |

内核查找顺序：`--core` / `CLUSH_CORE` → `core.path` → 与 `clush` 同目录的 `mihomo` → `PATH` 中的 `mihomo`。`clush` 只支持 mihomo。

## 子命令与别名

| 子命令 | 可见别名 | 用途 |
| --- | --- | --- |
| `sub` | `subscription`、`subscriptions`、`subs`；`add` 的别名为 `import`，`auto` 的别名为 `auto-update` | 订阅管理 |
| `node` | `nodes` | 分组与节点切换 |
| `rules` | `rule`、`overrides` | 规则覆写 |
| `geo` | `geodata` | Geo 数据库更新与状态 |
| `core` | `kernel` | 内核路径、版本、配置校验 |
| `test` | `speedtest`、`delay` | 延迟测试 |
| `system-proxy` | `sysproxy`、`sys-proxy` | System proxy |

## 输出约定

- **人类可读输出**写到 stdout；警告和错误写到 stderr。
- **`--json`**：以下命令支持 JSON 输出，stdout 只有 JSON：

  ```text
  status, doctor, mode,
  core path|version|validate,
  sub list|show|auto, node list|mask|unmask|masked, rules list, test, geo status,
  tun, system-proxy
  ```

  `mode <value> --json`、`tun on|off --json`、`system-proxy on|off --json` 会先执行动作，再输出操作后的结构化状态。
- `env`、`shell-hook` 输出可直接被 shell `eval` 的脚本；`logs` 输出纯文本日志。
- 成功退出码为 0；运行错误为 1；参数解析错误为 2；`doctor` 存在 `FAIL` 项时为非 0。

## 常见组合

```bash
# 状态与诊断
clush status
clush status --json
clush doctor --json

# 查看帮助与示例
clush --help
clush node use --help

# 脚本示例：判断核心是否运行
clush status --json | jq -e '.running' >/dev/null && echo running

# 脚本示例：校验配置
clush core validate --json
```

## 目标解析规则

`<TARGET>`（订阅相关命令）依次匹配：

1. 完整 id
2. 精确名称
3. 大小写不敏感的名称
4. 唯一 id 前缀

存在歧义时会报错并提示使用 id。

返回 [文档索引](../index.md) · [核心与系统命令](command.md) · [订阅/节点/规则/Geo](sub.md)
