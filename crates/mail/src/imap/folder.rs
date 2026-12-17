use serde::{Deserialize, Serialize};

use io_imap::{rfc3501::list::ImapMailboxListing, types::mailbox::Mailbox};

/// 文件夹用途。来自服务器的 SPECIAL-USE 标记，没有标记时按名称推断。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderRole {
    Inbox,
    Sent,
    Drafts,
    Trash,
    Junk,
    Archive,
    All,
    Flagged,
}

impl FolderRole {
    const NAMES: [(Self, &str); 8] = [
        (Self::Inbox, "inbox"),
        (Self::Sent, "sent"),
        (Self::Drafts, "drafts"),
        (Self::Trash, "trash"),
        (Self::Junk, "junk"),
        (Self::Archive, "archive"),
        (Self::All, "all"),
        (Self::Flagged, "flagged"),
    ];

    /// 存入数据库的名称。
    pub fn as_str(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|(role, _)| *role == self)
            .map_or("", |(_, name)| name)
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .find(|(_, known)| *known == name)
            .map(|(role, _)| *role)
    }
}

/// 一次查询得到的全部文件夹。
#[derive(Clone, Debug, Default)]
pub struct FolderList {
    pub folders: Vec<Folder>,
    /// 为 `false` 时有文件夹没能解析，不能据此删除本地文件夹。
    pub complete: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Folder {
    /// 完整路径（UTF-8），用于后续命令。
    pub path: String,
    /// 最后一级名称，用于显示。
    pub name: String,
    pub delimiter: Option<char>,
    pub role: Option<FolderRole>,
    /// 只是层级节点，不能打开。
    pub selectable: bool,
}

const NAMES: &[(FolderRole, &[&str])] = &[
    (
        FolderRole::Sent,
        &[
            "sent",
            "sent items",
            "sent messages",
            "sent mail",
            "已发送",
            "已发送邮件",
            "已发邮件",
            "寄件備份",
        ],
    ),
    (FolderRole::Drafts, &["drafts", "draft", "草稿", "草稿箱"]),
    (
        FolderRole::Trash,
        &[
            "trash",
            "deleted items",
            "deleted messages",
            "bin",
            "已删除",
            "已删除邮件",
            "垃圾桶",
            "回收站",
        ],
    ),
    (
        FolderRole::Junk,
        &[
            "junk",
            "spam",
            "junk email",
            "junk e-mail",
            "bulk mail",
            "垃圾邮件",
            "垃圾箱",
        ],
    ),
    (FolderRole::Archive, &["archive", "archives", "归档"]),
];

pub(super) fn parse_listing(listing: ImapMailboxListing) -> Vec<Folder> {
    let mut folders: Vec<Folder> = listing
        .into_iter()
        .map(|(mailbox, delimiter, attributes)| {
            let path = mailbox_path(&mailbox);
            let delimiter = delimiter.map(|c| c.inner());
            let attributes: Vec<String> = attributes
                .iter()
                .map(|a| a.to_string().to_ascii_lowercase())
                .collect();
            let has = |name: &str| attributes.iter().any(|a| a == name);
            let name = delimiter
                .and_then(|d| path.rsplit(d).next())
                .unwrap_or(&path)
                .to_owned();
            let role = if path.eq_ignore_ascii_case("inbox") {
                Some(FolderRole::Inbox)
            } else {
                attributes.iter().find_map(|a| role_from_attribute(a))
            };
            Folder {
                selectable: !has("\\noselect") && !has("\\nonexistent"),
                path,
                name,
                delimiter,
                role,
            }
        })
        .collect();

    // 名称推断只补足服务器没有标记的用途，且每种用途只取第一个。
    for (role, names) in NAMES {
        if folders.iter().any(|f| f.role == Some(*role)) {
            continue;
        }
        if let Some(folder) = folders.iter_mut().find(|f| {
            f.selectable && f.role.is_none() && names.contains(&f.name.to_lowercase().as_str())
        }) {
            folder.role = Some(*role);
        }
    }
    folders
}

fn mailbox_path(mailbox: &Mailbox<'_>) -> String {
    match mailbox {
        Mailbox::Inbox => "INBOX".into(),
        Mailbox::Other(other) => String::from_utf8_lossy(other.as_ref()).into_owned(),
    }
}

fn role_from_attribute(attribute: &str) -> Option<FolderRole> {
    Some(match attribute {
        "\\sent" => FolderRole::Sent,
        "\\drafts" => FolderRole::Drafts,
        "\\trash" => FolderRole::Trash,
        "\\junk" | "\\spam" => FolderRole::Junk,
        "\\archive" => FolderRole::Archive,
        "\\all" | "\\allmail" => FolderRole::All,
        "\\flagged" | "\\starred" => FolderRole::Flagged,
        _ => return None,
    })
}
