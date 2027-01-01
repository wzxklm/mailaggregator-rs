# 项目

MailAggregator 的 Rust 重写：一套代码支持 Windows、Linux、macOS、Android。

- `crates/net`：拨号器（TCP / SOCKS5 / TLS）
- `crates/store`：SQLite 与凭据保险箱。主密钥只存系统密钥库；密钥库报错时绝不能生成新密钥
- `crates/auth`：OAuth 流程，提供商配置在 `providers.json`
- `crates/mail`：IMAP、SMTP、MIME
- `crates/engine`：业务核心的唯一入口。它及以上各 crate 都不能依赖 Tauri，因为安卓后台没有界面。每个账号一个任务（`worker.rs`）独占连接，同步算法在 `sync.rs`
- `app/src-tauri`：Tauri 适配层；`app/src`：Svelte 界面，中英双语在 `src/lib/i18n.ts`
- `app/src/lib/app.svelte.ts`：界面状态与全部操作的唯一入口；新增错误代号时须在 `i18n.ts` 补译文（有测试检查）
- `app/src-tauri/gen/android`：Android 工程，已入库并手工修改，不要重新生成。后台接收在 `Background.kt` 和 `Services.kt`，与 Rust 的接口只有 `NativeCore.kt` 和 `src/android.rs`
- 应用内更新：网络部分在 `crates/engine/src/update.rs`（读取发布资产 `latest.json`，由 `scripts/update-manifest.mjs` 签名生成）；安装在 `app/src-tauri/src/update.rs` 和 `Updater.kt`。任何失败都必须报错，不能显示成“已是最新”
- 版本号只写在根目录 `Cargo.toml`；推送 `v*` 标签触发 `release.yml`

约定：

- 服务器报错、断线、响应不完整都必须返回错误，不能当成空结果，否则同步会误删本地邮件
- 邮件正文只能通过 `mailview` 协议放进 `sandbox=""` 的 iframe
- 日志不能出现密码、令牌和原始协议内容
- 源码注释用中文

## 常用命令

```bash
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all --check
# 完整测试：启动本地 GreenMail、Dovecot 和临时密钥环
scripts/mail-servers.sh scripts/with-keyring.sh cargo test --workspace -- --include-ignored
# 开发用命令行，不开界面即可收发邮件
MA_DATA_DIR=/tmp/ma scripts/with-keyring.sh cargo run -p ma-engine --example ma
cd app && npm run build && npm test          # 前端检查与测试
cd app && npm run build && npm run test:ui   # 界面测试，Rust 端由 tests/backend.ts 模拟
cd app && npx tauri dev                      # 在 noVNC 中查看窗口
cd app && npx tauri build --debug --no-bundle
scripts/with-keyring.sh scripts/self-test.sh target/debug/mailaggregator   # 真实窗口自检
# 更新测试：构建 0.0.1 和 0.0.2 两个 AppImage 并实际更新，约 2 分钟；其他安装方式只在 CI 中测试
xvfb-run -a scripts/with-keyring.sh scripts/update-test.sh appimage
```

本地没有 Android SDK、Windows 和 macOS，这些平台由 GitHub Actions（`.github/workflows/ci.yml`）编译和测试。先在开发分支上运行 `gh workflow run ci.yml --ref <分支>`，通过后快进合并到 `main`；已通过的提交在 `main` 上会自动跳过。

# 开发环境

当前运行在 Docker 开发容器内（Ubuntu 22.04，配置见 `.devcontainer/`），用户为 `sandboxuser`，可免密 `sudo`。

## 工具链

- Node.js 22 / npm（未装 pnpm、yarn）；`NODE_OPTIONS` 已将堆上限设为 4 GB
- Python：系统 `python3` 为 3.10；conda 位于 `/opt/conda`，默认不激活 base，项目依赖请新建独立环境
- GPU：RTX 4080（16 GB），CUDA 12.4
- Rust stable（rustup，`~/.cargo/bin`）及 Tauri 的 Linux 依赖
- 其他：`git`、`gh`、`hf`、`jq`、`build-essential`
- 容器内没有 Docker，无法执行 `docker` 命令

## 端口与网络

- `13007`：唯一对外映射的应用端口。服务须监听 `0.0.0.0:13007`，宿主机才能访问；该端口绑定在宿主机所有网卡上，局域网可能可达
- 访问宿主机上的服务用 `host.docker.internal`，不要用 `localhost`
- 新增端口需修改 `docker-compose.yml` 并重建容器

## GUI

- 虚拟显示 `DISPLAY=:99`（1920x1080），可直接运行有界面的程序；OpenGL 为软件渲染
- 在宿主机浏览器查看：`http://localhost:15107/vnc.html`（端口由 `.devcontainer/.env` 的 `NOVNC_PORT` 决定）
- 未预装浏览器

## 持久化

- 重建容器后仍保留：项目目录、`~/.claude`、`~/.config/gh`、`~/.cache/huggingface`、bash 历史
- 其余内容会丢失，包括 apt / 全局 npm / pip 安装的包和 conda 环境。系统级依赖写入 `.devcontainer/Dockerfile`，项目依赖写入项目的依赖清单
