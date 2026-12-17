//! 与 Kotlin 的边界。后台任务可能在没有 Activity 时启动进程，
//! 因此这里不依赖 Tauri 的任何状态。

// 导出 JNI 符号需要 `no_mangle`，写系统日志需要调用 C 接口。
#![allow(unsafe_code)]

use std::{
    ffi::CString,
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use jni::{
    JNIEnv,
    objects::{JClass, JObject, JString},
    sys::jstring,
};
use ma_engine::ma_store::{AndroidContext, KeyStore, KeyStoreError, android_keystore};

static CONTEXT: OnceLock<(AndroidContext, PathBuf)> = OnceLock::new();

pub fn data_dir() -> io::Result<PathBuf> {
    CONTEXT
        .get()
        .map(|(_, dir)| dir.clone())
        .ok_or_else(|| io::Error::other("NativeCore.init was not called"))
}

pub fn keystore() -> Result<Arc<dyn KeyStore>, KeyStoreError> {
    let (context, _) = CONTEXT
        .get()
        .ok_or_else(|| KeyStoreError::Unavailable("NativeCore.init was not called".into()))?;
    android_keystore(context.clone(), "mailaggregator")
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

/// 记录应用级 Context 和数据目录。可重复调用，只有第一次生效。
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_wzxklm_mailaggregator_NativeCore_init<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    context: JObject<'l>,
    data_dir: JString<'l>,
) {
    guard((), || {
        let Ok(dir) = env.get_string(&data_dir) else {
            return;
        };
        let dir = PathBuf::from(String::from(dir));
        match AndroidContext::new(&mut env, &context) {
            Ok(context) => {
                let _ = CONTEXT.set((context, dir));
            }
            Err(err) => log_line(&format!("init failed: {err}")),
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

/// panic 不能越过 JNI 边界，否则会直接终止进程。
fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}
