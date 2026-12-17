//! IMAP 客户端。上层只接触这里的类型，底层协议库可以替换。

mod driver;
mod error;
mod fetch;
mod folder;
mod idle;
mod operate;
mod session;

pub use error::ImapError;
pub use fetch::{Flags, Summary};
pub use folder::{Folder, FolderList, FolderRole};
pub use idle::{IdleOutcome, IdleStop};
pub use operate::{Flag, Removal};
pub use session::{Credentials, ImapConfig, ImapSession, Selected};
