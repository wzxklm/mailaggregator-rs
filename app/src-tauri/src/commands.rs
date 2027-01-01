//! 提供给界面的命令。只做参数转换，业务逻辑都在 `ma-engine`。

use std::collections::HashMap;

use ma_engine::{
    AccountState, AiSettings, AiTask, Discovery, Draft, Engine, ExportOptions, File, ImportReport,
    MAX_EXPORT_FILE, OauthOption, Prefilled, ReplyKind, SentCopy, TotpCode, TotpConfig,
    VaultStatus,
    ma_net::Socks5Proxy,
    ma_store::{Account, AccountSettings, FolderInfo, MessageDetail, MessageInfo, MessageQuery},
};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_fs::{FilePath, FsExt, OpenOptions};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::oneshot;

use crate::{
    DataDir,
    error::{CommandError, Result},
    mailview::{Mailview, new_token},
    prefs::{self, Locale, Preferences, Session},
    render::{self, Kind, Options},
    self_test,
    update::{self, UpdateInfo},
};

/// 附件总大小上限。绝大多数服务商的限制都低于此值。
const MAX_FILES: u64 = 50 * 1024 * 1024;

async fn engine(app: &AppHandle) -> Result<&'static Engine> {
    Ok(crate::core::engine(app.state::<DataDir>().0.clone()).await?)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    vault: VaultStatus,
    self_test: bool,
    preferences: Preferences,
    version: String,
    mobile: bool,
}

#[tauri::command]
pub async fn status(app: AppHandle) -> Result<Status> {
    let engine = engine(&app).await?;
    Ok(Status {
        vault: engine.vault_status(),
        self_test: self_test::enabled(&app.state::<DataDir>().0),
        preferences: engine.setting(prefs::KEY).await?,
        version: app.package_info().version.to_string(),
        mobile: cfg!(mobile),
    })
}

// ---- 保险箱 ----

#[tauri::command]
pub async fn unlock(app: AppHandle) -> Result<VaultStatus> {
    Ok(engine(&app).await?.unlock(crate::core::keystore).await?)
}

#[tauri::command]
pub async fn unlock_with_passphrase(app: AppHandle, passphrase: String) -> Result<()> {
    Ok(engine(&app)
        .await?
        .unlock_with_passphrase(passphrase)
        .await?)
}

#[tauri::command]
pub async fn create_passphrase(app: AppHandle, passphrase: String) -> Result<()> {
    Ok(engine(&app).await?.create_passphrase(passphrase).await?)
}

#[tauri::command]
pub async fn use_session_only(app: AppHandle) -> Result<()> {
    Ok(engine(&app).await?.use_session_only().await?)
}

#[tauri::command]
pub async fn reset_vault(app: AppHandle) -> Result<VaultStatus> {
    Ok(engine(&app)
        .await?
        .reset_vault(crate::core::keystore)
        .await?)
}

// ---- 账号 ----

#[tauri::command]
pub async fn accounts(app: AppHandle) -> Result<Vec<Account>> {
    Ok(engine(&app).await?.accounts().await?)
}

#[tauri::command]
pub async fn account_states(app: AppHandle) -> Result<HashMap<i64, AccountState>> {
    Ok(engine(&app).await?.states())
}

#[tauri::command]
pub async fn discover(
    app: AppHandle,
    email: String,
    proxy: Option<Socks5Proxy>,
) -> Result<Option<Discovery>> {
    Ok(engine(&app).await?.discover(&email, proxy.as_ref()).await?)
}

#[tauri::command]
pub async fn oauth_option(app: AppHandle, host: String) -> Result<Option<OauthOption>> {
    Ok(engine(&app).await?.oauth_option(&host))
}

#[tauri::command]
pub async fn add_with_password(
    app: AppHandle,
    email: String,
    settings: AccountSettings,
    password: String,
) -> Result<Account> {
    Ok(engine(&app)
        .await?
        .add_with_password(&email, settings, password.into())
        .await?)
}

#[tauri::command]
pub async fn add_with_oauth(
    app: AppHandle,
    email: String,
    settings: AccountSettings,
) -> Result<Account> {
    #[cfg(target_os = "android")]
    let _running = crate::android::SigningIn::start();
    let account = engine(&app)
        .await?
        .add_with_oauth(&email, settings, |url| crate::open_browser(&app, url))
        .await;
    crate::show_main(&app);
    Ok(account?)
}

