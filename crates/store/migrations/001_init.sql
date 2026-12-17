-- 时间统一为 UTC 毫秒。

CREATE TABLE vault_meta (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    key_id      TEXT    NOT NULL,
    protection  TEXT    NOT NULL CHECK (protection IN ('os', 'passphrase')),
    check_value BLOB    NOT NULL,
    salt        BLOB,
    wrapped_key BLOB
) STRICT;

CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

CREATE TABLE accounts (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    email         TEXT    NOT NULL COLLATE NOCASE UNIQUE,
    display_name  TEXT,
    user          TEXT    NOT NULL,
    imap_host     TEXT    NOT NULL,
    imap_port     INTEGER NOT NULL,
    imap_security TEXT    NOT NULL,
    smtp_host     TEXT    NOT NULL,
    smtp_port     INTEGER NOT NULL,
    smtp_security TEXT    NOT NULL,
    auth_kind     TEXT    NOT NULL CHECK (auth_kind IN ('password', 'oauth')),
    oauth_provider TEXT,
    proxy_host    TEXT,
    proxy_port    INTEGER,
    enabled       INTEGER NOT NULL DEFAULT 1,
    use_idle      INTEGER NOT NULL DEFAULT 1,
    created_at    INTEGER NOT NULL
) STRICT;

-- 凭据与账号设置分表：刷新 token 时不会覆盖同时修改的设置。
CREATE TABLE credentials (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    field      TEXT    NOT NULL,
    sealed     BLOB    NOT NULL,
    expires_at INTEGER,
    PRIMARY KEY (account_id, field)
) STRICT;

CREATE TABLE folders (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id     INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    path           TEXT    NOT NULL,
    name           TEXT    NOT NULL,
    role           TEXT,
    uid_validity   INTEGER,
    uid_next       INTEGER,
    highest_modseq INTEGER,
    -- 上次同步时服务器上的邮件数。以上各项都没有变化时可以跳过同步。
    exists_count   INTEGER,
    -- 本地完整保存了编号不小于此值的全部邮件。为空表示尚未同步。
    window_start   INTEGER,
    selectable     INTEGER NOT NULL DEFAULT 1,
    UNIQUE (account_id, path)
) STRICT;

CREATE TABLE messages (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    folder_id       INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    uid             INTEGER NOT NULL,
    message_id      TEXT,
    in_reply_to     TEXT,
    refs            TEXT    NOT NULL DEFAULT '[]',
    from_name       TEXT,
    from_addr       TEXT    NOT NULL DEFAULT '',
    -- 以下三项是联系人的 JSON 数组。
    to_addrs        TEXT    NOT NULL DEFAULT '[]',
    cc_addrs        TEXT    NOT NULL DEFAULT '[]',
    reply_to        TEXT    NOT NULL DEFAULT '[]',
    subject         TEXT    NOT NULL DEFAULT '',
    date            INTEGER NOT NULL,
    preview         TEXT    NOT NULL DEFAULT '',
    is_read         INTEGER NOT NULL DEFAULT 0,
    is_flagged      INTEGER NOT NULL DEFAULT 0,
    -- 服务器上已标记删除但尚未清除。不显示，但仍保留以便比对编号。
    is_deleted      INTEGER NOT NULL DEFAULT 0,
    has_attachments INTEGER NOT NULL DEFAULT 0,
    -- 正文各部分的位置（JSON）。为空表示服务器给不出结构，需取整封原文。
    body_parts      TEXT,
    body_loaded     INTEGER NOT NULL DEFAULT 0,
    body_text       TEXT,
    body_html       TEXT,
    UNIQUE (folder_id, uid)
) STRICT;
CREATE INDEX messages_by_date ON messages (folder_id, date DESC);
CREATE INDEX messages_unread ON messages (folder_id) WHERE is_read = 0 AND is_deleted = 0;

CREATE TABLE attachments (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id   INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    -- IMAP 部分编号；服务器给不出结构时为 "raw:序号"，需从整封原文中取。
    part         TEXT    NOT NULL,
    file_name    TEXT    NOT NULL,
    content_type TEXT    NOT NULL,
    encoding     TEXT    NOT NULL,
    size         INTEGER NOT NULL,
    content_id   TEXT,
    inline       INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX attachments_by_message ON attachments (message_id);

CREATE TABLE totp_entries (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    issuer     TEXT    NOT NULL,
    label      TEXT    NOT NULL,
    sealed     BLOB    NOT NULL,
    algorithm  TEXT    NOT NULL,
    digits     INTEGER NOT NULL,
    period     INTEGER NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;
