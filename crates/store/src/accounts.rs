use std::time::{SystemTime, UNIX_EPOCH};

use ma_net::{Endpoint, Security, Socks5Proxy};
use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::StoreError;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AuthKind {
    Password,
    Oauth { provider: String },
}

/// 用户可以修改的设置。凭据单独存放，修改设置不会触及令牌。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSettings {
    pub display_name: Option<String>,
    /// 登录名，多数服务商与邮箱地址相同。
    pub user: String,
    pub imap: Endpoint,
    pub smtp: Endpoint,
    pub auth: AuthKind,
    pub proxy: Option<Socks5Proxy>,
    pub enabled: bool,
    pub use_idle: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: i64,
    pub email: String,
    #[serde(flatten)]
    pub settings: AccountSettings,
}

const COLUMNS: &str = "id, email, display_name, user, imap_host, imap_port, imap_security, \
     smtp_host, smtp_port, smtp_security, auth_kind, oauth_provider, proxy_host, proxy_port, \
     proxy_user, enabled, use_idle";

pub fn insert(
    conn: &Connection,
    email: &str,
    settings: &AccountSettings,
) -> Result<i64, StoreError> {
    let created_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    conn.execute(
        "INSERT INTO accounts (email, created_at, user, imap_host, imap_port, imap_security,
         smtp_host, smtp_port, smtp_security, auth_kind)
         VALUES (?1, ?2, '', '', 0, '', '', 0, '', 'password')",
        params![email, created_at],
    )
    .map_err(|err| match err.sqlite_error_code() {
        Some(ErrorCode::ConstraintViolation) => StoreError::DuplicateAccount,
        _ => err.into(),
    })?;
    let id = conn.last_insert_rowid();
    update(conn, id, settings)?;
    Ok(id)
}

pub fn update(conn: &Connection, id: i64, s: &AccountSettings) -> Result<(), StoreError> {
    let (auth_kind, provider) = match &s.auth {
        AuthKind::Password => ("password", None),
        AuthKind::Oauth { provider } => ("oauth", Some(provider)),
    };
    let changed = conn.execute(
        "UPDATE accounts SET display_name = ?2, user = ?3,
         imap_host = ?4, imap_port = ?5, imap_security = ?6,
         smtp_host = ?7, smtp_port = ?8, smtp_security = ?9,
         auth_kind = ?10, oauth_provider = ?11, proxy_host = ?12, proxy_port = ?13,
         enabled = ?14, use_idle = ?15, proxy_user = ?16 WHERE id = ?1",
        params![
            id,
            s.display_name,
            s.user,
            s.imap.host,
            s.imap.port,
            security_name(s.imap.security),
            s.smtp.host,
            s.smtp.port,
            security_name(s.smtp.security),
            auth_kind,
            provider,
            s.proxy.as_ref().map(|p| &p.host),
            s.proxy.as_ref().map(|p| p.port),
            s.enabled,
            s.use_idle,
            s.proxy.as_ref().and_then(|p| p.username.as_ref()),
        ],
    )?;
    found(changed)
}

pub fn set_enabled(conn: &Connection, id: i64, enabled: bool) -> Result<(), StoreError> {
    found(conn.execute(
        "UPDATE accounts SET enabled = ?2 WHERE id = ?1",
        params![id, enabled],
    )?)
}

/// 删除账号及其凭据、文件夹和邮件。
pub fn delete(conn: &Connection, id: i64) -> Result<(), StoreError> {
    found(conn.execute("DELETE FROM accounts WHERE id = ?1", [id])?)
}

pub fn get(conn: &Connection, id: i64) -> Result<Account, StoreError> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM accounts WHERE id = ?1"),
        [id],
        from_row,
    )
    .optional()?
    .ok_or(StoreError::NotFound)
}

pub fn list(conn: &Connection) -> Result<Vec<Account>, StoreError> {
    let mut statement = conn.prepare(&format!("SELECT {COLUMNS} FROM accounts ORDER BY id"))?;
    let accounts = statement
        .query_map([], from_row)?
        .collect::<Result<_, _>>()?;
    Ok(accounts)
}

