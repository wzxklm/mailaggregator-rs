//! 新邮件通知。点击后打开主窗口并显示该邮件。

use ma_engine::ma_store::MessageInfo;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::prefs::{Locale, Session};

const MESSAGE: &str = "messageId";
/// 一次到达的邮件超过此数量时合并为一条通知。
const SEPARATE: usize = 3;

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
            let _ = handle.emit_to(crate::MAIN, "open-message", id);
        }
    });
    if let Err(err) = result {
        tracing::warn!(%err, "无法接收通知点击");
    }
}

pub fn new_mail(app: &AppHandle, messages: &[MessageInfo]) {
    let session = app.state::<Session>();
    if !session.prefs().notifications || is_focused(app) {
        return;
    }
    if messages.len() > SEPARATE {
        let body = summary(session.locale(), messages.len());
        show(app, "MailAggregator", &body, None);
        return;
    }
    for message in messages {
        let from = &message.from;
        let title = from.name.as_deref().unwrap_or(&from.address);
        show(app, title, &message.subject, Some(message.id));
    }
}

fn summary(locale: Locale, count: usize) -> String {
    match locale {
        Locale::En => format!("{count} new messages"),
        Locale::Zh => format!("收到 {count} 封新邮件"),
    }
}

fn show(app: &AppHandle, title: &str, body: &str, message: Option<i64>) {
    let mut builder = app.notification().builder().title(title).body(body);
    if let Some(id) = message {
        builder = builder.extra(MESSAGE, id);
    }
    if let Err(err) = builder.show() {
        tracing::warn!(%err, "无法显示通知");
    }
}

fn is_focused(app: &AppHandle) -> bool {
    app.get_webview_window(crate::MAIN)
        .is_some_and(|window| window.is_focused().unwrap_or(false))
}
