use ma_mail::imap::{Folder, FolderRole, Selected};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use crate::StoreError;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderInfo {
    pub id: i64,
    pub account_id: i64,
    pub path: String,
    pub name: String,
    pub role: Option<FolderRole>,
    pub selectable: bool,
    pub unread: i64,
    /// 服务器上可能还有更早的邮件没有加载。
    pub has_more: bool,
}

/// 文件夹的同步位置。只有在一次同步完整成功后才会推进。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Cursor {
    pub uid_validity: Option<u32>,
    pub uid_next: Option<u32>,
    pub highest_modseq: Option<u64>,
    pub exists: Option<u32>,
    pub window_start: Option<u32>,
}

impl Cursor {
    /// 服务器状态与上次同步完全相同。没有 HIGHESTMODSEQ 时无法得知标志变化，不能跳过。
    pub fn is_current(&self, selected: &Selected) -> bool {
        self.window_start.is_some()
            && self.highest_modseq.is_some()
            && self.uid_next.is_some()
            && self.uid_validity == selected.uid_validity
            && self.uid_next == selected.uid_next
            && self.highest_modseq == selected.highest_modseq
            && self.exists == Some(selected.exists)
    }
}

const SELECT: &str = "SELECT f.id, f.account_id, f.path, f.name, f.role, f.selectable, \
     (SELECT count(*) FROM messages m \
      WHERE m.folder_id = f.id AND m.is_read = 0 AND m.is_deleted = 0) AS unread, \
     f.window_start FROM folders f";

/// 用服务器的文件夹列表更新本地。列表不完整时只增改，不删除。
/// 返回是否有变化。
pub fn replace(
    conn: &Connection,
    account: i64,
    folders: &[Folder],
    complete: bool,
) -> Result<bool, StoreError> {
    let mut changed = 0;
    for folder in folders {
        changed += conn.execute(
            "INSERT INTO folders (account_id, path, name, role, selectable)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (account_id, path) DO UPDATE
             SET name = excluded.name, role = excluded.role, selectable = excluded.selectable
             WHERE name IS NOT excluded.name OR role IS NOT excluded.role
                OR selectable IS NOT excluded.selectable",
            params![
                account,
                folder.path,
                folder.name,
                folder.role.map(FolderRole::as_str),
                folder.selectable
            ],
        )?;
    }
    if complete {
        let paths: Vec<&str> = folders.iter().map(|f| f.path.as_str()).collect();
        let stored: Vec<(i64, String)> = conn
            .prepare("SELECT id, path FROM folders WHERE account_id = ?1")?
            .query_map([account], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (id, path) in stored {
            if !paths.contains(&path.as_str()) {
                changed += conn.execute("DELETE FROM folders WHERE id = ?1", [id])?;
            }
        }
    }
    Ok(changed > 0)
}

pub fn list(conn: &Connection, account: i64) -> Result<Vec<FolderInfo>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "{SELECT} WHERE f.account_id = ?1
         ORDER BY CASE f.role WHEN 'inbox' THEN 0 WHEN 'flagged' THEN 1 WHEN 'drafts' THEN 2
             WHEN 'sent' THEN 3 WHEN 'archive' THEN 4 WHEN 'all' THEN 5 WHEN 'junk' THEN 6
             WHEN 'trash' THEN 7 ELSE 8 END, f.path COLLATE NOCASE"
    ))?;
    let folders = statement
        .query_map([account], from_row)?
        .collect::<Result<_, _>>()?;
    Ok(folders)
}

pub fn get(conn: &Connection, id: i64) -> Result<FolderInfo, StoreError> {
    conn.query_row(&format!("{SELECT} WHERE f.id = ?1"), [id], from_row)
        .optional()?
        .ok_or(StoreError::NotFound)
}

pub fn by_role(
    conn: &Connection,
    account: i64,
    role: FolderRole,
) -> Result<Option<FolderInfo>, StoreError> {
    Ok(conn
        .query_row(
            &format!(
                "{SELECT} WHERE f.account_id = ?1 AND f.role = ?2 AND f.selectable = 1
                 ORDER BY f.id LIMIT 1"
            ),
            params![account, role.as_str()],
            from_row,
        )
        .optional()?)
}

/// 删除账号的全部本地文件夹和邮件，用于账号改为连接另一个邮箱时。
pub fn clear(conn: &Connection, account: i64) -> Result<(), StoreError> {
    conn.execute("DELETE FROM folders WHERE account_id = ?1", [account])?;
    Ok(())
}

pub fn cursor(conn: &Connection, folder: i64) -> Result<Cursor, StoreError> {
    conn.query_row(
        "SELECT uid_validity, uid_next, highest_modseq, exists_count, window_start
         FROM folders WHERE id = ?1",
        [folder],
        |row| {
            Ok(Cursor {
                uid_validity: row.get(0)?,
                uid_next: row.get(1)?,
                highest_modseq: row.get::<_, Option<i64>>(2)?.map(|v| v as u64),
                exists: row.get(3)?,
                window_start: row.get(4)?,
            })
        },
    )
    .optional()?
    .ok_or(StoreError::NotFound)
}

pub fn set_cursor(conn: &Connection, folder: i64, cursor: &Cursor) -> Result<(), StoreError> {
    let changed = conn.execute(
        "UPDATE folders SET uid_validity = ?2, uid_next = ?3, highest_modseq = ?4,
         exists_count = ?5, window_start = ?6 WHERE id = ?1",
        params![
            folder,
            cursor.uid_validity,
            cursor.uid_next,
            cursor.highest_modseq.map(|v| v as i64),
            cursor.exists,
            cursor.window_start
        ],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<FolderInfo> {
    let role: Option<String> = row.get("role")?;
    let window_start: Option<u32> = row.get("window_start")?;
    Ok(FolderInfo {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        path: row.get("path")?,
        name: row.get("name")?,
        role: role.as_deref().and_then(FolderRole::parse),
        selectable: row.get("selectable")?,
        unread: row.get("unread")?,
        has_more: window_start.is_some_and(|start| start > 1),
    })
}
