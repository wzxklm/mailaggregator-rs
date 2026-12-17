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

    #[cfg(target_os = "linux")]
    tauri::async_runtime::spawn(watch_host(app.clone()));
    #[cfg(not(target_os = "linux"))]
    set_visible(app, true);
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

fn set_visible(app: &AppHandle, visible: bool) {
    let before = app.state::<Tray>().visible.swap(visible, Ordering::Relaxed);
    if before && !visible {
        // 托盘消失后，隐藏的窗口就无法再打开。
        crate::show_main(app);
    }
}

/// 部分 Linux 桌面（例如未装扩展的 GNOME）不显示托盘图标，
/// 托盘也可能在应用启动之后才出现，或者中途消失。
#[cfg(target_os = "linux")]
async fn watch_host(app: AppHandle) {
    use futures_util::StreamExt;

    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    let watch = async {
        let connection = zbus::Connection::session().await?;
        let bus = zbus::fdo::DBusProxy::new(&connection).await?;
        // 先订阅再查询，避免漏掉两者之间的变化。
        let mut changes = bus
            .receive_name_owner_changed_with_args(&[(0, WATCHER)])
            .await?;
        let present = bus.name_has_owner(WATCHER.try_into()?).await?;
        if !present {
            tracing::info!("桌面环境没有托盘，关闭窗口时将直接退出");
        }
        set_visible(&app, present);
        while let Some(change) = changes.next().await {
            set_visible(&app, change.args()?.new_owner().is_some());
        }
        Ok::<_, zbus::Error>(())
    };
    if let Err(err) = watch.await {
        tracing::warn!(%err, "无法得知托盘是否可用");
    }
    // 连接中断后状态未知，按没有托盘处理。
    set_visible(&app, false);
}
