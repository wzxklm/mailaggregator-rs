# MailAggregator

简体中文 | [English](README.en.md)

多账号邮件客户端，支持 Windows、Linux、macOS 和 Android。使用 Rust、Tauri 2 和 Svelte 编写，是 [MailAggregator](https://github.com/wzxklm/MailAggregator) 的重写版本。

## 功能

- 统一收件箱，可按账号和文件夹查看；已读、星标、移动、删除、附件
- 自动查找服务器设置；支持浏览器登录（Gmail、Outlook、Fastmail）、应用专用密码和授权码（QQ、163 等）
- 实时收信（IMAP IDLE）和新邮件通知，每个账号可单独设置 SOCKS5 代理，支持用户名和密码
- 写信、回复、转发，发出的邮件存入“已发送”
- 用 OpenAI 兼容接口翻译和总结邮件，需自行填写服务地址和密钥
- 两步验证码（TOTP）
- 账号和两步验证可导出为加密文件，在其他设备上导入（含密码和登录令牌）
- 检查新版本并在应用内更新，可以关闭自动检查
- 中文和英文界面

密码、令牌和两步验证密钥加密保存，主密钥存放在系统密钥库（Windows 凭据管理器、macOS 钥匙串、Linux Secret Service、Android Keystore）。邮件内容保存在本机数据库中，不加密。邮件正文在隔离环境中显示，不运行脚本，默认不加载远程图片。

## 安装

从 [Releases](https://github.com/wzxklm/mailaggregator-rs/releases) 下载：

| 系统 | 文件 | 说明 |
|---|---|---|
| Windows 10/11 | `*-setup.exe` | 没有代码签名证书，SmartScreen 会提示风险，需选择“更多信息 → 仍要运行” |
| macOS 11 以上 | `*.dmg`（`aarch64` 为 Apple 芯片，`x64` 为 Intel） | 没有经过苹果公证，需在“系统设置 → 隐私与安全性”中允许打开 |
| Linux | `*.deb` 或 `*.AppImage` | 需要 glibc 2.35 以上。没有 Secret Service 时，可以改用主密码 |
| Android 7 以上 | `*.apk` | 需允许安装未知来源的应用 |

0.2.0 及更早的版本没有应用内更新功能，需要手动安装一次新版本，账号和邮件会保留。应用在启动时和之后每天检查一次更新，直接连接 GitHub，不使用账号的代理；是否更新由你决定，也可以在设置中关闭。没有苹果证书，所以 macOS 在每次更新后首次打开时会要求输入登录密码以访问钥匙串，请选择“始终允许”。

每个版本附有 `SHA256SUMS` 用于校验。APK 签名证书的 SHA-256 为 `fa6ebb7e7413c01832b8d39a6303359e6e75129f0c53544e458049ed2b178aa1`。

Android 默认约每 15 分钟检查一次新邮件。需要立即收到通知时，在设置中开启“实时接收新邮件”。部分国产系统会强制清理后台，还需要允许自启动并关闭电池优化。

## 浏览器登录使用的客户端 ID

[`crates/auth/providers.json`](crates/auth/providers.json) 中的 OAuth 客户端 ID 来自 Thunderbird，因此授权页会显示 Thunderbird。它们随时可能停用。请注册自己的客户端 ID 并替换该文件中的值，其他代码不需要修改。

## 构建

需要 Rust stable、Node.js 22 和 [Tauri 的系统依赖](https://v2.tauri.app/start/prerequisites/)。

```bash
cd app
npm ci
npx tauri build
```

项目结构和测试命令见 [CLAUDE.md](CLAUDE.md)。

## 发布

1. 修改 `Cargo.toml` 中的 `version`，这是唯一的版本号。
2. 可选：推送 `release/` 开头的分支，只构建和检查安装包，不创建版本。
3. 推送同名标签，例如 `v0.1.0`。
4. GitHub Actions 构建并检查各平台安装包，然后创建草稿版本。确认后手动发布，发布后用户才会收到更新提示。

Windows 和 macOS 的签名证书是可选的，Android 签名密钥和更新签名密钥在推送标签时必须配置，所需的仓库密钥见 [`release.yml`](.github/workflows/release.yml) 开头。这两个密钥丢失后，已安装的应用无法再更新，请妥善备份。

## 许可证

[PolyForm Noncommercial 1.0.0](LICENSE)，仅限非商业用途。
