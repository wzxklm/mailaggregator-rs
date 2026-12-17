//! 新邮件通知。点击后打开主窗口并显示该邮件。

use std::sync::{Mutex, OnceLock, PoisonError};

use ma_engine::ma_store::MessageInfo;
use tauri::{AppHandle, Emitter};

/// 一次到达的邮件超过此数量时合并为一条通知。
const SEPARATE: usize = 3;

static APP: OnceLock<AppHandle> = OnceLock::new();
/// 用户点击通知时界面可能尚未加载，因此先记下，由界面主动来取。
static REQUESTED: Mutex<Option<i64>> = Mutex::new(None);

pub fn init(app: &AppHandle) {
    let _ = APP.set(app.clone());
    #[cfg(desktop)]
    desktop::init(app);
}

pub fn new_mail(messages: &[MessageInfo]) {
    if messages.len() > SEPARATE {
        show_summary(messages.len());
        return;
    }
    for message in messages {
        let from = &message.from;
        show_message(message, from.name.as_deref().unwrap_or(&from.address));
    }
}

#[cfg(target_os = "android")]
use crate::android::{notify_message as show_message, notify_summary as show_summary};
#[cfg(desktop)]
use desktop::{show_message, show_summary};

pub fn request_open(id: i64) {
    *REQUESTED.lock().unwrap_or_else(PoisonError::into_inner) = Some(id);
    if let Some(app) = APP.get() {
        let _ = app.emit_to(crate::MAIN, "open-request", ());
    }
}

pub fn take_request() -> Option<i64> {
    REQUESTED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
}

#[cfg(desktop)]
mod desktop {
    use tauri::Manager;
    use tauri_plugin_notification::NotificationExt;

    use super::{APP, AppHandle, MessageInfo};
    use crate::prefs::{Locale, Session};

    const MESSAGE: &str = "messageId";

    pub fn init(app: &AppHandle) {
        let handle = app.clone();
        let result = app.notification().on_action(move |action| {
            if action.action_id() != "tap" {
                return;
            }
            crate::show_main(&handle);
            let id = action
                .notification()
                .and_then(|n| n.extra().get(MESSAGE)?.as_i64());
            if let Some(id) = id {
                super::request_open(id);
            }
        });
        if let Err(err) = result {
            tracing::warn!(%err, "无法接收通知点击");
        }
    }

    pub fn show_message(message: &MessageInfo, title: &str) {
        show(title, &message.subject, Some(message.id));
    }

    pub fn show_summary(count: usize) {
        let Some(app) = APP.get() else { return };
        let text = match app.state::<Session>().locale() {
            Locale::En => format!("{count} new messages"),
            Locale::Zh => format!("收到 {count} 封新邮件"),
        };
        show("MailAggregator", &text, None);
    }

    fn show(title: &str, body: &str, message: Option<i64>) {
        let Some(app) = APP.get() else { return };
        let mut builder = app.notification().builder().title(title).body(body);
        if let Some(id) = message {
            builder = builder.extra(MESSAGE, id);
        }
        if let Err(err) = builder.show() {
            tracing::warn!(%err, "无法显示通知");
        }
    }
}
