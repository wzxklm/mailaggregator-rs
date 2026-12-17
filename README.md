# MailAggregator

多账号邮件聚合客户端，支持 Windows、Linux、macOS 和 Android。使用 Rust、Tauri 2 和 Svelte 编写，是 [MailAggregator](https://github.com/wzxklm/MailAggregator) 的重写版本。

> 正在开发，暂时不能收发邮件。

## 构建

需要 Rust stable、Node.js 22 和 [Tauri 的系统依赖](https://v2.tauri.app/start/prerequisites/)。

```bash
cd app
npm ci
npx tauri build
```

项目结构和测试命令见 [CLAUDE.md](CLAUDE.md)。

## 许可证

[PolyForm Noncommercial 1.0.0](LICENSE)，仅限非商业用途。
