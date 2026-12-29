# 快速开始

这一章帮助你在几分钟内完成从下载到代理可用的全过程。

1. [安装](install.md)：下载 `clush` 与 `mihomo` 发布包并校验。
2. [运行](run.md)：添加订阅、更新 Geo 数据、启动核心、测速、切换节点并打开 TUI。
3. [后台运行与 systemd](background.md)：内置后台模式、systemd 服务、TUN 提权与重启说明。
4. [下一步](next-step.md)：System proxy、TUN、规则覆写、自动更新与更多参考。

## 最简流程

```bash
tar xzf clush-linux-x86_64.tar.gz && cd clush-linux-x86_64
./clush doctor
./clush sub add --name Main "https://example.com/subscription?token=..." --use
./clush geo update geoip
./clush start
./clush
./clush stop
```

!!! tip "先看 `clush doctor`"
    `doctor` 会检查 mihomo 内核、端口占用、TUN 权限、System proxy 后端与 Geo 数据是否就绪；任何一项失败都会给出处理提示。

返回 [文档索引](../index.md)。
