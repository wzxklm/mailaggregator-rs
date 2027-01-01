//! 与 Kotlin 的边界。后台任务可能在没有 Activity 时启动进程，
//! 因此这里不依赖 Tauri 的任何状态。

// 导出 JNI 符号需要 `no_mangle`，写系统日志需要调用 C 接口。
#![allow(unsafe_code)]

use std::{
    ffi::CString,
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JClass, JObject, JString, JValue},
    sys::{jboolean, jlong, jstring},
};
use ma_engine::{
    Engine, EngineError, Event,
    ma_store::{AndroidContext, KeyStore, KeyStoreError, MessageInfo, android_keystore},
};
use tokio::sync::{
    Mutex,
    broadcast::{Receiver, error::RecvError},
    mpsc, oneshot,
};

use crate::{notify, prefs};

struct Java {
    vm: JavaVM,
    /// `NativeCore` 类。Rust 创建的线程无法按名称找到应用自己的类，必须提前保存。
    class: GlobalRef,
    context: AndroidContext,
    data_dir: PathBuf,
}

static JAVA: OnceLock<Java> = OnceLock::new();
static VISIBLE: AtomicBool = AtomicBool::new(false);
static SERVICE: AtomicBool = AtomicBool::new(false);

pub fn data_dir() -> io::Result<PathBuf> {
    JAVA.get()
        .map(|java| java.data_dir.clone())
        .ok_or_else(|| io::Error::other("NativeCore.init was not called"))
}

pub fn keystore() -> Result<Arc<dyn KeyStore>, KeyStoreError> {
    let java = JAVA
        .get()
        .ok_or_else(|| KeyStoreError::Unavailable("NativeCore.init was not called".into()))?;
    android_keystore(java.context.clone(), "mailaggregator")
}

pub fn log_line(text: &str) {
    let (Ok(tag), Ok(text)) = (CString::new("MailAggregator"), CString::new(text)) else {
        return;
    };
    // SAFETY: 两个指针都指向以 NUL 结尾的字符串，并在调用期间有效。
    unsafe {
        android_log_sys::__android_log_write(
            android_log_sys::LogPriority::INFO as _,
            tag.as_ptr(),
            text.as_ptr(),
        );
    }
}

// ---- 调用 Kotlin ----

/// 调用 `NativeCore` 的静态方法。失败只记录日志，不影响核心。
fn call<T>(
    name: &str,
    f: impl FnOnce(&mut JNIEnv, &JClass) -> jni::errors::Result<T>,
) -> Option<T> {
    let java = JAVA.get()?;
    let mut env = java.vm.attach_current_thread().ok()?;
    let result = env.with_local_frame(16, |env| f(env, java.class.as_obj().into()));
    if result.is_err() {
        // 未清除的异常会让之后的所有 JNI 调用失败。
        let _ = env.exception_clear();
        tracing::warn!(method = name, "调用系统接口失败");
    }
    result.ok()
}

fn call_flag(name: &str, value: bool) {
    call(name, |env, class| {
        env.call_static_method(class, name, "(Z)V", &[JValue::from(value)])
            .map(drop)
    });
}

fn call_plain(name: &str) {
    call(name, |env, class| {
        env.call_static_method(class, name, "()V", &[]).map(drop)
    });
}

pub fn set_realtime(enabled: bool) {
    call_flag("setRealtime", enabled);
}

pub fn request_notifications() {
    call_plain("requestNotifications");
}

pub fn open_battery_settings() {
    call_plain("openBatterySettings");
}

/// 回到桌面，但不结束界面。
pub fn leave() {
    call_plain("leave");
}

pub fn display_name(uri: &str) -> Option<String> {
    call("displayName", |env, class| {
        let uri = env.new_string(uri)?;
        let signature = "(Ljava/lang/String;)Ljava/lang/String;";
        let name = env
            .call_static_method(class, "displayName", signature, &[JValue::from(&uri)])?
            .l()?;
        if name.is_null() {
            return Ok(None);
        }
        Ok(Some(env.get_string(&JString::from(name))?.into()))
    })
    .flatten()
}