fn found(changed: usize) -> Result<(), StoreError> {
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<Account> {
    let endpoint = |host: &str, port: &str, security: &str| {
        Ok::<_, rusqlite::Error>(Endpoint {
            host: row.get(host)?,
            port: row.get(port)?,
            security: parse_security(&row.get::<_, String>(security)?),
        })
    };
    let provider: Option<String> = row.get("oauth_provider")?;
    let auth = match (row.get::<_, String>("auth_kind")?.as_str(), provider) {
        ("oauth", Some(provider)) => AuthKind::Oauth { provider },
        _ => AuthKind::Password,
    };
    let host: Option<String> = row.get("proxy_host")?;
    let port: Option<u16> = row.get("proxy_port")?;
    let username: Option<String> = row.get("proxy_user")?;
    Ok(Account {
        id: row.get("id")?,
        email: row.get("email")?,
        settings: AccountSettings {
            display_name: row.get("display_name")?,
            user: row.get("user")?,
            imap: endpoint("imap_host", "imap_port", "imap_security")?,
            smtp: endpoint("smtp_host", "smtp_port", "smtp_security")?,
            auth,
            // 密码不在这张表中，连接时再从凭据中取。
            proxy: host.zip(port).map(|(host, port)| Socks5Proxy {
                host,
                port,
                username,
                password: None,
            }),
            enabled: row.get("enabled")?,
            use_idle: row.get("use_idle")?,
        },
    })
}

fn security_name(security: Security) -> &'static str {
    match security {
        Security::Tls => "tls",
        Security::StartTls => "starttls",
        Security::Plain => "plain",
    }
}

/// 无法识别的值按最严格的方式处理，绝不能变成明文。
fn parse_security(name: &str) -> Security {
    match name {
        "starttls" => Security::StartTls,
        "plain" => Security::Plain,
        _ => Security::Tls,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::Db;

    pub(crate) fn sample() -> AccountSettings {
        AccountSettings {
            display_name: Some("名字".into()),
            user: "me@example.com".into(),
            imap: Endpoint {
                host: "imap.example.com".into(),
                port: 993,
                security: Security::Tls,
            },
            smtp: Endpoint {
                host: "smtp.example.com".into(),
                port: 587,
                security: Security::StartTls,
            },
            auth: AuthKind::Oauth {
                provider: "google".into(),
            },
            proxy: Some(Socks5Proxy {
                host: "127.0.0.1".into(),
                port: 1080,
                username: Some("proxy-user".into()),
                password: None,
            }),
            enabled: true,
            use_idle: false,
        }
    }

    #[tokio::test]
    async fn round_trip_update_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).unwrap();
        let id = db
            .write(|txn| insert(txn, "me@example.com", &sample()))
            .await
            .unwrap();
        let account = db.read(move |c| get(c, id)).await.unwrap();
        assert_eq!(account.settings, sample());

        let duplicate = db
            .write(|txn| insert(txn, "ME@example.com", &sample()))
            .await;
        assert!(matches!(duplicate, Err(StoreError::DuplicateAccount)));

        let changed = AccountSettings {
            proxy: None,
            auth: AuthKind::Password,
            ..sample()
        };
        let expected = changed.clone();
        db.write(move |txn| update(txn, id, &changed))
            .await
            .unwrap();
        db.write(move |txn| set_enabled(txn, id, false))
            .await
            .unwrap();
        let listed = db.read(list).await.unwrap();
        assert_eq!(
            listed[0].settings,
            AccountSettings {
                enabled: false,
                ..expected
            }
        );

        db.write(move |txn| delete(txn, id)).await.unwrap();
        let missing = db.write(move |txn| delete(txn, id)).await;
        assert!(matches!(missing, Err(StoreError::NotFound)));
    }

    #[test]
    fn unknown_security_is_never_plaintext() {
        assert_eq!(parse_security("???"), Security::Tls);
    }
}
