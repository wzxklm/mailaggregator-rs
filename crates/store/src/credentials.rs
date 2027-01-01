use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

use crate::{SealContext, StoreError, Vault};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CredentialField {
    /// 密码、授权码或应用专用密码。
    Password,
    AccessToken,
    RefreshToken,
    /// 账号所用 SOCKS5 代理的密码。
    ProxyPassword,
}

impl CredentialField {
    fn name(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::AccessToken => "access_token",
            Self::RefreshToken => "refresh_token",
            Self::ProxyPassword => "proxy_password",
        }
    }

    fn context(self, account: i64) -> SealContext<'static> {
        SealContext {
            scope: "account",
            id: account,
            field: self.name(),
        }
    }
}

pub struct Credential {
    pub value: Zeroizing<String>,
    /// UTC 秒。
    pub expires_at: Option<i64>,
}

/// 加密保存凭据，覆盖同一字段的旧值。
pub fn put(
    conn: &Connection,
    vault: &Vault,
    account: i64,
    field: CredentialField,
    value: &str,
    expires_at: Option<i64>,
) -> Result<(), StoreError> {
    let sealed = vault.seal(field.context(account), value)?;
    conn.execute(
        "INSERT INTO credentials (account_id, field, sealed, expires_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (account_id, field)
         DO UPDATE SET sealed = excluded.sealed, expires_at = excluded.expires_at",
        params![account, field.name(), sealed, expires_at],
    )?;
    Ok(())
}

pub fn get(
    conn: &Connection,
    vault: &Vault,
    account: i64,
    field: CredentialField,
) -> Result<Option<Credential>, StoreError> {
    let row: Option<(Vec<u8>, Option<i64>)> = conn
        .query_row(
            "SELECT sealed, expires_at FROM credentials WHERE account_id = ?1 AND field = ?2",
            params![account, field.name()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(sealed, expires_at)| {
        Ok(Credential {
            value: vault.unseal(field.context(account), &sealed)?,
            expires_at,
        })
    })
    .transpose()
}

pub fn delete(conn: &Connection, account: i64, field: CredentialField) -> Result<(), StoreError> {
    conn.execute(
        "DELETE FROM credentials WHERE account_id = ?1 AND field = ?2",
        params![account, field.name()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Db, MemoryKeyStore, VaultError, accounts};

    #[tokio::test]
    async fn stored_encrypted_and_bound_to_account() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let db = Db::open(&path).unwrap();
        let (vault, _) = Vault::open(None, &MemoryKeyStore::default()).unwrap();
        let settings = accounts::tests::sample();
        db.write(move |txn| {
            use CredentialField::Password;
            let a = accounts::insert(txn, "a@example.com", &settings)?;
            let b = accounts::insert(txn, "b@example.com", &settings)?;
            put(txn, &vault, a, Password, "old", None)?;
            put(txn, &vault, a, Password, "plain-secret", Some(5))?;
            let stored = get(txn, &vault, a, Password)?.unwrap();
            assert_eq!(*stored.value, "plain-secret");
            assert_eq!(stored.expires_at, Some(5));
            assert!(get(txn, &vault, b, Password)?.is_none());

            // 把密文挪给另一个账号后不能解密。
            txn.execute("UPDATE credentials SET account_id = ?1", [b])?;
            assert!(matches!(
                get(txn, &vault, b, Password),
                Err(StoreError::Vault(VaultError::Decrypt))
            ));
            Ok(())
        })
        .await
        .unwrap();
        drop(db);
        // 数据库在写线程中关闭，日志合并完成后才会消失。
        let wal = dir.path().join("t.db-wal");
        for _ in 0..100 {
            if !wal.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!wal.exists());
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.windows(13).any(|w| w == b"b@example.com"));
        assert!(!bytes.windows(12).any(|w| w == b"plain-secret"));
    }
}