#[tauri::command]
pub async fn reauthorize(app: AppHandle, id: i64) -> Result<()> {
    #[cfg(target_os = "android")]
    let _running = crate::android::SigningIn::start();
    let result = engine(&app)
        .await?
        .reauthorize(id, |url| crate::open_browser(&app, url))
        .await;
    crate::show_main(&app);
    Ok(result?)
}

#[tauri::command]
pub async fn cancel_authorization(app: AppHandle) -> Result<()> {
    engine(&app).await?.cancel_authorization();
    Ok(())
}

#[tauri::command]
pub async fn change_password(app: AppHandle, id: i64, password: String) -> Result<()> {
    Ok(engine(&app)
        .await?
        .change_password(id, password.into())
        .await?)
}

#[tauri::command]
pub async fn update_account(app: AppHandle, id: i64, settings: AccountSettings) -> Result<()> {
    Ok(engine(&app).await?.update_account(id, settings).await?)
}

#[tauri::command]
pub async fn set_account_enabled(app: AppHandle, id: i64, enabled: bool) -> Result<()> {
    Ok(engine(&app).await?.set_enabled(id, enabled).await?)
}

#[tauri::command]
pub async fn delete_account(app: AppHandle, id: i64) -> Result<()> {
    Ok(engine(&app).await?.delete_account(id).await?)
}

#[tauri::command]
pub async fn check_smtp(app: AppHandle, id: i64) -> Result<()> {
    Ok(engine(&app).await?.check_smtp(id).await?)
}

// ---- 邮件 ----

#[tauri::command]
pub async fn folders(app: AppHandle, account: i64) -> Result<Vec<FolderInfo>> {
    Ok(engine(&app).await?.folders(account).await?)
}

#[tauri::command]
pub async fn messages(app: AppHandle, query: MessageQuery) -> Result<Vec<MessageInfo>> {
    Ok(engine(&app).await?.messages(query).await?)
}

#[tauri::command]
pub async fn sync_account(app: AppHandle, id: i64) -> Result<()> {
    Ok(engine(&app).await?.sync_account(id).await?)
}

#[tauri::command]
pub async fn sync_folder(app: AppHandle, id: i64) -> Result<()> {
    Ok(engine(&app).await?.sync_folder(id).await?)
}

#[tauri::command]
pub async fn load_older(app: AppHandle, folder: i64) -> Result<()> {
    Ok(engine(&app).await?.load_older(folder).await?)
}

