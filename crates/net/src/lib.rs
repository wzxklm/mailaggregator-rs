//! 网络层：IMAP、SMTP 共用的拨号器（TCP 或 SOCKS5，再加 TLS）。

mod dial;
mod stream;
mod tls;

pub use dial::{DialError, Dialer, Endpoint, Security, Socks5Proxy};
pub use stream::MailStream;
pub use tls::{client_config, client_config_with_roots};
