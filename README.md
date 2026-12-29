# clush

面向 Linux 终端的代理管理工具。

- GitHub 仓库：<https://github.com/WangWindow/clush>
- 在线文档：<https://modestwang.cn/clush/>（源文件见 [docs/index.md](docs/index.md)）

## 快速开始

从 [GitHub Releases](https://github.com/WangWindow/clush/releases) 下载发布包（内含静态 `clush`、`mihomo`）：

```bash
tar xzf clush-linux-x86_64.tar.gz && cd clush-linux-x86_64
./clush doctor
./clush sub add --name Main "https://example.com/subscription?token=..." --use
./clush geo update geoip
./clush start
./clush                             # 打开 TUI
./clush stop
```

也可以把 `clush` 与 `mihomo` 放入 `PATH`：

```bash
sudo install -Dm755 clush /usr/local/bin/clush
sudo install -Dm755 mihomo /usr/local/bin/mihomo
```

## License

[MIT](LICENSE)