#[tauri::command]
pub async fn network_changed(app: AppHandle) -> Result<()> {
    engine(&app).await?.network_changed();
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedMessage {
    detail: MessageDetail,
    url: String,
    /// 有远程图片且尚未加载。
    blocked_images: bool,
}

#[tauri::command]
pub async fn open_message(
    app: AppHandle,
    view: State<'_, Mailview>,
    id: i64,
    remote_images: bool,
) -> Result<OpenedMessage> {
    let message = engine(&app).await?.open_message(id).await?;
    let options = Options {
        account: message.detail.info.account_id,
        attachments: &message.detail.attachments,
        remote_images,
        kind: if message.is_html {
            Kind::Html
        } else {
            Kind::Text
        },
    };
    Ok(OpenedMessage {
        url: render::publish(&view, &message.body, &options),
        blocked_images: !remote_images && message.body.has_remote_images(),
        detail: message.detail,
    })
}

#[tauri::command]
pub async fn set_read(app: AppHandle, ids: Vec<i64>, read: bool) -> Result<()> {
    Ok(engine(&app).await?.set_read(&ids, read).await?)
}

#[tauri::command]
pub async fn set_flagged(app: AppHandle, ids: Vec<i64>, flagged: bool) -> Result<()> {
    Ok(engine(&app).await?.set_flagged(&ids, flagged).await?)
}

#[tauri::command]
pub async fn move_messages(app: AppHandle, ids: Vec<i64>, folder: i64) -> Result<()> {
    Ok(engine(&app).await?.move_messages(&ids, folder).await?)
}

#[tauri::command]
pub async fn delete_messages(app: AppHandle, ids: Vec<i64>, permanent: bool) -> Result<()> {
    Ok(engine(&app).await?.delete_messages(&ids, permanent).await?)
}

/// 选择位置并保存附件。用户取消时返回 `false`。
#[tauri::command]
pub async fn save_attachment(app: AppHandle, id: i64) -> Result<bool> {
    let engine = engine(&app).await?;
    let info = engine.attachment(id).await?;
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .set_file_name(safe_name(&info.file_name))
        .save_file(move |path| drop(tx.send(path)));
    let Ok(Some(path)) = rx.await else {
        return Ok(false);
    };
    let data = engine.download(id).await?;
    let handle = app.clone();
    blocking(move || {
        use std::io::Write;
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        let mut file = handle.fs().open(path, options)?;
        file.write_all(&data)?;
        file.flush()
    })
    .await?
    .map_err(|err| CommandError::new("file", err))?;
    Ok(true)
}

// ---- 导入导出 ----

/// 生成导出文件后让用户选择保存位置。用户取消时返回 `false`。
#[tauri::command]
pub async fn export_data(app: AppHandle, password: String, options: ExportOptions) -> Result<bool> {
    let data = engine(&app)
        .await?
        .export_data(password.into(), options)
        .await?;
    let name = format!(
        "mailaggregator-{}.json",
        chrono::Local::now().format("%Y%m%d")
    );
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .set_file_name(name)
        .add_filter("JSON", &["json"])
        .save_file(move |path| drop(tx.send(path)));
    let Ok(Some(path)) = rx.await else {
        return Ok(false);
    };
    let handle = app.clone();
    blocking(move || {
        use std::io::Write;
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        let mut file = handle.fs().open(path, options)?;
        file.write_all(&data)?;
        file.flush()
    })
    .await?
    .map_err(|err| CommandError::new("file", err))?;
    Ok(true)
}

/// 选择要导入的文件，返回在 [`import_data`] 中使用的编号。
#[tauri::command]
pub async fn pick_import(app: AppHandle) -> Result<Option<PickedFile>> {
    let (tx, rx) = oneshot::channel();
    let dialog = app.dialog().file();
    // Android 按 MIME 类型过滤，经聊天软件或下载得到的文件常被标为未知类型而无法选择。
    #[cfg(desktop)]
    let dialog = dialog.add_filter("JSON", &["json"]);
    dialog.pick_file(move |path| drop(tx.send(path)));
    let Some(path) = rx.await.ok().flatten() else {
        return Ok(None);
    };
    let id = new_token();
    let name = file_name(&path);
    app.state::<Session>().files().insert(id.clone(), path);
    Ok(Some(PickedFile { id, name, size: 0 }))
}

/// 导入成功后忘记文件位置；密码错误时保留，以便重试。
#[tauri::command]
pub async fn import_data(app: AppHandle, file: String, password: String) -> Result<ImportReport> {
    use std::io::Read;
    let engine = engine(&app).await?;
    let path = app.state::<Session>().files().get(&file).cloned();
    let path = path.ok_or_else(|| CommandError::new("file", "file is no longer available"))?;
    let handle = app.clone();
    let data = blocking(move || {
        let mut data = Vec::new();
        handle
            .fs()
            .open(path, read_only())?
            .take(MAX_EXPORT_FILE + 1)
            .read_to_end(&mut data)?;
        Ok::<_, std::io::Error>(data)
    })
    .await?
    .map_err(|err| CommandError::new("file", err))?;
    if data.len() as u64 > MAX_EXPORT_FILE {
        return Err(CommandError::new("export_format", "file is too large"));
    }
    let report = engine.import_data(&data, password.into()).await?;
    app.state::<Session>().files().remove(&file);
    Ok(report)
}

// ---- 写信 ----

#[derive(Serialize)]
pub struct PickedFile {
    id: String,
    name: String,
    size: u64,
}

#[tauri::command]
pub async fn pick_files(app: AppHandle) -> Result<Vec<PickedFile>> {
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .pick_files(move |paths| drop(tx.send(paths)));
    let paths = rx.await.ok().flatten().unwrap_or_default();
    let handle = app.clone();
    blocking(move || {
        paths
            .into_iter()
            .map(|path| {
                let size = handle
                    .fs()
                    .open(path.clone(), read_only())
                    .and_then(|file| file.metadata())
                    .map_err(|err| CommandError::new("file", err))?
                    .len();
                let id = new_token();
                let name = file_name(&path);
                handle.state::<Session>().files().insert(id.clone(), path);
                Ok(PickedFile { id, name, size })
            })
            .collect()
    })
    .await?
}

#[tauri::command]
pub fn drop_file(session: State<'_, Session>, id: String) {
    session.files().remove(&id);
}

#[tauri::command]
pub async fn prepare_reply(app: AppHandle, id: i64, kind: ReplyKind) -> Result<Prefilled> {
    Ok(engine(&app).await?.prepare_reply(id, kind).await?)
}

#[tauri::command]
pub async fn send(app: AppHandle, draft: Draft, files: Vec<String>) -> Result<SentCopy> {
    let engine = engine(&app).await?;
    let paths: Vec<FilePath> = {
        let session = app.state::<Session>();
        let known = session.files();
        files
            .iter()
            .filter_map(|id| known.get(id).cloned())
            .collect()
    };
    if paths.len() != files.len() {
        return Err(CommandError::new("file", "file is no longer available"));
    }
    let handle = app.clone();
    let attachments = blocking(move || read_files(&handle, paths)).await??;
    let sent = engine.send(draft, attachments).await?;
    let session = app.state::<Session>();
    session.files().retain(|id, _| !files.contains(id));
    Ok(sent)
}

fn read_files(app: &AppHandle, paths: Vec<FilePath>) -> Result<Vec<File>> {
    use std::io::Read;
    let mut total = 0;
    paths
        .into_iter()
        .map(|path| {
            let name = file_name(&path);
            let failed = |err| CommandError::new("file", format!("{name}: {err}"));
            let file = app.fs().open(path, read_only()).map_err(failed)?;
            let mut data = Vec::new();
            file.take(MAX_FILES + 1)
                .read_to_end(&mut data)
                .map_err(failed)?;
            total += data.len() as u64;
            if total > MAX_FILES {
                return Err(CommandError::new("message_too_large", &name));
            }
            let content_type = mime_guess::from_path(&name)
                .first_or_octet_stream()
                .to_string();
            Ok(File {
                name,
                content_type,
                data,
            })
        })
        .collect()
}

fn read_only() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true);
    options
}

