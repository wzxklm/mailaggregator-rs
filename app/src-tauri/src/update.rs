//! 安装应用更新。检查和下载由核心完成，这里负责选出适用的安装包、核对签名并交给系统。

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use ma_engine::{EngineError, Protection, Update, release_page};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Url};

use crate::{DataDir, MAIN};

/// 每收到这么多数据通知一次界面。
const STEP: u64 = 256 * 1024;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    version: String,
    /// 能否在应用内安装，否则只能打开发布页。
    installable: bool,
    /// 重启后用户需要重新输入的东西。
    notice: Option<Notice>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Notice {
    /// macOS 把没有苹果证书的新版本视为另一个程序，会再次询问钥匙串的访问权限。
    Keychain,
    /// 登录信息没有保存。
    Session,
}

#[derive(Clone, Copy, Serialize)]
struct Progress {
    received: u64,
    total: Option<u64>,
}

/// 检查到的更新和已经下载的安装包。
#[derive(Default)]
pub struct Updates {
    package: Mutex<Option<platform::Package>>,
    ready: Mutex<Option<Ready>>,
    /// 同一时间只下载一份。
    downloading: tokio::sync::Mutex<()>,
}

#[derive(Clone)]
struct Ready {
    package: platform::Package,
    data: Arc<Vec<u8>>,
}

/// 安装文件的临时位置。在数据目录内，其他用户无法替换其中的文件。
fn work_dir(app: &AppHandle) -> PathBuf {
    app.state::<DataDir>().0.join("update")
}

/// 清理上次更新留下的文件。Windows 的安装程序此时可能还没有退出，下次启动再清理。
pub fn clean(data_dir: &Path) {
    let _ = std::fs::remove_dir_all(data_dir.join("update"));
}

/// 查询新版本。已是最新时返回 `None`。
pub async fn check(app: &AppHandle) -> Result<Option<UpdateInfo>, EngineError> {
    let engine = crate::core::engine(app.state::<DataDir>().0.clone()).await?;
    let current = app.package_info().version.to_string();
    let Some(update) = engine.check_update(&current).await? else {
        return Ok(None);
    };
    let package = platform::select(app, &update).inspect_err(|err| {
        tracing::warn!(error = %err.describe(), "更新信息中没有适用的安装包");
    })?;
    let notice = match engine.protection().await? {
        Protection::Session => Some(Notice::Session),
        Protection::SystemKeystore if cfg!(target_os = "macos") => Some(Notice::Keychain),
        _ => None,
    };
    let info = UpdateInfo {
        version: update.version,
        installable: package.is_some(),
        notice,
    };
    let updates = app.state::<Updates>();
    *lock(&updates.package) = package;
    Ok(Some(info))
}

/// 下载最近一次检查到的版本并核对。已经下载过时直接返回。
pub async fn download(app: &AppHandle) -> Result<(), EngineError> {
    platform::prepare(app)?;
    let updates = app.state::<Updates>();
    let _guard = updates.downloading.lock().await;
    let package = lock(&updates.package).clone().ok_or_else(not_found)?;
    let ready = lock(&updates.ready).clone();
    if ready.is_some_and(|ready| ready.package.url() == package.url()) {
        return Ok(());
    }
    let engine = crate::core::engine(app.state::<DataDir>().0.clone()).await?;
    let mut sent = 0;
    let data = engine
        .download_update(package.url(), |received, total| {
            if received - sent >= STEP || total == Some(received) {
                sent = received;
                let _ = app.emit_to(MAIN, "update-progress", Progress { received, total });
            }
        })
        .await?;
    let ready = blocking(move || {
        package.verify(&data)?;
        Ok(Ready {
            package,
            data: Arc::new(data),
        })
    })
    .await?;
    *lock(&updates.ready) = Some(ready);
    Ok(())
}

/// 安装已下载的版本。桌面端成功后随即退出或重启；失败时应用照常运行，可以重试。
pub async fn install(app: &AppHandle) -> Result<(), EngineError> {
    let ready = lock(&app.state::<Updates>().ready).clone();
    let Ready { package, data } = ready.ok_or_else(not_found)?;
    tracing::info!("开始安装更新");
    let result = platform::install(app, package, data).await;
    if let Err(err) = &result {
        tracing::warn!(error = %err.describe(), "更新没有安装");
    }
    result
}

pub fn open_release_page(app: &AppHandle) {
    if let Ok(url) = Url::parse(&release_page()) {
        crate::open_browser(app, &url);
    }
}

