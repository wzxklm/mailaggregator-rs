//! Tauri 适配层：只负责窗口、协议和命令，业务逻辑都在 `ma-engine`。

#[cfg(target_os = "android")]
mod android;
mod commands;
mod core;
mod error;
mod logging;
mod mailview;
mod notify;
mod prefs;
mod render;
mod self_test;
#[cfg(desktop)]
mod tray;
mod update;

use std::path::{Path, PathBuf};

use ma_engine::image_type;
use mailview::{Access, Mailview, Reply, Source};
use prefs::Session;
use self_test::SelfTest;
use serde::Serialize;
use tauri::{
    AppHandle, Emitter, Manager, State, Url, WebviewUrl, WebviewWindowBuilder, http::Response,
};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::broadcast::error::RecvError;

const MAIN: &str = "main";

struct DataDir(PathBuf);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SelfTestPage {
    url: String,
    link_url: String,
}

#[tauri::command]
fn self_test_page(
    data_dir: State<'_, DataDir>,
    view: State<'_, Mailview>,
    test: State<'_, SelfTest>,
) -> Result<SelfTestPage, String> {
    if !self_test::enabled(&data_dir.0) {
        return Err("self test is disabled".into());
    }
    let (url, link_url) = test.publish_page(&view);
    Ok(SelfTestPage { url, link_url })
}

#[tauri::command]
async fn self_test_finish(
    app: AppHandle,
    data_dir: State<'_, DataDir>,
    test: State<'_, SelfTest>,
    error: Option<String>,
) -> Result<(), String> {
    if !self_test::enabled(&data_dir.0) {
        return Err("self test is disabled".into());
    }
    let result = match test.verdict(error) {
        Err(error) => Err(error),
        Ok(()) => match core::engine(data_dir.0.clone()).await {
            Ok(engine) => engine
                .self_check()
                .await
                .map(|count| format!("ui count={count}"))
                .map_err(|err| format!("vault: {err} ({:?})", engine.vault_status())),
            Err(err) => Err(err.to_string()),
        },
    };
    self_test::report(&result);
    #[cfg(not(target_os = "android"))]
    app.exit(i32::from(result.is_err()));
    #[cfg(target_os = "android")]
    let _ = app;
    Ok(())
}

/// 只允许应用自身页面和邮件正文。其余导航一律拒绝，
/// 邮件中的链接转交系统浏览器。
fn allow_navigation(app: &AppHandle, url: &Url) -> bool {
    if mailview::is_mailview_url(url) {
        return match app.state::<Mailview>().link_target(url) {
            Some(target) => {
                open_link(app, target);
                false
            }
            None => true,
        };
    }
    let host = url.host_str().unwrap_or_default();
    matches!(
        (url.scheme(), host),
        ("tauri", "localhost") | ("http" | "https", "tauri.localhost")
    ) || url.as_str() == "about:blank"
        || (cfg!(debug_assertions) && host == "localhost" && url.port() == Some(1420))
}

/// 打开邮件中的链接。`mailto:` 在应用内写信，其余交给系统浏览器。
fn open_link(app: &AppHandle, target: Url) {
    let test = app.state::<SelfTest>();
    test.record(Access::Open(target.clone()));
    if test.is_active() {
        return;
    }
    if target.scheme() == "mailto" {
        let _ = app.emit_to(MAIN, "compose", target.as_str());
    } else {
        open_browser(app, &target);
    }
}

fn open_browser(app: &AppHandle, url: &Url) {
    if let Err(err) = app.opener().open_url(url.as_str(), None::<&str>) {
        tracing::warn!(%err, "无法打开系统浏览器");
        let _ = app.emit_to(MAIN, "browser-failed", url.as_str());
    }
}

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        #[cfg(desktop)]
        {
            let _ = window.unminimize();
        }
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[cfg(desktop)]
fn sync_all(app: &AppHandle) {
    let dir = app.state::<DataDir>().0.clone();
    tauri::async_runtime::spawn(async move {
        let Ok(engine) = core::engine(dir).await else {
            return;
        };
        for account in engine.accounts().await.unwrap_or_default() {
            if account.settings.enabled {
                // 结果通过账号状态显示。
                tauri::async_runtime::spawn(async move { engine.sync_account(account.id).await });
            }
        }
    });
}