fn file_name(path: &FilePath) -> String {
    let text = path.to_string();
    #[cfg(target_os = "android")]
    if let Some(name) = crate::android::display_name(&text) {
        return safe_name(&name);
    }
    let name = text.rsplit(['/', '\\']).next().unwrap_or_default();
    if name.is_empty() {
        "attachment".into()
    } else {
        name.to_owned()
    }
}

/// 附件名由发件人决定，不能让它指向其他目录或隐藏文件。
fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            // 文字方向控制符可以伪装扩展名。
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '_',
            c => c,
        })
        .take(150)
        .collect();
    let name = name.trim_matches(['.', ' ']);
    if name.is_empty() {
        "attachment".into()
    } else {
        name.to_owned()
    }
}

// ---- AI ----

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiConfig {
    #[serde(flatten)]
    settings: AiSettings,
    has_key: bool,
}

#[tauri::command]
pub async fn ai_settings(app: AppHandle) -> Result<AiConfig> {
    let engine = engine(&app).await?;
    Ok(AiConfig {
        settings: engine.ai_settings().await?,
        has_key: engine.has_ai_key().await?,
    })
}

#[tauri::command]
pub async fn save_ai_settings(
    app: AppHandle,
    settings: AiSettings,
    key: Option<String>,
) -> Result<()> {
    Ok(engine(&app)
        .await?
        .save_ai_settings(settings, key.map(Into::into))
        .await?)
}

#[derive(Serialize)]
pub struct AiAnswer {
    url: String,
    truncated: bool,
}

#[tauri::command]
pub async fn ask_ai(
    app: AppHandle,
    view: State<'_, Mailview>,
    id: i64,
    task: AiTask,
    language: Option<String>,
) -> Result<AiAnswer> {
    let answer = engine(&app).await?.ask_ai(id, task, language).await?;
    let options = Options {
        account: 0,
        attachments: &[],
        // 邮件内容可以诱导模型输出图片地址，借此把信息带出去。
        remote_images: false,
        kind: Kind::Markdown,
    };
    Ok(AiAnswer {
        url: render::publish(&view, &answer.body, &options),
        truncated: answer.truncated,
    })
}

// ---- 两步验证 ----

#[tauri::command]
pub async fn totp_codes(app: AppHandle) -> Result<Vec<TotpCode>> {
    Ok(engine(&app).await?.totp_codes().await?)
}

