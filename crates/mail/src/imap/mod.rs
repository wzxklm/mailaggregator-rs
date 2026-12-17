//! IMAP 客户端。上层只接触这里的类型，底层协议库可以替换。

mod driver;
mod error;
mod folder;
mod idle;
mod session;

pub use error::ImapError;
pub use folder::{Folder, FolderRole};
pub use idle::{IdleOutcome, IdleStop};
pub use session::{Credentials, ImapConfig, ImapSession, Selected};
