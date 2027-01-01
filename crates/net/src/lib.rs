//! 网络层：IMAP、SMTP 共用的拨号器，HTTP 客户端，以及服务器自动发现。

mod dial;
pub mod discover;
mod http;
mod stream;
mod tls;

pub use dial::{DialError, Dialer, Endpoint, Security, Socks5Proxy};
pub use http::{download_client, http_client};
pub use stream::MailStream;
pub use tls::{client_config, client_config_with_roots};
