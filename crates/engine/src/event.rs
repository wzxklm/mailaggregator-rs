use ma_store::MessageInfo;
use serde::Serialize;

/// 账号当前的状态，始终显示在界面上，避免同步悄悄停止。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AccountState {
    /// 用户停用了该账号。
    Disabled,
    /// 尚未开始同步。
    #[default]
    Idle,
    Connecting,
    Syncing,
    /// 服务器会立即推送新邮件。
    Watching,
    /// 定时检查新邮件。
    Polling,
    /// 出错后等待重试。
    Waiting(Problem),
    NeedsLogin(Problem),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    pub code: &'static str,
    pub message: String,
    /// 下次自动重试的时间，UTC 毫秒。
    pub retry_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Event {
    AccountsChanged,
    AccountState {
        account_id: i64,
        state: AccountState,
    },
    FoldersChanged {
        account_id: i64,
    },
    MessagesChanged {
        account_id: i64,
        folder_id: i64,
    },
    NewMail {
        account_id: i64,
        messages: Vec<MessageInfo>,
    },
}
