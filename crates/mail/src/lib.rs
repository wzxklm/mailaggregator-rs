//! 邮件协议：IMAP 会话、SMTP 发信、MIME 解析与构造、正文净化。

pub mod compose;
pub mod html;
pub mod imap;
pub mod mime;
pub mod quirks;
pub mod smtp;
pub mod structure;

pub use mime::{Contact, Headers};
pub use structure::{Part, Structure};
