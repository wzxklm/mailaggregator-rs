//! Tauri 适配层：只负责窗口、协议和命令，业务逻辑都在 `ma-engine`。

#[cfg(target_os = "android")]
mod android;
mod core;
mod mailview;
mod self_test;

use std::path::PathBuf;

use ma_engine::VaultStatus;
use mailview::{Access, Mailview};
use self_test::SelfTest;
use serde::Serialize;
use tauri::{AppHandle, Manager, State, Url, WebviewUrl, WebviewWindowBuilder};

const MAIN: &str = "main";

struct DataDir(PathBuf);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    vault: VaultStatus,
    self_test: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SelfTestPage {
    url: String,
    link_url: String,
}

#[tauri::command]
async fn status(data_dir: State<'_, DataDir>) -> Result<Status, String> {
    let engine = core::engine(data_dir.0.clone())
        .await
        .map_err(|err| err.to_string())?;
    Ok(Status {
        vault: engine.vault_status(),
        self_test: self_test::enabled(&data_dir.0),
    })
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

fn open_link(app: &AppHandle, target: Url) {
    app.state::<SelfTest>().record(Access::Open(target));
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_logging();
    let app = tauri::Builder::default()
        .manage(Mailview::default())
        .manage(SelfTest::default())
        .register_uri_scheme_protocol(mailview::SCHEME, |ctx, request| {
            if ctx.webview_label() != MAIN {
                return mailview::forbidden();
            }
            let app = ctx.app_handle();
            let (access, response) = app.state::<Mailview>().handle(&request);
            match access {
                Access::Open(target) => open_link(app, target),
                other => app.state::<SelfTest>().record(other),
            }
            response
        })
        .invoke_handler(tauri::generate_handler![
            status,
            self_test_page,
            self_test_finish
        ])
        .setup(|app| {
            #[cfg(target_os = "android")]
            let data_dir = android::data_dir()?;
            #[cfg(not(target_os = "android"))]
            let data_dir = core::data_dir(app.path().app_data_dir()?);
            app.manage(DataDir(data_dir));

            let handle = app.handle().clone();
            let window = WebviewWindowBuilder::new(app, MAIN, WebviewUrl::default())
                .on_navigation(move |url| allow_navigation(&handle, url))
                .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny);
            #[cfg(desktop)]
            let window = window
                .title("MailAggregator")
                .inner_size(1180.0, 760.0)
                .min_inner_size(720.0, 480.0);
            window.build()?;
            Ok(())
        })
        .build(tauri::generate_context!());
    match app {
        Ok(app) => app.run(|_, _| {}),
        Err(err) => {
            tracing::error!(%err, "应用无法启动");
            self_test::report(&Err(err.to_string()));
            std::process::exit(1);
        }
    }
}

fn init_logging() {
    // 只输出自身模块的日志：协议库的 trace 日志包含原始命令。
    #[cfg(not(target_os = "android"))]
    {
        use tracing_subscriber::{filter::Targets, prelude::*};
        let filter = Targets::new()
            .with_target("mailaggregator_lib", tracing::Level::INFO)
            .with_target("ma_engine", tracing::Level::INFO)
            .with_target("ma_store", tracing::Level::INFO);
        let layer = tracing_subscriber::fmt::layer().with_filter(filter);
        let _ = tracing_subscriber::registry().with(layer).try_init();
    }
}