#[tauri::command]
pub async fn add_totp(app: AppHandle, config: TotpConfig, secret: String) -> Result<i64> {
    Ok(engine(&app).await?.add_totp(config, secret.into()).await?)
}

#[tauri::command]
pub async fn import_totp(app: AppHandle, uri: String) -> Result<i64> {
    Ok(engine(&app).await?.import_totp(&uri).await?)
}

#[tauri::command]
pub async fn update_totp(
    app: AppHandle,
    id: i64,
    config: TotpConfig,
    secret: Option<String>,
) -> Result<()> {
    Ok(engine(&app)
        .await?
        .update_totp(id, config, secret.map(Into::into))
        .await?)
}

#[tauri::command]
pub async fn delete_totp(app: AppHandle, id: i64) -> Result<()> {
    Ok(engine(&app).await?.delete_totp(id).await?)
}

/// 复制验证码，并要求剪贴板历史不要保存它。
#[tauri::command]
pub fn copy_secret(app: AppHandle, text: String) -> Result<()> {
    app.clipboard()
        .write_secret(text)
        .map_err(|err| CommandError::new("clipboard", err))
}

// ---- 设置 ----

#[tauri::command]
pub async fn save_preferences(app: AppHandle, preferences: Preferences) -> Result<()> {
    let engine = engine(&app).await?;
    engine.set_setting(prefs::KEY, preferences.clone()).await?;
    crate::logging::set_verbose(preferences.verbose_log);
    #[cfg(target_os = "android")]
    if app.state::<Session>().prefs().realtime != preferences.realtime {
        crate::android::set_realtime(preferences.realtime);
    }
    app.state::<Session>().set_prefs(preferences);
    Ok(())
}

/// 用户点击通知后要打开的邮件。取出后即清除。
#[tauri::command]
pub fn take_open_request() -> Option<i64> {
    crate::notify::take_request()
}

/// 请求显示通知的权限。桌面系统不需要。
#[tauri::command]
pub fn request_notifications() {
    #[cfg(target_os = "android")]
    crate::android::request_notifications();
}

#[tauri::command]
pub fn open_battery_settings() {
    #[cfg(target_os = "android")]
    crate::android::open_battery_settings();
}

/// 在最外层按下返回键：回到桌面，应用保持原状。
#[tauri::command]
pub fn leave() {
    #[cfg(target_os = "android")]
    crate::android::leave();
}

/// 界面实际使用的语言，用于托盘菜单和通知。
#[tauri::command]
pub fn set_locale(app: AppHandle, locale: Locale) {
    app.state::<Session>().set_locale(locale);
    #[cfg(desktop)]
    crate::tray::set_locale(&app, locale);
}

#[tauri::command]
pub fn open_log_folder(app: AppHandle) -> Result<()> {
    let dir = crate::log_dir(&app.state::<DataDir>().0);
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|err| CommandError::new("file", err))
}

// ---- 更新 ----

/// 查询新版本。已是最新时返回 `null`，无法得知时返回错误。
#[tauri::command]
pub async fn check_update(app: AppHandle) -> Result<Option<UpdateInfo>> {
    Ok(update::check(&app).await?)
}

/// 下载检查到的版本，进度通过 `update-progress` 事件发送。
#[tauri::command]
pub async fn download_update(app: AppHandle) -> Result<()> {
    Ok(update::download(&app).await?)
}

/// 安装已下载的版本。成功后应用会重启，Android 上由系统替换。
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<()> {
    Ok(update::install(&app).await?)
}

/// 打开“安装未知应用”的系统设置。仅用于 Android。
#[tauri::command]
pub fn open_install_settings() {
    #[cfg(target_os = "android")]
    crate::android::open_install_settings();
}

#[tauri::command]
pub fn open_release_page(app: AppHandle) {
    update::open_release_page(&app);
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|err| CommandError::new("interrupted", err))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_names_cannot_escape_the_folder() {
        for (name, expected) in [
            ("报告 2026.pdf", "报告 2026.pdf"),
            ("../../.bashrc", "_.._.bashrc"),
            ("C:\\a\\b.exe", "C__a_b.exe"),
            ("invoice\u{202e}fdp.exe", "invoice_fdp.exe"),
            ("...", "attachment"),
        ] {
            assert_eq!(safe_name(name), expected);
        }
    }
}