/// 由 `scripts/update-test.sh` 驱动：不经界面完成一次更新，把结果写入 `MA_UPDATE_TEST` 指定的文件。
///
/// 只存在于为测试而编译的版本中，它们的更新来自本地服务器。
#[cfg(desktop)]
pub async fn self_test(app: &AppHandle) {
    let path = std::env::var_os("MA_UPDATE_TEST").filter(|_| ma_engine::UPDATE_TEST_BUILD);
    let Some(path) = path else { return };
    let run = async {
        let engine = crate::core::engine(app.state::<DataDir>().0.clone()).await?;
        let count = engine.self_check().await?;
        match check(app).await? {
            None => return Ok(Some(count)),
            Some(info) if !info.installable => {
                return Err(EngineError::UpdateLocation("not installable".into()));
            }
            Some(_) => {}
        }
        download(app).await?;
        install(app).await?;
        Ok(None)
    };
    let (line, code) = match run.await {
        Ok(Some(count)) => {
            let version = &app.package_info().version;
            (format!("current {version} count={count}"), 0)
        }
        // 应用正在退出，由新版本给出结果。
        Ok(None) => return,
        Err(err) => (format!("failed {} {}", err.code(), err.describe()), 1),
    };
    let _ = std::fs::write(path, line);
    app.exit(code);
}

fn not_found() -> EngineError {
    EngineError::UpdateInstall("no update has been downloaded".into())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, EngineError> + Send + 'static,
) -> Result<T, EngineError> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|_| EngineError::Interrupted)?
}