/// 加载正文引用的图片。失败时返回 404，正文显示为缺图。
async fn load_image(data_dir: PathBuf, source: Source) -> Response<Vec<u8>> {
    let load = async {
        let engine = core::engine(data_dir).await.ok()?;
        match source {
            Source::Ready(image) => Some((image.content_type, image.bytes)),
            Source::Embedded(id) => {
                let bytes = engine.download(id).await.ok()?;
                Some((image_type(&bytes)?, bytes))
            }
            Source::Remote { account, url } => engine.remote_image(account, &url).await.ok(),
        }
    };
    match load.await {
        Some((content_type, bytes)) => mailview::image_response(content_type, bytes),
        None => mailview::not_found(),
    }
}

/// 打开核心并开始后台同步，把事件转发给界面和通知。
async fn start(app: AppHandle) {
    let dir = app.state::<DataDir>().0.clone();
    let engine = match core::engine(dir).await {
        Ok(engine) => engine,
        Err(err) => {
            // 界面会在查询状态时得到同样的错误。
            tracing::error!(error = %err.describe(), "核心无法启动");
            return;
        }
    };
    if let Ok(prefs) = engine.setting::<prefs::Preferences>(prefs::KEY).await {
        logging::set_verbose(prefs.verbose_log);
        app.state::<Session>().set_prefs(prefs);
    }
    let mut events = engine.subscribe();
    #[cfg(desktop)]
    engine.set_live(true);
    #[cfg(desktop)]
    update::self_test(&app).await;
    loop {
        match events.recv().await {
            Ok(event) => {
                // Android 在没有界面时也要通知，由 `android` 模块统一处理。
                #[cfg(desktop)]
                if let ma_engine::Event::NewMail { messages, .. } = &event
                    && app.state::<Session>().prefs().notifications
                    && !is_focused(&app)
                {
                    notify::new_mail(messages);
                }
                let _ = app.emit_to(MAIN, "engine", &event);
            }
            // 事件过多时丢失了一部分，让界面整体刷新。
            Err(RecvError::Lagged(_)) => drop(app.emit_to(MAIN, "refresh", ())),
            Err(RecvError::Closed) => return,
        }
    }
}

fn log_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("logs")
}

fn main_window(app: &AppHandle) -> WebviewWindowBuilder<'_, tauri::Wry, AppHandle> {
    let handle = app.clone();
    let window = WebviewWindowBuilder::new(app, MAIN, WebviewUrl::default())
        .on_navigation(move |url| allow_navigation(&handle, url))
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny);
    #[cfg(desktop)]
    let window = window
        .title("MailAggregator")
        .inner_size(1180.0, 760.0)
        .min_inner_size(480.0, 480.0);
    window
}