pub fn notify_message(message: &MessageInfo, title: &str) {
    call("notifyMessage", |env, class| {
        let title = env.new_string(title)?;
        let text = env.new_string(&message.subject)?;
        env.call_static_method(
            class,
            "notifyMessage",
            "(JLjava/lang/String;Ljava/lang/String;)V",
            &[
                JValue::from(message.id),
                JValue::from(&title),
                JValue::from(&text),
            ],
        )
        .map(drop)
    });
}

pub fn notify_summary(count: usize) {
    let count = i32::try_from(count).unwrap_or(i32::MAX);
    call("notifySummary", |env, class| {
        env.call_static_method(class, "notifySummary", "(I)V", &[JValue::from(count)])
            .map(drop)
    });
}

// ---- 安装更新 ----

type InstallResult = Result<(), EngineError>;

/// 正在等待的安装。再次安装时替换，原先的等待者得到“已取消”。
static INSTALL: std::sync::Mutex<Option<oneshot::Sender<InstallResult>>> =
    std::sync::Mutex::new(None);

/// 用户是否允许本应用安装应用。
pub fn can_install() -> bool {
    call("canInstall", |env, class| {
        env.call_static_method(class, "canInstall", "()Z", &[])?.z()
    })
    .unwrap_or(false)
}

pub fn open_install_settings() {
    call_plain("openInstallSettings");
}

/// 把 APK 交给系统，系统随后请用户确认。返回后文件即可删除。
///
/// 得到的接收端在安装失败或用户取消时收到结果。
pub fn install_package(path: &Path) -> Result<oneshot::Receiver<InstallResult>, EngineError> {
    let (tx, rx) = oneshot::channel();
    // 结果可能在下面的调用返回之前就到达。
    *INSTALL.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
    let error = call("installUpdate", |env, class| {
        let path = env.new_string(path.to_string_lossy())?;
        let signature = "(Ljava/lang/String;)Ljava/lang/String;";
        let error = env
            .call_static_method(class, "installUpdate", signature, &[JValue::from(&path)])?
            .l()?;
        Ok(String::from(env.get_string(&JString::from(error))?))
    });
    match error {
        Some(error) if error.is_empty() => Ok(rx),
        Some(error) => Err(EngineError::UpdateInstall(error)),
        None => Err(EngineError::UpdateInstall(
            "the system interface is not available".into(),
        )),
    }
}

/// 存在期间保持进程运行，用于等待浏览器授权。
pub struct SigningIn;

impl SigningIn {
    pub fn start() -> Self {
        call_flag("setSigningIn", true);
        Self
    }
}

impl Drop for SigningIn {
    fn drop(&mut self) {
        call_flag("setSigningIn", false);
    }
}

// ---- 后台接收 ----

type Flush = mpsc::UnboundedSender<oneshot::Sender<()>>;

/// 取得核心。首次调用时开始把新邮件转为通知，有没有界面都由同一个任务处理。
async fn background() -> Option<(&'static Engine, &'static Flush)> {
    static NOTIFIER: OnceLock<Flush> = OnceLock::new();
    static STARTING: Mutex<()> = Mutex::const_new(());

    let engine = match crate::core::engine(data_dir().ok()?).await {
        Ok(engine) => engine,
        Err(err) => {
            tracing::error!(error = %err.describe(), "核心无法启动");
            return None;
        }
    };
    let _guard = STARTING.lock().await;
    let flush = NOTIFIER.get_or_init(|| {
        let (tx, rx) = mpsc::unbounded_channel();
        tauri::async_runtime::spawn(notify_new_mail(engine, engine.subscribe(), rx));
        tx
    });
    Some((engine, flush))
}

