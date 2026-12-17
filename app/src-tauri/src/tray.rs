//! 托盘图标，以及关闭窗口时留在后台。

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{
    AppHandle, Manager,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

use crate::prefs::{Locale, Session};

const ID: &str = "main";

/// 托盘是否真的可见。看不到托盘时不能隐藏窗口，否则用户无法再打开应用。
#[derive(Default)]
pub struct Tray {
    visible: AtomicBool,
}

impl Tray {
    pub fn is_visible(&self) -> bool {
        self.visible.load(Ordering::Relaxed)
    }
}

pub fn init(app: &AppHandle) -> tauri::Result<()> {
    let mut builder = TrayIconBuilder::with_id(ID)
        .tooltip("MailAggregator")
        .menu(&menu(app, app.state::<Session>().locale())?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => crate::show_main(app),
            "sync" => crate::sync_all(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                crate::show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;

    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let visible = has_host().await;
        handle
            .state::<Tray>()
            .visible
            .store(visible, Ordering::Relaxed);
        if !visible {
            tracing::info!("桌面环境没有托盘，关闭窗口时将直接退出");
        }
    });
    Ok(())
}

pub fn set_locale(app: &AppHandle, locale: Locale) {
    if let Some(tray) = app.tray_by_id(ID)
        && let Ok(menu) = menu(app, locale)
    {
        let _ = tray.set_menu(Some(menu));
    }
}

fn menu(app: &AppHandle, locale: Locale) -> tauri::Result<Menu<tauri::Wry>> {
    let item = |id: &str, en: &str, zh: &str| {
        let text = match locale {
            Locale::En => en,
            Locale::Zh => zh,
        };
        MenuItem::with_id(app, id, text, true, None::<&str>)
    };
    Menu::with_items(
        app,
        &[
            &item("open", "Open MailAggregator", "打开 MailAggregator")?,
            &item("sync", "Check for new mail", "检查新邮件")?,
            &item("quit", "Quit", "退出")?,
        ],
    )
}

/// 部分 Linux 桌面（例如未装扩展的 GNOME）不显示托盘图标。
#[cfg(target_os = "linux")]
async fn has_host() -> bool {
    let check = async {
        let connection = zbus::Connection::session().await.ok()?;
        let bus = zbus::fdo::DBusProxy::new(&connection).await.ok()?;
        let name = "org.kde.StatusNotifierWatcher".try_into().ok()?;
        bus.name_has_owner(name).await.ok()
    };
    check.await.unwrap_or(false)
}

#[cfg(not(target_os = "linux"))]
async fn has_host() -> bool {
    true
}
