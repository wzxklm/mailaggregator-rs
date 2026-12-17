//! 进程内唯一的 [`Engine`]。界面、后台任务和前台服务共用同一个实例，
//! 避免多个写者同时操作数据库或并发刷新令牌。

use std::path::PathBuf;
#[cfg(not(target_os = "android"))]
use std::sync::Arc;

#[cfg(not(target_os = "android"))]
use ma_engine::ma_store::{KeyStore, KeyStoreError};
use ma_engine::{Engine, EngineError};
use tokio::sync::OnceCell;

static ENGINE: OnceCell<Engine> = OnceCell::const_new();

#[cfg(not(target_os = "android"))]
const SERVICE: &str = "io.github.wzxklm.mailaggregator";

/// 取得核心实例，首次调用时打开。失败后可以重试。
pub async fn engine(data_dir: PathBuf) -> Result<&'static Engine, EngineError> {
    ENGINE
        .get_or_try_init(|| async move { Engine::open(&data_dir, keystore).await })
        .await
}

#[cfg(target_os = "android")]
pub use crate::android::keystore;

#[cfg(not(target_os = "android"))]
pub fn keystore() -> Result<Arc<dyn KeyStore>, KeyStoreError> {
    ma_engine::ma_store::os_keystore(SERVICE)
}

/// 测试时用环境变量改到临时目录，不影响真实数据。
#[cfg(not(target_os = "android"))]
pub fn data_dir(default: PathBuf) -> PathBuf {
    std::env::var_os("MA_DATA_DIR").map_or(default, PathBuf::from)
}
