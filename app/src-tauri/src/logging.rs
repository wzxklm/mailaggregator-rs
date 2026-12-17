//! 日志写入文件，按天分割，保留 7 天。
//!
//! 只记录自身模块：协议库的日志含有原始命令和凭据。

use std::{path::Path, sync::OnceLock};

use tracing::Level;
use tracing_appender::{
    non_blocking::WorkerGuard,
    rolling::{RollingFileAppender, Rotation},
};
use tracing_subscriber::{Registry, filter::Targets, prelude::*, reload};

static FILTER: OnceLock<reload::Handle<Targets, Registry>> = OnceLock::new();
static GUARD: OnceLock<WorkerGuard> = OnceLock::new();

pub fn init(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("mailaggregator")
        .filename_suffix("log")
        .max_log_files(7)
        .build(dir);
    let Ok(appender) = appender else {
        return;
    };
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let (filter, handle) = reload::Layer::new(targets(false));
    let layer = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(writer);
    if tracing_subscriber::registry()
        .with(filter)
        .with(layer)
        .try_init()
        .is_ok()
    {
        let _ = FILTER.set(handle);
        let _ = GUARD.set(guard);
    }
}

pub fn set_verbose(verbose: bool) {
    if let Some(handle) = FILTER.get() {
        let _ = handle.reload(targets(verbose));
    }
}

fn targets(verbose: bool) -> Targets {
    let level = if verbose { Level::DEBUG } else { Level::INFO };
    Targets::new()
        .with_target("mailaggregator_lib", level)
        .with_target("ma_engine", level)
        .with_target("ma_store", level)
}