/// 把安装包写入只有当前用户能访问的目录。
fn save(dir: &Path, name: &str, data: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let path = dir.join(name);
    let mut file = std::fs::File::create(&path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(path)
}

#[cfg(desktop)]
mod platform {
    use tauri::utils::{config::BundleType, platform::bundle_type};
    use tauri_plugin_updater::{Error, UpdaterExt};

    use super::*;

    #[derive(Clone)]
    pub struct Package(tauri_plugin_updater::Update);

    impl Package {
        pub fn url(&self) -> &Url {
            &self.0.download_url
        }

        pub fn verify(&self, data: &[u8]) -> Result<(), EngineError> {
            self.0
                .verify(data)
                .map_err(|err| EngineError::UpdatePackage(err.to_string()))
        }
    }

    pub fn prepare(_: &AppHandle) -> Result<(), EngineError> {
        Ok(())
    }

    /// 从清单中选出与当前安装方式对应的安装包。当前位置无法更新时返回 `None`。
    pub fn select(app: &AppHandle, update: &Update) -> Result<Option<Package>, EngineError> {
        if !is_replaceable(app) {
            return Ok(None);
        }
        let invalid = |err: Error| EngineError::UpdateResponse(err.to_string());
        let update = app
            .updater()
            .and_then(|updater| updater.restore_update(update.manifest.clone()))
            .map_err(invalid)?
            .ok_or_else(|| EngineError::UpdateResponse("version is not newer".into()))?;
        Ok(Some(Package(update)))
    }

    /// 安装类型由打包工具写入程序。从源码构建的程序没有标记，绝不能被安装包覆盖。
    fn is_replaceable(app: &AppHandle) -> bool {
        match bundle_type() {
            Some(BundleType::Nsis) => cfg!(windows),
            Some(BundleType::Deb) => Path::new(PKEXEC).exists(),
            // 更新时会在同一目录移动文件，因此目录必须可写。
            #[cfg(target_os = "linux")]
            Some(BundleType::AppImage) => tauri::Manager::env(app)
                .appimage
                .as_ref()
                .and_then(|path| Path::new(path).parent())
                .is_some_and(|dir| tempfile::tempfile_in(dir).is_ok()),
            // 路径中有符号链接时 Tauri 拒绝提供，更新和重启也都不能进行。
            Some(BundleType::App) => tauri::process::current_binary(&tauri::Manager::env(app))
                .is_ok_and(|path| in_app_bundle(&path)),
            _ => false,
        }
    }

    /// 直接从 dmg 运行，或被系统转移到只读位置运行时，都无法替换应用。
    fn in_app_bundle(executable: &Path) -> bool {
        let text = executable.to_string_lossy();
        text.contains(".app/Contents/MacOS/")
            && !text.contains("/AppTranslocation/")
            && !text.starts_with("/Volumes/")
    }

    const PKEXEC: &str = "/usr/bin/pkexec";

    /// 退出和重启都经过 `RunEvent::Exit`，在那里保存刚刷新的令牌。
    pub async fn install(
        app: &AppHandle,
        package: Package,
        data: Arc<Vec<u8>>,
    ) -> Result<(), EngineError> {
        let dir = work_dir(app);
        match bundle_type() {
            Some(BundleType::Nsis) => {
                blocking(move || run_installer(&dir, &data)).await?;
                app.exit(0);
            }
            Some(BundleType::Deb) => {
                blocking(move || install_deb(&dir, &data)).await?;
                app.request_restart();
            }
            Some(BundleType::AppImage | BundleType::App) => {
                blocking(move || package.0.install(data.as_slice()).map_err(install_error)).await?;
                app.request_restart();
            }
            _ => return Err(EngineError::UpdateLocation("unknown package type".into())),
        }
        Ok(())
    }

    fn install_error(err: Error) -> EngineError {
        match err {
            Error::Io(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                EngineError::UpdateLocation(err.to_string())
            }
            err => EngineError::UpdateInstall(err.to_string()),
        }
    }

    fn failed(err: std::io::Error) -> EngineError {
        EngineError::UpdateInstall(err.to_string())
    }

    /// 不使用插件的安装方法：它启动安装程序后直接结束进程，来不及保存令牌；
    /// 而且在启动之前就移除了托盘和窗口，安装程序被安全软件拦截时应用会消失。
    fn run_installer(dir: &Path, data: &[u8]) -> Result<(), EngineError> {
        let path = save(dir, "MailAggregator-setup.exe", data).map_err(failed)?;
        // 只显示进度，不询问；完成后重新打开应用。
        std::process::Command::new(path)
            .args(["/P", "/UPDATE", "/R"])
            .current_dir(dir)
            .spawn()
            .map_err(failed)?;
        Ok(())
    }

    /// 不使用插件的安装方法：用户取消授权后，它会再用自己的窗口索要 sudo 密码。
    fn install_deb(dir: &Path, data: &[u8]) -> Result<(), EngineError> {
        let path = save(dir, "mailaggregator.deb", data).map_err(failed)?;
        let output = std::process::Command::new(PKEXEC)
            .args(["/usr/bin/dpkg", "-i"])
            .arg(&path)
            .output()
            .map_err(failed)?;
        let _ = std::fs::remove_file(path);
        match output.status.code() {
            Some(0) => Ok(()),
            // 用户关闭了授权窗口。
            Some(126) => Err(EngineError::Cancelled),
            _ => {
                let text = String::from_utf8_lossy(&output.stderr);
                let reason = text.trim().lines().next_back().unwrap_or("dpkg failed");
                Err(EngineError::UpdateInstall(reason.to_owned()))
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn read_only_locations_are_not_updated_in_place() {
            for (path, allowed) in [
                (
                    "/Applications/MailAggregator.app/Contents/MacOS/mailaggregator",
                    true,
                ),
                (
                    "/Users/a/Apps/MailAggregator.app/Contents/MacOS/mailaggregator",
                    true,
                ),
                (
                    "/Volumes/MailAggregator/MailAggregator.app/Contents/MacOS/mailaggregator",
                    false,
                ),
                (
                    "/private/var/folders/x/AppTranslocation/1/d/MailAggregator.app/Contents/MacOS/mailaggregator",
                    false,
                ),
                ("/src/target/debug/mailaggregator", false),
            ] {
                assert_eq!(in_app_bundle(Path::new(path)), allowed, "{path}");
            }
        }
    }
}

#[cfg(target_os = "android")]
mod platform {
    use ma_engine::AndroidPackage;

    use super::*;
    use crate::android;

    #[derive(Clone)]
    pub struct Package(AndroidPackage);

    impl Package {
        pub fn url(&self) -> &Url {
            &self.0.url
        }

        pub fn verify(&self, data: &[u8]) -> Result<(), EngineError> {
            self.0.verify(data)
        }
    }

    /// 先确认权限再下载：在 Android 11 上，授予权限会使应用重新启动。
    pub fn prepare(_: &AppHandle) -> Result<(), EngineError> {
        android::can_install()
            .then_some(())
            .ok_or(EngineError::UpdatePermission)
    }

    pub fn select(_: &AppHandle, update: &Update) -> Result<Option<Package>, EngineError> {
        update
            .android
            .clone()
            .map(|package| Some(Package(package)))
            .ok_or_else(|| EngineError::UpdateResponse("no Android package".into()))
    }

    /// 交给系统安装，并等待用户确认。成功时进程会被系统终止，因此通常只会返回错误。
    pub async fn install(
        app: &AppHandle,
        _: Package,
        data: Arc<Vec<u8>>,
    ) -> Result<(), EngineError> {
        let dir = work_dir(app);
        // 用户可能连续点击。前一次交给系统之后才能开始下一次，否则会互相破坏文件。
        static SUBMITTING: Mutex<()> = Mutex::new(());
        let result = blocking(move || {
            let _guard = lock(&SUBMITTING);
            let path = save(&dir, "update.apk", &data)
                .map_err(|err| EngineError::UpdateInstall(err.to_string()))?;
            let result = android::install_package(&path);
            // 内容已经交给系统。
            let _ = std::fs::remove_file(path);
            result
        })
        .await?;
        result.await.unwrap_or(Err(EngineError::Cancelled))
    }
}