async fn notify_new_mail(
    engine: &'static Engine,
    mut events: Receiver<Event>,
    mut flush: mpsc::UnboundedReceiver<oneshot::Sender<()>>,
) {
    loop {
        tokio::select! {
            // 先处理完已有事件，再回应等待者。
            biased;
            event = events.recv() => match event {
                Ok(Event::NewMail { messages, .. }) => {
                    let enabled = engine
                        .setting::<prefs::Preferences>(prefs::KEY)
                        .await
                        .is_ok_and(|prefs| prefs.notifications);
                    if enabled && !VISIBLE.load(Ordering::Relaxed) {
                        notify::new_mail(&messages);
                    }
                }
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            },
            Some(done) = flush.recv() => drop(done.send(())),
        }
    }
}

/// 界面可见或实时接收服务运行时保持连接，其余时间断开以省电。
fn refresh_live() {
    tauri::async_runtime::spawn(async {
        static UPDATING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        if let Some((engine, _)) = background().await {
            // 读取和设置必须连续完成，否则快速切换时可能留下旧的状态。
            let _guard = UPDATING.lock().unwrap_or_else(PoisonError::into_inner);
            engine.set_live(VISIBLE.load(Ordering::Relaxed) || SERVICE.load(Ordering::Relaxed));
        }
    });
}

async fn sync_once() {
    let Some((engine, flush)) = background().await else {
        return;
    };
    let accounts = match engine.accounts().await {
        Ok(accounts) => accounts,
        Err(err) => {
            tracing::error!(error = %err.describe(), "无法读取账号");
            return;
        }
    };
    let jobs: Vec<_> = accounts
        .into_iter()
        .filter(|account| account.settings.enabled)
        .map(|account| {
            tauri::async_runtime::spawn(async move {
                // 失败原因由核心记录，并显示为账号状态。
                let _ = engine.sync_account(account.id).await;
            })
        })
        .collect();
    let finish = async {
        for job in jobs {
            let _ = job.await;
        }
    };
    // 系统最多给后台任务 10 分钟。
    let _ = tokio::time::timeout(Duration::from_secs(8 * 60), finish).await;
    // 进程随时可能被冻结，通知必须在返回之前发出。
    let (tx, rx) = oneshot::channel();
    if flush.send(tx).is_ok() {
        let _ = rx.await;
    }
}

// ---- 由 Kotlin 调用 ----

