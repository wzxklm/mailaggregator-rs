//! 界面偏好。账号和同步相关的设置由核心管理。

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
};

use serde::{Deserialize, Serialize};
use tauri_plugin_fs::FilePath;

pub const KEY: &str = "preferences";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    #[default]
    En,
    Zh,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Preferences {
    /// 为空时跟随系统。
    pub language: Option<Locale>,
    /// 关闭窗口时留在后台继续接收邮件。
    pub close_to_tray: bool,
    pub notifications: bool,
    /// 仅 Android：用前台服务保持连接，而不是每 15 分钟同步一次。
    pub realtime: bool,
    /// 总是加载远程图片。发件人可以借此得知邮件已被阅读，因此默认关闭。
    pub remote_images: bool,
    pub verbose_log: bool,
    /// 自动检查更新。会直接连接 GitHub。
    pub check_updates: bool,
    /// 用户选择跳过的版本，不再提示。
    pub skipped_version: Option<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: None,
            close_to_tray: true,
            notifications: true,
            realtime: false,
            remote_images: false,
            verbose_log: false,
            check_updates: true,
            skipped_version: None,
        }
    }
}

/// 运行期间的界面状态。
#[derive(Default)]
pub struct Session {
    prefs: Mutex<Preferences>,
    locale: Mutex<Locale>,
    /// 用户选择的待发送文件。界面只持有编号，不能读取任意路径。
    files: Mutex<HashMap<String, FilePath>>,
}

impl Session {
    pub fn prefs(&self) -> Preferences {
        lock(&self.prefs).clone()
    }

    pub fn set_prefs(&self, prefs: Preferences) {
        *lock(&self.prefs) = prefs;
    }

    #[cfg(desktop)]
    pub fn locale(&self) -> Locale {
        *lock(&self.locale)
    }

    pub fn set_locale(&self, locale: Locale) {
        *lock(&self.locale) = locale;
    }

    pub fn files(&self) -> MutexGuard<'_, HashMap<String, FilePath>> {
        lock(&self.files)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
