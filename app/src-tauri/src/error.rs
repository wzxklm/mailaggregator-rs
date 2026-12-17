use ma_engine::EngineError;
use serde::Serialize;

/// 返回给界面的错误。`code` 用于显示对应语言的说明，`message` 是详细信息。
#[derive(Debug, Serialize)]
pub struct CommandError {
    pub code: &'static str,
    pub message: String,
}

pub type Result<T> = std::result::Result<T, CommandError>;

impl CommandError {
    pub fn new(code: &'static str, message: impl ToString) -> Self {
        Self {
            code,
            message: message.to_string(),
        }
    }
}

impl From<EngineError> for CommandError {
    fn from(err: EngineError) -> Self {
        Self::new(err.code(), err.describe())
    }
}