#[cfg(desktop)]
fn is_focused(app: &AppHandle) -> bool {
    app.get_webview_window(MAIN)
        .is_some_and(|window| window.is_focused().unwrap_or(false))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    // 必须最先注册，第二个实例才会在做其他事情之前退出。
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            show_main(app)
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(tray::Tray::default());
    let app = builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(Mailview::default())
        .manage(SelfTest::default())
        .manage(Session::default())
        .manage(update::Updates::default())
        .register_asynchronous_uri_scheme_protocol(mailview::SCHEME, |ctx, request, responder| {
            if ctx.webview_label() != MAIN {
                return responder.respond(mailview::forbidden());
            }
            let app = ctx.app_handle();
            let (access, reply) = app.state::<Mailview>().handle(&request);
            match access {
                Access::Open(target) => open_link(app, target),
                other => app.state::<SelfTest>().record(other),
            }
            match reply {
                Reply::Now(response) => responder.respond(response),
                Reply::Load(source) => {
                    let dir = app.state::<DataDir>().0.clone();
                    tauri::async_runtime::spawn(async move {
                        responder.respond(load_image(dir, source).await);
                    });
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            self_test_page,
            self_test_finish,
            commands::status,
            commands::unlock,
            commands::unlock_with_passphrase,
            commands::create_passphrase,
            commands::use_session_only,
            commands::reset_vault,
            commands::accounts,
            commands::account_states,
            commands::discover,
            commands::oauth_option,
            commands::add_with_password,
            commands::add_with_oauth,
            commands::reauthorize,
            commands::cancel_authorization,
            commands::change_password,
            commands::update_account,
            commands::set_account_enabled,
            commands::delete_account,
            commands::check_smtp,
            commands::folders,
            commands::messages,
            commands::sync_account,
            commands::sync_folder,
            commands::load_older,
            commands::network_changed,
            commands::open_message,
            commands::set_read,
            commands::set_flagged,
            commands::move_messages,
            commands::delete_messages,
            commands::save_attachment,
            commands::pick_files,
            commands::export_data,
            commands::pick_import,
            commands::import_data,
            commands::drop_file,
            commands::prepare_reply,
            commands::send,
            commands::ai_settings,
            commands::save_ai_settings,
            commands::ask_ai,
            commands::totp_codes,
            commands::add_totp,
            commands::import_totp,
            commands::update_totp,
            commands::delete_totp,
            commands::copy_secret,
            commands::save_preferences,
            commands::set_locale,
            commands::open_log_folder,
            commands::take_open_request,
            commands::request_notifications,
            commands::open_battery_settings,
            commands::leave,
            commands::check_update,
            commands::download_update,
            commands::install_update,
            commands::open_install_settings,
            commands::open_release_page,
        ])
        .setup(|app| {
            #[cfg(target_os = "android")]
            let data_dir = android::data_dir()?;
            #[cfg(not(target_os = "android"))]
            let data_dir = core::data_dir(app.path().app_data_dir()?);
            // Android 在 `NativeCore.init` 中已经初始化。
            #[cfg(desktop)]
            logging::init(&log_dir(&data_dir));
            update::clean(&data_dir);
            app.manage(DataDir(data_dir));

            main_window(app.handle()).build()?;
            notify::init(app.handle());
            #[cfg(desktop)]
            if let Err(err) = tray::init(app.handle()) {
                tracing::warn!(%err, "无法创建托盘图标");
            }
            tauri::async_runtime::spawn(start(app.handle().clone()));
            Ok(())
        })
        .build(tauri::generate_context!());
    match app {
        Ok(app) => app.run(on_event),
        Err(err) => {
            tracing::error!(%err, "应用无法启动");
            self_test::report(&Err(err.to_string()));
            std::process::exit(1);
        }
    }
}

#[cfg(desktop)]
fn on_event(app: &AppHandle, event: tauri::RunEvent) {
    use tauri::RunEvent;

    match event {
        RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::CloseRequested { api, .. },
            ..
        } if label == MAIN => {
            let stay = app.state::<Session>().prefs().close_to_tray
                && app.state::<tray::Tray>().is_visible();
            if stay && let Some(window) = app.get_webview_window(MAIN) {
                api.prevent_close();
                let _ = window.hide();
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => show_main(app),
        // 刚刷新的令牌可能还没有写入磁盘。
        RunEvent::Exit => {
            let dir = app.state::<DataDir>().0.clone();
            tauri::async_runtime::block_on(async {
                let stop = async {
                    if let Ok(engine) = core::engine(dir).await {
                        engine.shutdown().await;
                    }
                };
                let limit = std::time::Duration::from_secs(5);
                let _ = tokio::time::timeout(limit, stop).await;
            });
        }
        _ => {}
    }
}

#[cfg(target_os = "android")]
fn on_event(app: &AppHandle, event: tauri::RunEvent) {
    use tauri::RunEvent;

    match event {
        // 界面关闭后，后台任务和实时接收仍在同一进程中运行。
        RunEvent::ExitRequested { api, .. } => api.prevent_exit(),
        // 进程还在时再次打开应用，需要为新的界面重新创建窗口。
        RunEvent::ActivityRequested { activity_id, .. } => {
            if let Err(err) = main_window(app).activity_id(activity_id).build() {
                tracing::error!(%err, "无法重新创建窗口");
            }
        }
        _ => {}
    }
}
