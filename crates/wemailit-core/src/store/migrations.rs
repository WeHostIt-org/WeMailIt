//! Versioned schema migrations.
//!
//! `PRAGMA user_version` holds the number of applied migrations. Each entry of
//! [`MIGRATIONS`] runs once, in order, inside a transaction. Never edit an existing
//! entry; append a new one.

use rusqlite::Connection;

use crate::error::{Error, Result};

/// The migrations, oldest first.
pub(super) const MIGRATIONS: &[&str] = &[
    // 1: accounts, folders with sync state, messages, conversations, references,
    //    cached bodies.
    r"
CREATE TABLE accounts (
    id            INTEGER PRIMARY KEY,
    config_json   TEXT    NOT NULL,
    created_at    INTEGER NOT NULL
);

CREATE TABLE folders (
    id             INTEGER PRIMARY KEY,
    account_id     INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    path           TEXT    NOT NULL,
    name           TEXT    NOT NULL,
    delimiter      TEXT,
    role           TEXT,
    selectable     INTEGER NOT NULL,
    uidvalidity    INTEGER,
    uidnext        INTEGER,
    highestmodseq  INTEGER,
    last_synced_at INTEGER,
    UNIQUE (account_id, path)
);

CREATE TABLE conversations (
    id          INTEGER PRIMARY KEY,
    account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    subject_key TEXT    NOT NULL
);
CREATE INDEX conversations_subject ON conversations (account_id, subject_key);

CREATE TABLE messages (
    id                INTEGER PRIMARY KEY,
    account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    folder_id         INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    conversation_id   INTEGER NOT NULL REFERENCES conversations(id),
    uid               INTEGER NOT NULL,
    modseq            INTEGER,
    seen              INTEGER NOT NULL,
    answered          INTEGER NOT NULL,
    flagged           INTEGER NOT NULL,
    deleted           INTEGER NOT NULL,
    draft             INTEGER NOT NULL,
    keywords_json     TEXT    NOT NULL,
    date              INTEGER,
    internal_date     INTEGER,
    subject           TEXT,
    from_json         TEXT    NOT NULL,
    to_json           TEXT    NOT NULL,
    cc_json           TEXT    NOT NULL,
    message_id_header TEXT,
    in_reply_to_json  TEXT    NOT NULL,
    references_json   TEXT    NOT NULL,
    size              INTEGER NOT NULL,
    has_attachments   INTEGER NOT NULL,
    snippet           TEXT,
    UNIQUE (folder_id, uid)
);
CREATE INDEX messages_conversation ON messages (conversation_id);
CREATE INDEX messages_message_id ON messages (account_id, message_id_header);

CREATE TABLE message_refs (
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    account_id INTEGER NOT NULL,
    ref        TEXT    NOT NULL
);
CREATE INDEX message_refs_ref ON message_refs (account_id, ref);
CREATE INDEX message_refs_message ON message_refs (message_id);

CREATE TABLE message_bodies (
    message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    raw        BLOB    NOT NULL,
    fetched_at INTEGER NOT NULL
);
",
];

/// Brings the schema up to date.
pub(super) fn migrate(conn: &mut Connection) -> Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let current = usize::try_from(current)
        .map_err(|_| Error::Store(format!("invalid schema version {current}")))?;
    if current > MIGRATIONS.len() {
        return Err(Error::Store(format!(
            "database schema version {current} is newer than this engine supports ({})",
            MIGRATIONS.len()
        )));
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        let version =
            i64::try_from(index + 1).map_err(|_| Error::Store("too many migrations".into()))?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
        tracing::info!(version = index + 1, "applied store migration");
    }
    Ok(())
}
