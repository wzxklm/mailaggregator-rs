use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use rusqlite::{Connection, OpenFlags};
use thiserror::Error;
use tokio::sync::{Semaphore, mpsc, oneshot};

use crate::vault::VaultError;

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/001_init.sql"),
    include_str!("../migrations/002_proxy_user.sql"),
];
const READERS: usize = 3;
const WRITE_QUEUE: usize = 64;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("数据库错误")]
    Sqlite(#[from] rusqlite::Error),
    #[error("数据库由更新的版本创建（{found}），当前版本只支持到 {supported}")]
    TooNew { found: usize, supported: usize },
    #[error("数据库已关闭")]
    Closed,
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error("无法保存该值")]
    InvalidValue,
    #[error("记录不存在")]
    NotFound,
    #[error("该邮箱已经添加过")]
    DuplicateAccount,
}

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

/// 单写者、多读者的 SQLite 封装。
///
/// 所有写操作由一个专用线程顺序执行，因此不会出现并发写冲突；
/// 读操作走只读连接，WAL 模式下不受写操作阻塞。
#[derive(Clone)]
pub struct Db {
    writer: mpsc::Sender<Job>,
    readers: Arc<Readers>,
}

struct Readers {
    path: PathBuf,
    permits: Arc<Semaphore>,
    idle: Mutex<Vec<Connection>>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // 凭据也存放在这里。刷新后的 token 必须真正落盘，
        // 否则断电会让一次性 refresh token 作废。
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&mut conn)?;

        let (writer, mut jobs) = mpsc::channel::<Job>(WRITE_QUEUE);
        thread::Builder::new()
            .name("db-writer".into())
            .spawn(move || {
                while let Some(job) = jobs.blocking_recv() {
                    job(&mut conn);
                }
            })
            .map_err(|_| StoreError::Closed)?;

        Ok(Self {
            writer,
            readers: Arc::new(Readers {
                path: path.to_owned(),
                permits: Arc::new(Semaphore::new(READERS)),
                idle: Mutex::new(Vec::new()),
            }),
        })
    }

    /// 在一个事务里执行写操作；闭包返回错误时整体回滚。
    pub async fn write<T, F>(&self, f: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&rusqlite::Transaction<'_>) -> Result<T, StoreError> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let job: Job = Box::new(move |conn| {
            let result = (|| {
                let txn =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let value = f(&txn)?;
                txn.commit()?;
                Ok(value)
            })();
            let _ = tx.send(result);
        });
        self.writer
            .send(job)
            .await
            .map_err(|_| StoreError::Closed)?;
        rx.await.map_err(|_| StoreError::Closed)?
    }

    pub async fn read<T, F>(&self, f: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let permit = self
            .readers
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| StoreError::Closed)?;
        let readers = self.readers.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let pooled = readers.idle.lock().ok().and_then(|mut idle| idle.pop());
            let conn = match pooled {
                Some(conn) => conn,
                None => open_reader(&readers.path)?,
            };
            let result = f(&conn);
            if let Ok(mut idle) = readers.idle.lock() {
                idle.push(conn);
            }
            result
        })
        .await
        .map_err(|_| StoreError::Closed)?
    }
}

fn open_reader(path: &Path) -> Result<Connection, StoreError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(conn)
}

fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let version = version as usize;
    if version > MIGRATIONS.len() {
        return Err(StoreError::TooNew {
            found: version,
            supported: MIGRATIONS.len(),
        });
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(version) {
        let txn = conn.transaction()?;
        txn.execute_batch(sql)?;
        txn.pragma_update(None, "user_version", (index + 1) as i64)?;
        txn.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert_account(txn: &rusqlite::Transaction<'_>, email: &str) -> rusqlite::Result<i64> {
        txn.execute(
            "INSERT INTO accounts (email, user, imap_host, imap_port, imap_security, smtp_host,
             smtp_port, smtp_security, auth_kind, created_at)
             VALUES (?1, 'u', 'h', 993, 'tls', 'h', 465, 'tls', 'password', 0)",
            [email],
        )?;
        Ok(txn.last_insert_rowid())
    }

    #[tokio::test]
    async fn failed_write_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).unwrap();
        let result: Result<(), StoreError> = db
            .write(|txn| {
                insert_account(txn, "a@example.com")?;
                insert_account(txn, "A@example.com")?;
                Ok(())
            })
            .await;
        assert!(result.is_err(), "邮箱地址不区分大小写，必须唯一");
        let count: i64 = db
            .read(|c| Ok(c.query_row("SELECT count(*) FROM accounts", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn concurrent_writes_are_serialised_and_visible() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).unwrap();
        let tasks: Vec<_> = (0..50)
            .map(|i| {
                let db = db.clone();
                tokio::spawn(async move {
                    db.write(move |txn| Ok(insert_account(txn, &format!("u{i}@example.com"))?))
                        .await
                })
            })
            .collect();
        for task in tasks {
            task.await.unwrap().unwrap();
        }
        let count: i64 = db
            .read(|c| Ok(c.query_row("SELECT count(*) FROM accounts", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(count, 50);
    }

    #[tokio::test]
    async fn deleting_account_cascades() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).unwrap();
        db.write(|txn| {
            let account = insert_account(txn, "a@example.com")?;
            txn.execute(
                "INSERT INTO folders (account_id, path, name) VALUES (?1, 'INBOX', 'INBOX')",
                [account],
            )?;
            let folder = txn.last_insert_rowid();
            txn.execute(
                "INSERT INTO messages (folder_id, uid, date) VALUES (?1, 1, 0)",
                [folder],
            )?;
            txn.execute("DELETE FROM accounts WHERE id = ?1", [account])?;
            Ok(())
        })
        .await
        .unwrap();
        let count: i64 = db
            .read(|c| Ok(c.query_row("SELECT count(*) FROM messages", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    /// 0.2.0 创建的数据库升级后，账号和代理设置保持不变。
    #[tokio::test]
    async fn upgrades_a_database_from_the_first_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let mut conn = Connection::open(&path).unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        let txn = conn.transaction().unwrap();
        let id = insert_account(&txn, "a@example.com").unwrap();
        txn.execute(
            "UPDATE accounts SET proxy_host = 'p.example', proxy_port = 1080",
            [],
        )
        .unwrap();
        txn.commit().unwrap();
        drop(conn);

        let db = Db::open(&path).unwrap();
        let account = db
            .read(move |conn| crate::accounts::get(conn, id))
            .await
            .unwrap();
        let proxy = account.settings.proxy.unwrap();
        assert_eq!((proxy.host.as_str(), proxy.port), ("p.example", 1080));
        assert_eq!(proxy.username, None);
    }

    #[test]
    fn reopening_is_idempotent_and_newer_schema_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        drop(Db::open(&path).unwrap());
        drop(Db::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", 999).unwrap();
        drop(conn);
        assert!(matches!(
            Db::open(&path),
            Err(StoreError::TooNew { found: 999, .. })
        ));
    }
}