/// 记录应用级 Context 和数据目录。可重复调用，只有第一次生效。
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_wzxklm_mailaggregator_NativeCore_init<'l>(
    mut env: JNIEnv<'l>,
    class: JClass<'l>,
    context: JObject<'l>,
    data_dir: JString<'l>,
) {
    guard((), || {
        if JAVA.get().is_some() {
            return;
        }
        let mut prepare = || -> Result<Java, Box<dyn std::error::Error>> {
            let data_dir = PathBuf::from(String::from(env.get_string(&data_dir)?));
            Ok(Java {
                vm: env.get_java_vm()?,
                class: env.new_global_ref(&class)?,
                context: AndroidContext::new(&mut env, &context)?,
                data_dir,
            })
        };
        match prepare() {
            Ok(java) => {
                crate::logging::init(&crate::log_dir(&java.data_dir));
                let _ = JAVA.set(java);
            }
            Err(err) => log_line(&format!("init failed: {err}")),
        }
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_wzxklm_mailaggregator_NativeCore_sync(
    _env: JNIEnv,
    _class: JClass,
) {
    guard((), || tauri::async_runtime::block_on(sync_once()));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_wzxklm_mailaggregator_NativeCore_setVisible(
    _env: JNIEnv,
    _class: JClass,
    visible: jboolean,
) {
    guard((), || {
        VISIBLE.store(visible != 0, Ordering::Relaxed);
        refresh_live();
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_wzxklm_mailaggregator_NativeCore_setServiceRunning(
    _env: JNIEnv,
    _class: JClass,
    running: jboolean,
) {
    guard((), || {
        SERVICE.store(running != 0, Ordering::Relaxed);
        refresh_live();
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_wzxklm_mailaggregator_NativeCore_networkChanged(
    _env: JNIEnv,
    _class: JClass,
) {
    guard((), || {
        tauri::async_runtime::spawn(async {
            if let Some((engine, _)) = background().await {
                engine.network_changed();
            }
        });
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_wzxklm_mailaggregator_NativeCore_openMessage(
    _env: JNIEnv,
    _class: JClass,
    id: jlong,
) {
    guard((), || notify::request_open(id));
}

/// 安装结束。`error` 为空表示成功，`cancelled` 表示用户拒绝。
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_wzxklm_mailaggregator_NativeCore_installFinished<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    error: JString<'l>,
) {
    guard((), || {
        let error = env
            .get_string(&error)
            .map_or_else(|err| err.to_string(), String::from);
        let result = match error.as_str() {
            "" => Ok(()),
            "cancelled" => Err(EngineError::Cancelled),
            _ => Err(EngineError::UpdateInstall(error)),
        };
        let waiting = INSTALL
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(waiting) = waiting {
            let _ = waiting.send(result);
        }
    });
}

/// 供后台任务验证核心可以独立运行。返回空字符串表示成功，否则为错误说明。
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_wzxklm_mailaggregator_NativeCore_selfCheck<'l>(
    env: JNIEnv<'l>,
    _class: JClass<'l>,
) -> jstring {
    let outcome = guard(Err("panicked".to_owned()), || {
        tauri::async_runtime::block_on(async {
            let dir = data_dir().map_err(|err| err.to_string())?;
            let engine = crate::core::engine(dir)
                .await
                .map_err(|err| err.to_string())?;
            engine
                .self_check()
                .await
                .map_err(|err| format!("{err} ({:?})", engine.vault_status()))
        })
    });
    let text = match outcome {
        Ok(count) => {
            log_line(&format!("SELF_TEST ok worker count={count}"));
            String::new()
        }
        Err(err) => {
            log_line(&format!("SELF_TEST failed worker {err}"));
            err
        }
    };
    env.new_string(text)
        .map_or(std::ptr::null_mut(), |text| text.into_raw())
}

/// 在模拟器中添加测试账号，只存在于调试版。
#[cfg(debug_assertions)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_wzxklm_mailaggregator_DebugCore_addAccount<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    server: JString<'l>,
) {
    use ma_engine::{
        ma_net::{Endpoint, Security},
        ma_store::{AccountSettings, AuthKind},
    };

    guard((), || {
        let server = env
            .get_string(&server)
            .map(String::from)
            .unwrap_or_default();
        let parts: Vec<&str> = server.split(':').collect();
        let [host, imap, smtp, user, password] = parts[..] else {
            return log_line("SELF_TEST failed account: bad argument");
        };
        let endpoint = |port: &str| Endpoint {
            host: host.into(),
            port: port.parse().unwrap_or_default(),
            security: Security::Plain,
        };
        let settings = AccountSettings {
            display_name: None,
            user: user.into(),
            imap: endpoint(imap),
            smtp: endpoint(smtp),
            auth: AuthKind::Password,
            proxy: None,
            enabled: true,
            use_idle: true,
        };
        let added = tauri::async_runtime::block_on(async {
            let (engine, _) = background().await.ok_or("core is not available")?;
            let account = engine
                .add_with_password("test@example.com", settings, password.to_owned().into())
                .await
                .map_err(|err| err.describe())?;
            engine
                .sync_account(account.id)
                .await
                .map_err(|err| err.describe())
        });
        match added {
            Ok(()) => log_line("SELF_TEST ok account"),
            Err(err) => log_line(&format!("SELF_TEST failed account {err}")),
        }
    });
}

/// panic 不能越过 JNI 边界，否则会直接终止进程。
fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}
