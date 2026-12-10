//! Versioned schema migrations.
//!
//! `PRAGMA user_version` holds the number of applied migrations. Each entry of
//! [`MIGRATIONS`] runs once, in order, inside a transaction. Never edit an existing
//! entry; append a new one.

use wemailit_sql::{params, Conn};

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
    // 2: ids are never reused. `INTEGER PRIMARY KEY` hands out max(id) + 1, so
    //    after a delete the next account (folder, message, conversation) got the id
    //    of the deleted one, and anything still holding the old id (a queued sync,
    //    secrets keyed by id) acted on the new one. `AUTOINCREMENT` keeps a
    //    high-water mark in `sqlite_sequence` instead. SQLite cannot add it to an
    //    existing table, so every table is rebuilt (the documented 12-step
    //    procedure; foreign keys are off while migrations run and checked before
    //    commit). The body cache gains its account, size and last use, for the
    //    per-account quota.
    r"
CREATE TABLE accounts_new (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    config_json   TEXT    NOT NULL,
    created_at    INTEGER NOT NULL
);
INSERT INTO accounts_new (id, config_json, created_at)
    SELECT id, config_json, created_at FROM accounts;

CREATE TABLE folders_new (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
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
INSERT INTO folders_new (id, account_id, path, name, delimiter, role, selectable,
                         uidvalidity, uidnext, highestmodseq, last_synced_at)
    SELECT id, account_id, path, name, delimiter, role, selectable,
           uidvalidity, uidnext, highestmodseq, last_synced_at FROM folders;

CREATE TABLE conversations_new (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    subject_key TEXT    NOT NULL
);
INSERT INTO conversations_new (id, account_id, subject_key)
    SELECT id, account_id, subject_key FROM conversations;

CREATE TABLE messages_new (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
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
INSERT INTO messages_new (id, account_id, folder_id, conversation_id, uid, modseq, seen,
                          answered, flagged, deleted, draft, keywords_json, date,
                          internal_date, subject, from_json, to_json, cc_json,
                          message_id_header, in_reply_to_json, references_json, size,
                          has_attachments, snippet)
    SELECT id, account_id, folder_id, conversation_id, uid, modseq, seen,
           answered, flagged, deleted, draft, keywords_json, date,
           internal_date, subject, from_json, to_json, cc_json,
           message_id_header, in_reply_to_json, references_json, size,
           has_attachments, snippet FROM messages;

CREATE TABLE message_refs_new (
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    account_id INTEGER NOT NULL,
    ref        TEXT    NOT NULL
);
INSERT INTO message_refs_new (message_id, account_id, ref)
    SELECT message_id, account_id, ref FROM message_refs;

CREATE TABLE message_bodies_new (
    message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    raw        BLOB    NOT NULL,
    size       INTEGER NOT NULL,
    fetched_at INTEGER NOT NULL,
    used_at    INTEGER NOT NULL
);
INSERT INTO message_bodies_new (message_id, account_id, raw, size, fetched_at, used_at)
    SELECT b.message_id, m.account_id, b.raw, length(b.raw), b.fetched_at, b.fetched_at
    FROM message_bodies b JOIN messages m ON m.id = b.message_id;

DROP TABLE message_bodies;
DROP TABLE message_refs;
DROP TABLE messages;
DROP TABLE conversations;
DROP TABLE folders;
DROP TABLE accounts;

ALTER TABLE accounts_new RENAME TO accounts;
ALTER TABLE folders_new RENAME TO folders;
ALTER TABLE conversations_new RENAME TO conversations;
ALTER TABLE messages_new RENAME TO messages;
ALTER TABLE message_refs_new RENAME TO message_refs;
ALTER TABLE message_bodies_new RENAME TO message_bodies;

CREATE INDEX conversations_subject ON conversations (account_id, subject_key);
CREATE INDEX messages_conversation ON messages (conversation_id);
CREATE INDEX messages_message_id ON messages (account_id, message_id_header);
CREATE INDEX message_refs_ref ON message_refs (account_id, ref);
CREATE INDEX message_refs_message ON message_refs (message_id);
CREATE INDEX message_bodies_lru ON message_bodies (account_id, used_at);
",
    // 3: owners. Every account belongs to exactly one owner (tenant); accounts from
    //    before owners existed belong to the desktop app's local owner. Lookups by
    //    owner use `accounts_owner`. `send_keys` remembers idempotency keys of
    //    `send_message` per account for a bounded time.
    r"
ALTER TABLE accounts ADD COLUMN owner TEXT NOT NULL DEFAULT 'local';
CREATE INDEX accounts_owner ON accounts (owner, id);

CREATE TABLE send_keys (
    account_id     INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    key            TEXT    NOT NULL,
    state          TEXT    NOT NULL CHECK (state IN ('pending', 'sent', 'unknown')),
    report_json    TEXT,
    sent_copy_json TEXT,
    created_at     INTEGER NOT NULL,
    PRIMARY KEY (account_id, key)
);
CREATE INDEX send_keys_created ON send_keys (created_at);
",
    // 4: local search. `message_search` is an FTS5 index over every stored
    //    message: subject, people (names and addresses of sender and recipients)
    //    and body (the preview text, plus the text of the cached body when there
    //    is one). It is contentless (`content = ''`): it keeps only the index, no
    //    copy of the text; `contentless_delete` lets a row be replaced or deleted.
    //    Its rowid is `messages.id`. `message_search_source` computes a row from
    //    the stored message, and the triggers keep the index in step with every
    //    write: new mail, changed metadata or preview, body cached or evicted,
    //    deleted messages, folders and accounts. `message_bodies.search_text` is
    //    the plain text of a cached body (bounded; NULL until it was extracted).
    //    Existing messages are indexed here; bodies cached before this version
    //    become searchable once they are opened again.
    r"
ALTER TABLE message_bodies ADD COLUMN search_text TEXT;

CREATE VIEW message_search_source AS
SELECT m.id AS id,
       COALESCE(m.subject, '') AS subject,
       (SELECT COALESCE(group_concat(
                  COALESCE(json_extract(p.value, '$.name'), '') || ' ' ||
                  COALESCE(json_extract(p.value, '$.address'), ''), ' '), '')
          FROM (SELECT value FROM json_each(m.from_json)
                UNION ALL SELECT value FROM json_each(m.to_json)
                UNION ALL SELECT value FROM json_each(m.cc_json)) p) AS people,
       COALESCE(m.snippet, '') ||
         COALESCE(' ' || (SELECT b.search_text FROM message_bodies b
                          WHERE b.message_id = m.id), '') AS body
FROM messages m;

CREATE VIRTUAL TABLE message_search USING fts5(
    subject, people, body,
    content = '',
    contentless_delete = 1,
    tokenize = 'unicode61 remove_diacritics 2',
    prefix = '2 3'
);

INSERT INTO message_search (rowid, subject, people, body)
    SELECT id, subject, people, body FROM message_search_source;

CREATE TRIGGER message_search_insert AFTER INSERT ON messages BEGIN
    INSERT OR REPLACE INTO message_search (rowid, subject, people, body)
        SELECT id, subject, people, body FROM message_search_source WHERE id = new.id;
END;

CREATE TRIGGER message_search_update
AFTER UPDATE OF subject, from_json, to_json, cc_json, snippet ON messages BEGIN
    INSERT OR REPLACE INTO message_search (rowid, subject, people, body)
        SELECT id, subject, people, body FROM message_search_source WHERE id = new.id;
END;

CREATE TRIGGER message_search_delete AFTER DELETE ON messages BEGIN
    DELETE FROM message_search WHERE rowid = old.id;
END;

CREATE TRIGGER message_search_body_insert AFTER INSERT ON message_bodies BEGIN
    INSERT OR REPLACE INTO message_search (rowid, subject, people, body)
        SELECT id, subject, people, body FROM message_search_source
        WHERE id = new.message_id;
END;

CREATE TRIGGER message_search_body_update
AFTER UPDATE OF search_text ON message_bodies BEGIN
    INSERT OR REPLACE INTO message_search (rowid, subject, people, body)
        SELECT id, subject, people, body FROM message_search_source
        WHERE id = new.message_id;
END;

CREATE TRIGGER message_search_body_delete AFTER DELETE ON message_bodies BEGIN
    INSERT OR REPLACE INTO message_search (rowid, subject, people, body)
        SELECT id, subject, people, body FROM message_search_source
        WHERE id = old.message_id;
END;
",
    // 5: the search index gets an `account` column holding one token per row,
    //    `a<account id>`, so a search narrows to the searcher's accounts inside
    //    the FTS query itself (`account : ("a1" OR "a2") AND {subject people
    //    body} : (...)`): rows of other accounts are never joined, counted or
    //    sorted. The table, its source view and its triggers are rebuilt and
    //    every stored message is indexed again (the index is contentless, so it
    //    cannot be altered in place). A message never changes account.
    r"
DROP TRIGGER message_search_insert;
DROP TRIGGER message_search_update;
DROP TRIGGER message_search_delete;
DROP TRIGGER message_search_body_insert;
DROP TRIGGER message_search_body_update;
DROP TRIGGER message_search_body_delete;
DROP TABLE message_search;
DROP VIEW message_search_source;

CREATE VIEW message_search_source AS
SELECT m.id AS id,
       COALESCE(m.subject, '') AS subject,
       (SELECT COALESCE(group_concat(
                  COALESCE(json_extract(p.value, '$.name'), '') || ' ' ||
                  COALESCE(json_extract(p.value, '$.address'), ''), ' '), '')
          FROM (SELECT value FROM json_each(m.from_json)
                UNION ALL SELECT value FROM json_each(m.to_json)
                UNION ALL SELECT value FROM json_each(m.cc_json)) p) AS people,
       COALESCE(m.snippet, '') ||
         COALESCE(' ' || (SELECT b.search_text FROM message_bodies b
                          WHERE b.message_id = m.id), '') AS body,
       'a' || m.account_id AS account
FROM messages m;

CREATE VIRTUAL TABLE message_search USING fts5(
    subject, people, body, account,
    content = '',
    contentless_delete = 1,
    tokenize = 'unicode61 remove_diacritics 2',
    prefix = '2 3'
);

INSERT INTO message_search (rowid, subject, people, body, account)
    SELECT id, subject, people, body, account FROM message_search_source;

CREATE TRIGGER message_search_insert AFTER INSERT ON messages BEGIN
    INSERT OR REPLACE INTO message_search (rowid, subject, people, body, account)
        SELECT id, subject, people, body, account FROM message_search_source
        WHERE id = new.id;
END;

CREATE TRIGGER message_search_update
AFTER UPDATE OF subject, from_json, to_json, cc_json, snippet, account_id ON messages BEGIN
    INSERT OR REPLACE INTO message_search (rowid, subject, people, body, account)
        SELECT id, subject, people, body, account FROM message_search_source
        WHERE id = new.id;
END;

CREATE TRIGGER message_search_delete AFTER DELETE ON messages BEGIN
    DELETE FROM message_search WHERE rowid = old.id;
END;

CREATE TRIGGER message_search_body_insert AFTER INSERT ON message_bodies BEGIN
    INSERT OR REPLACE INTO message_search (rowid, subject, people, body, account)
        SELECT id, subject, people, body, account FROM message_search_source
        WHERE id = new.message_id;
END;

CREATE TRIGGER message_search_body_update
AFTER UPDATE OF search_text ON message_bodies BEGIN
    INSERT OR REPLACE INTO message_search (rowid, subject, people, body, account)
        SELECT id, subject, people, body, account FROM message_search_source
        WHERE id = new.message_id;
END;

CREATE TRIGGER message_search_body_delete AFTER DELETE ON message_bodies BEGIN
    INSERT OR REPLACE INTO message_search (rowid, subject, people, body, account)
        SELECT id, subject, people, body, account FROM message_search_source
        WHERE id = old.message_id;
END;
",
    // 6: `meta`, a small key/value table for facts about the database itself.
    //    Its first key is `store_id` (see `ensure_store_id`), a random identifier
    //    of this database that never changes, so a host can tell two databases
    //    apart (the desktop app binds its saved passwords to it: account ids
    //    restart at 1 in every database). The value is written by `migrate`
    //    right after the migrations, from the OS random source.
    r"
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
",
    // 7: the last sync outcome of each account, as the host recorded it
    //    (`connected`, `password_needed`, `cannot_connect`), with when (Unix
    //    seconds), so "Password Needed" survives a restart. NULL until recorded;
    //    removed with the account.
    r"
ALTER TABLE accounts ADD COLUMN sync_outcome TEXT;
ALTER TABLE accounts ADD COLUMN sync_outcome_at INTEGER;
",
    // 8: calendars and address books (DAV, `crate::dav`). `dav_collections`
    //    holds what discovery found per account and kind, with the mail host
    //    it was found on (`host`, compared with the account's IMAP host on
    //    every use; the collection's data is dropped when the account is
    //    pointed at another host), its path (`href`, as the server wrote it,
    //    and `href_key`, the form that compares equal for equivalent
    //    spellings), the person's shown/hidden choice and the sync state.
    //    `dav_items` holds each item's raw bytes exactly as received, with
    //    its ETag; `raw` is the last column, so reading the other columns
    //    never reads past it. Each collection keeps running totals of its
    //    items (`item_count`, `item_bytes`), kept by the triggers below in
    //    the same transaction as every insert, change and delete, so the
    //    storage caps (per collection, and per account and owner as sums
    //    over their few collections) never count the items themselves.
    //    `sync_gen` and `full_pending` carry a full listing over several
    //    rounds and syncs: each member it lists gets `seen_gen = sync_gen`,
    //    and at its end the items not seen are removed. Both tables go with
    //    the account.
    r"
CREATE TABLE dav_collections (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id     INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind           TEXT    NOT NULL CHECK (kind IN ('calendar', 'contacts')),
    host           TEXT    NOT NULL,
    href           TEXT    NOT NULL,
    href_key       TEXT    NOT NULL,
    home           TEXT    NOT NULL,
    display_name   TEXT,
    color          TEXT,
    ctag           TEXT,
    sync_token     TEXT,
    components     TEXT    NOT NULL DEFAULT '',
    read_only      INTEGER NOT NULL DEFAULT 0,
    shown          INTEGER NOT NULL DEFAULT 1,
    sync_supported INTEGER NOT NULL DEFAULT 0,
    discovered_at  INTEGER NOT NULL,
    last_synced_at INTEGER,
    item_count     INTEGER NOT NULL DEFAULT 0,
    item_bytes     INTEGER NOT NULL DEFAULT 0,
    sync_gen       INTEGER NOT NULL DEFAULT 0,
    full_pending   INTEGER NOT NULL DEFAULT 0,
    UNIQUE (account_id, kind, href_key)
);

CREATE TABLE dav_items (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    collection_id INTEGER NOT NULL REFERENCES dav_collections(id) ON DELETE CASCADE,
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    href          TEXT    NOT NULL,
    href_key      TEXT    NOT NULL,
    etag          TEXT,
    size          INTEGER NOT NULL,
    last_seen     INTEGER NOT NULL,
    seen_gen      INTEGER NOT NULL DEFAULT 0,
    raw           BLOB    NOT NULL,
    UNIQUE (collection_id, href_key)
);
CREATE INDEX dav_items_account ON dav_items (account_id);

CREATE TRIGGER dav_items_added AFTER INSERT ON dav_items BEGIN
    UPDATE dav_collections
       SET item_count = item_count + 1, item_bytes = item_bytes + NEW.size
     WHERE id = NEW.collection_id;
END;

CREATE TRIGGER dav_items_removed AFTER DELETE ON dav_items BEGIN
    UPDATE dav_collections
       SET item_count = item_count - 1, item_bytes = item_bytes - OLD.size
     WHERE id = OLD.collection_id;
END;

CREATE TRIGGER dav_items_resized AFTER UPDATE OF size, collection_id ON dav_items BEGIN
    UPDATE dav_collections
       SET item_count = item_count - 1, item_bytes = item_bytes - OLD.size
     WHERE id = OLD.collection_id;
    UPDATE dav_collections
       SET item_count = item_count + 1, item_bytes = item_bytes + NEW.size
     WHERE id = NEW.collection_id;
END;
",
    // 9: contacts (`crate::contacts`). `contact_index` holds, per stored
    //    card of an address book, what listing, search and completion need
    //    (written in the same transaction as the card, removed with it by
    //    the foreign key); `contact_emails` the addresses of a card (at
    //    most 20) with their label, order and words, for completion and the
    //    sender check (neither reads a card); `recent_recipients` the
    //    addresses messages were sent to (Recently Written To), per account
    //    and the mail host it pointed at (removed when the host changes;
    //    at most 500 per account). Address book items
    //    stored before the index existed are dropped with their sync
    //    state, so the next sync fetches and indexes them (no release ever
    //    stored any).
    r"
CREATE TABLE contact_index (
    item_id         INTEGER PRIMARY KEY REFERENCES dav_items(id) ON DELETE CASCADE,
    collection_id   INTEGER NOT NULL REFERENCES dav_collections(id) ON DELETE CASCADE,
    account_id      INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    is_group        INTEGER NOT NULL DEFAULT 0,
    name            TEXT    NOT NULL,
    name_last_first TEXT    NOT NULL,
    first_email     TEXT,
    company         TEXT    NOT NULL,
    sort_first      TEXT    NOT NULL,
    sort_last       TEXT    NOT NULL,
    letter_first    TEXT    NOT NULL,
    letter_last     TEXT    NOT NULL,
    name_key        TEXT    NOT NULL,
    name_text       TEXT    NOT NULL,
    search_text     TEXT    NOT NULL,
    email_count     INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX contact_index_collection ON contact_index (collection_id);
CREATE INDEX contact_index_account ON contact_index (account_id);
CREATE INDEX contact_index_name_key ON contact_index (name_key);

CREATE TABLE contact_emails (
    item_id      INTEGER NOT NULL REFERENCES contact_index(item_id) ON DELETE CASCADE,
    account_id   INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    address_key  TEXT    NOT NULL,
    address      TEXT    NOT NULL,
    position     INTEGER NOT NULL,
    label_kind   TEXT    NOT NULL,
    label_custom TEXT,
    search       TEXT    NOT NULL,
    PRIMARY KEY (item_id, address_key)
);
CREATE INDEX contact_emails_address ON contact_emails (address_key);

CREATE TABLE recent_recipients (
    account_id   INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    host         TEXT    NOT NULL,
    address_key  TEXT    NOT NULL,
    address      TEXT    NOT NULL,
    name         TEXT,
    last_sent_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, address_key)
);
CREATE INDEX recent_recipients_account ON recent_recipients (account_id, last_sent_at);

DELETE FROM dav_items
 WHERE collection_id IN (SELECT id FROM dav_collections WHERE kind = 'contacts');
UPDATE dav_collections
   SET sync_token = NULL, ctag = NULL, full_pending = 0, last_synced_at = NULL
 WHERE kind = 'contacts';
",
    // 10: calendars (`crate::calendar`). `calendar_events` holds, per
    //    stored item of a calendar, one row per event of it (the series and
    //    each changed occurrence): its span in UTC seconds (floating and
    //    all-day ones widened; a series without an end reaches
    //    9223372036854775807), what a range needs (`data`, JSON) and what
    //    the details need (`details`, JSON), written in the same
    //    transaction as the item and removed with it by the foreign key.
    //    Ranges are read by `(collection_id, span_end)`: past events end
    //    before the range and are never visited. `dav_consent` remembers
    //    that a person asked for calendars once (Find Calendars). Calendar
    //    items stored before the index existed are dropped with their sync
    //    state (no release ever stored any).
    r"
CREATE TABLE calendar_events (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id       INTEGER NOT NULL REFERENCES dav_items(id) ON DELETE CASCADE,
    collection_id INTEGER NOT NULL REFERENCES dav_collections(id) ON DELETE CASCADE,
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    span_start    INTEGER NOT NULL,
    span_end      INTEGER NOT NULL,
    data          TEXT    NOT NULL,
    details       TEXT    NOT NULL
);
CREATE INDEX calendar_events_item ON calendar_events (item_id);
CREATE INDEX calendar_events_span ON calendar_events (collection_id, span_end);
CREATE INDEX calendar_events_account ON calendar_events (account_id);

CREATE TABLE dav_consent (
    owner TEXT    NOT NULL,
    kind  TEXT    NOT NULL,
    at    INTEGER NOT NULL,
    PRIMARY KEY (owner, kind)
);

DELETE FROM dav_items
 WHERE collection_id IN (SELECT id FROM dav_collections WHERE kind = 'calendar');
UPDATE dav_collections
   SET sync_token = NULL, ctag = NULL, full_pending = 0, last_synced_at = NULL
 WHERE kind = 'calendar';
",
    // 11: each event of an item gets its key (`event_key`, a digest of its
    //    UID and RECURRENCE-ID), so an item changed on the server updates
    //    its rows in place and every event keeps its id. The index format
    //    changed too (a series' last start, sorted lists): calendar items
    //    are dropped with their sync state and fetched again.
    r"
ALTER TABLE calendar_events ADD COLUMN event_key TEXT NOT NULL DEFAULT '';

DELETE FROM dav_items
 WHERE collection_id IN (SELECT id FROM dav_collections WHERE kind = 'calendar');
UPDATE dav_collections
   SET sync_token = NULL, ctag = NULL, full_pending = 0, last_synced_at = NULL
 WHERE kind = 'calendar';
",
    // 12: Recently Deleted (`crate::contacts`, round two): a copy of each
    //    contact WeMailIt deleted on the mail server, with where it was
    //    (`collection_id`, `href`, the host and book it was on) for Restore.
    //    Kept 30 days, at most 1000 copies and 64 MiB per account (the
    //    oldest dropped), removed with the account and when the account
    //    points at another mail host. Not a foreign key to the book: a copy
    //    outlives a book dropped by discovery (Restore then says so).
    r"
CREATE TABLE contact_deleted (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    host          TEXT    NOT NULL,
    collection_id INTEGER NOT NULL,
    book_name     TEXT    NOT NULL,
    href          TEXT    NOT NULL,
    name          TEXT    NOT NULL,
    email         TEXT,
    raw           BLOB    NOT NULL,
    size          INTEGER NOT NULL,
    deleted_at    INTEGER NOT NULL
);
CREATE INDEX contact_deleted_account ON contact_deleted (account_id, deleted_at);
",
    // 13: calendars, round two (`crate::calendar::edit`). `calendar_deleted`
    //    keeps a copy of each event WeMailIt deleted on the mail server
    //    (Recently Deleted, as `contact_deleted`: 30 days, at most 1000
    //    copies and 64 MiB per account). `calendar_settings` holds each
    //    person's Settings → Calendar (JSON). `calendar_reminders` remembers
    //    reminders dismissed or snoozed, per event occurrence (dropped 30
    //    days after the occurrence). The index now keeps each event's
    //    reminders (`VALARM`): calendar items are dropped with their sync
    //    state and fetched again.
    r"
CREATE TABLE calendar_deleted (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    host          TEXT    NOT NULL,
    collection_id INTEGER NOT NULL,
    calendar_name TEXT    NOT NULL,
    href          TEXT    NOT NULL,
    summary       TEXT    NOT NULL,
    start         INTEGER NOT NULL,
    all_day       INTEGER NOT NULL,
    start_date    TEXT,
    raw           BLOB    NOT NULL,
    size          INTEGER NOT NULL,
    deleted_at    INTEGER NOT NULL
);
CREATE INDEX calendar_deleted_account ON calendar_deleted (account_id, deleted_at);

CREATE TABLE calendar_settings (
    owner      TEXT    PRIMARY KEY,
    settings   TEXT    NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE calendar_reminders (
    owner         TEXT    NOT NULL,
    event_id      INTEGER NOT NULL REFERENCES calendar_events(id) ON DELETE CASCADE,
    occurrence    INTEGER NOT NULL,
    starts_at     INTEGER NOT NULL,
    dismissed     INTEGER NOT NULL,
    snoozed_until INTEGER,
    PRIMARY KEY (owner, event_id, occurrence)
);
CREATE INDEX calendar_reminders_event ON calendar_reminders (event_id);

DELETE FROM dav_items
 WHERE collection_id IN (SELECT id FROM dav_collections WHERE kind = 'calendar');
UPDATE dav_collections
   SET sync_token = NULL, ctag = NULL, full_pending = 0, last_synced_at = NULL
 WHERE kind = 'calendar';
",
    // 14: a Recently Deleted copy of one changed day of a series remembers
    //    that series' item (`origin_href`) and the day's event key
    //    (`origin_key`), so putting it back is refused while that day is
    //    still in the series (a delete that got no answer may not have
    //    happened).
    r"
ALTER TABLE calendar_deleted ADD COLUMN origin_href TEXT;
ALTER TABLE calendar_deleted ADD COLUMN origin_key TEXT;
",
    // 15: contact lists (`crate::contacts`, round three). Each card's `UID`
    //    as lists find it (`uid_key`, looked up per address book) and a
    //    list's member count; `contact_members` holds a list's members in
    //    its order (at most 1000): a card's `uid_key`, a plain address, or
    //    neither (found nowhere). The index format changed: the stored
    //    cards are indexed again from their stored text when the store
    //    opens (`contacts_reindex` in `meta`, `Store::reindex_contacts`),
    //    so nothing is emptied or downloaded again.
    r"
ALTER TABLE contact_index ADD COLUMN uid_key TEXT;
ALTER TABLE contact_index ADD COLUMN member_count INTEGER NOT NULL DEFAULT 0;
CREATE INDEX contact_index_uid ON contact_index (collection_id, uid_key);

CREATE TABLE contact_members (
    item_id  INTEGER NOT NULL REFERENCES contact_index(item_id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    uid_key  TEXT,
    address  TEXT,
    PRIMARY KEY (item_id, position)
);

INSERT OR REPLACE INTO meta (key, value) VALUES ('contacts_reindex', '1');
",
    // 16: SOGo's own lists (`BEGIN:VLIST`). Each card's file name as such
    //    a list finds it (`file_key`, looked up per address book) and
    //    whether the card could be read (`readable`); a list member may be
    //    a file name (`contact_members.file_key`) with the name the list
    //    saved beside its address (`contact_members.name`, the address in
    //    `address`). The stored cards are indexed again when the store
    //    opens, as after 15.
    r"
ALTER TABLE contact_index ADD COLUMN file_key TEXT;
ALTER TABLE contact_index ADD COLUMN readable INTEGER NOT NULL DEFAULT 1;
CREATE INDEX contact_index_file ON contact_index (collection_id, file_key);

ALTER TABLE contact_members ADD COLUMN file_key TEXT;
ALTER TABLE contact_members ADD COLUMN name TEXT;

INSERT OR REPLACE INTO meta (key, value) VALUES ('contacts_reindex', '1');
",
    // 17: meetings (`crate::calendar`, round three). The index rows now
    //    hold a meeting's organizer and each invited person's answer
    //    (`Indexed`), and invitations in mail find an event by its key
    //    across calendars (`calendar_events_key`). The stored items are
    //    indexed again from their stored text when the store opens
    //    (`calendar_reindex` in `meta`, `Store::reindex_calendar`): rows
    //    keep their ids, so reminder states stay; nothing is downloaded
    //    again.
    r"
CREATE INDEX calendar_events_key ON calendar_events (event_key);

INSERT OR REPLACE INTO meta (key, value) VALUES ('calendar_reindex', '1');
",
    // 18: meetings, the fixes of round three. A collection knows whether
    //    it is someone else's, shared with the account (`shared`: its
    //    `DAV:owner` is another principal; set at the next discovery,
    //    unknown ones read as the account's own until then), so the
    //    account's own copy of a meeting is looked for only in its own
    //    calendars. The index rows keep the answers of every person
    //    invited, not only the first hundred (`Indexed::more_answers`): the
    //    stored items are indexed again when the store opens. A message
    //    knows whether it holds a calendar part (`has_invitation`, from
    //    `BODYSTRUCTURE` at sync; NULL for those stored before), so only
    //    those are asked for an invitation card.
    r"
ALTER TABLE dav_collections ADD COLUMN shared INTEGER NOT NULL DEFAULT 0;
ALTER TABLE messages ADD COLUMN has_invitation INTEGER;

INSERT OR REPLACE INTO meta (key, value) VALUES ('calendar_reindex', '1');
",
    // 19: drafts saved on the server (`crate::engine::drafts`). The folder a
    //    person chose for an account's drafts (`draft_folders`, by path: it
    //    stays when the folder list is read again), and every copy of a draft
    //    this store's engine wrote (`draft_copies`): its draft id, its own
    //    Message-ID, where it went and, once known, its UID. Only a copy
    //    listed here, and found on the server with the same draft id and
    //    Message-ID, is ever removed permanently. `remove` marks a copy whose
    //    removal is still to be done (retried at the next sync).
    r"
CREATE TABLE draft_folders (
    account_id  INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    folder_path TEXT    NOT NULL
);

CREATE TABLE draft_copies (
    id          INTEGER PRIMARY KEY,
    account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    draft_id    TEXT    NOT NULL,
    message_id  TEXT    NOT NULL,
    folder_path TEXT    NOT NULL,
    uidvalidity INTEGER,
    uid         INTEGER,
    revision    INTEGER NOT NULL,
    remove      INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL,
    UNIQUE (account_id, message_id)
);
CREATE INDEX draft_copies_draft ON draft_copies (account_id, draft_id);
CREATE INDEX draft_copies_remove ON draft_copies (account_id, remove);
",
    // 20: drafts, round one fixes. `state` of a copy: 0 the live copy of its
    //    draft; 1 superseded by a newer save but kept on the server (no
    //    UIDPLUS and no MOVE): still ours, not listed, never a conflict; 2
    //    being written (recorded before the APPEND; a save cut off leaves it
    //    so, and it is not mistaken for a copy written elsewhere). `size`: the
    //    bytes appended, checked against `RFC822.SIZE` before a removal. `sent`:
    //    the draft's message was sent but the draft stays (`kept_here`: the
    //    Sent copy failed; `removing`: removal still to be done).
    r"
ALTER TABLE draft_copies ADD COLUMN state INTEGER NOT NULL DEFAULT 0;
ALTER TABLE draft_copies ADD COLUMN size INTEGER;
ALTER TABLE draft_copies ADD COLUMN sent TEXT;
",
    // 21: drafts, second fix pass. `alone`: a copy left in the old account by
    //    a From change whose removal is still to be done; the retry at the
    //    next sync keeps it when it is no longer the only live copy of its
    //    draft there (as the first try does). `size` now holds the
    //    `RFC822.SIZE` the server reported for the copy right after it was
    //    saved (none: the copy is never removed permanently).
    r"
ALTER TABLE draft_copies ADD COLUMN alone INTEGER NOT NULL DEFAULT 0;
",
    // 22: drafts, round two (Save To Sent). The message as it was sent, kept
    //    when its copy in Sent could not be saved and its draft stays as the
    //    person's copy ("Sent · Kept Here"): `draft_message_id` is the draft
    //    copy's own Message-ID, `sent_message_id` the sent message's. Save To
    //    Sent appends exactly these bytes to Sent (once: Sent is searched for
    //    the sent Message-ID first), then the draft leaves Drafts. A draft
    //    copy sent twice without a Sent copy keeps both messages (one row
    //    each). A row goes when its copy in Sent is saved, when the draft copy
    //    leaves its Drafts folder or is forgotten, and after 30 days; at most
    //    20 rows and 64 MiB per account are kept (the oldest go first).
    r"
CREATE TABLE draft_sent_copies (
    account_id       INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    draft_message_id TEXT    NOT NULL,
    sent_message_id  TEXT    NOT NULL,
    raw              BLOB    NOT NULL,
    created_at       INTEGER NOT NULL,
    PRIMARY KEY (account_id, draft_message_id, sent_message_id)
);
",
    // 23: pictures in mail. `image_senders`: the senders whose remote images
    //    the person chose to always load, per account and the mail host it
    //    pointed at when the sender was added (a row of an earlier host is
    //    never used, and goes at the next change); `address_key` is the
    //    exact address in lower case ([`crate::contacts::address_key`]),
    //    `address` as it was shown. At most 1000 per account.
    r"
CREATE TABLE image_senders (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    host        TEXT    NOT NULL,
    address_key TEXT    NOT NULL,
    address     TEXT    NOT NULL,
    added_at    INTEGER NOT NULL,
    UNIQUE (account_id, address_key)
);
",
    // 24: writing contact lists (`crate::contacts::lists`, round four). A
    //    Recently Deleted copy knows whether it is a list (`is_list`, shown
    //    with a list mark). `contact_list_undo` keeps, for a short while
    //    (`LIST_UNDO_SECS`), the card of a list as it was before a change
    //    WeMailIt saved, with the version the change made (`etag`): Undo
    //    writes it back only over that version. At most
    //    `MAX_LIST_UNDO_PER_ACCOUNT` rows per account (the oldest dropped);
    //    removed with the account and when the account points at another
    //    mail host.
    r"
ALTER TABLE contact_deleted ADD COLUMN is_list INTEGER NOT NULL DEFAULT 0;

CREATE TABLE contact_list_undo (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    host          TEXT    NOT NULL,
    collection_id INTEGER NOT NULL,
    href          TEXT    NOT NULL,
    raw           BLOB    NOT NULL,
    etag          TEXT    NOT NULL,
    made_at       INTEGER NOT NULL
);
CREATE INDEX contact_list_undo_account ON contact_list_undo (account_id, made_at);
",
    // 25: moving an event to another calendar (`engine::calendar_transfer`).
    //    `calendar_transfers` records a move before anything is sent: the
    //    original (`from_*`, the version moved), where it goes (`to_*`), the
    //    item sent there for the copy check (`sent`), and the copy kept under
    //    Recently Deleted (`deleted_copy`, hidden while `state` is
    //    'running'). A move that ends cleanly removes its row; one that ends
    //    half done or unknown keeps it as 'half' (shown as Half Done with its
    //    choices); a 'running' row of another run of the program (`boot`)
    //    stopped between its steps and is shown the same way. At most
    //    `MAX_TRANSFERS_PER_ACCOUNT` rows per account, 30 days.
    r"
CREATE TABLE calendar_transfers (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    host          TEXT    NOT NULL,
    from_calendar INTEGER NOT NULL,
    from_href     TEXT    NOT NULL,
    from_etag     TEXT    NOT NULL,
    event_key     TEXT    NOT NULL,
    summary       TEXT    NOT NULL,
    to_account_id INTEGER NOT NULL,
    to_host       TEXT    NOT NULL,
    to_calendar   INTEGER NOT NULL,
    to_href       TEXT    NOT NULL,
    sent          BLOB    NOT NULL,
    way           TEXT    NOT NULL,
    state         TEXT    NOT NULL,
    reason        TEXT    NOT NULL DEFAULT '',
    deleted_copy  INTEGER,
    boot          TEXT    NOT NULL,
    started_at    INTEGER NOT NULL
);
CREATE INDEX calendar_transfers_account ON calendar_transfers (account_id, started_at);
",
    // 26: merging contacts (`crate::contacts::merge`, round five). A merge
    //    keeps its copies under Recently Deleted (`contact_deleted`), all
    //    with `merge_of` = the id of the kept contact's copy: `merge_role` 1
    //    for a contact merged away, 2 for the kept contact as it was, 3 for
    //    a list as it was before it was pointed to the kept contact.
    //    `copy_etag` is the version copied (each write is made only over
    //    it), `merge_body` what the merge writes (kept contact, lists),
    //    `merge_done` whether that step happened and `merge_etag` the version
    //    it made (Undo writes back only over it). `merge_tried` is set before
    //    a step's write is sent: a tried step not done may have happened
    //    (its answer lost), so it is read back from the server before Try
    //    Again or Undo acts on it. `merge_busy`/`merge_busy_at` on the kept
    //    contact's row: the one operation (merge, Try Again, Undo) running on
    //    the merge, and when it last showed life; `merge_undo`: Undo started
    //    (Try Again is then refused); `merge_skipped`: the lists the merge
    //    left as they were, one `reason<TAB>name` a line, so Try Again
    //    still lists them. Recently Deleted shows a
    //    merged-away contact once deleted, and the kept one as Undo Merge
    //    once saved; list copies are never shown. `contact_not_same`: the
    //    pairs of contacts the person said are not the same person (by their
    //    stored item key, per account and the host it pointed at), at most
    //    `MAX_HIDDEN_PAIRS` per account; never written to a card.
    //    `contact_index` gains what Find Duplicates compares beside the
    //    addresses, so it never reads whole cards: the person name
    //    (`dup_name`), the phone numbers as written (`dup_phones`, one per
    //    line) and the `REV` date (`dup_changed`); all NULL for a list, and
    //    for a card indexed before (read from its card then, one at a time,
    //    until it is indexed again; the stored cards are indexed again at
    //    the next open).
    r"
ALTER TABLE contact_deleted ADD COLUMN merge_of INTEGER;
ALTER TABLE contact_deleted ADD COLUMN merge_role INTEGER NOT NULL DEFAULT 0;
ALTER TABLE contact_deleted ADD COLUMN copy_etag TEXT;
ALTER TABLE contact_deleted ADD COLUMN merge_etag TEXT;
ALTER TABLE contact_deleted ADD COLUMN merge_body BLOB;
ALTER TABLE contact_deleted ADD COLUMN merge_done INTEGER NOT NULL DEFAULT 0;
ALTER TABLE contact_deleted ADD COLUMN merge_tried INTEGER NOT NULL DEFAULT 0;
ALTER TABLE contact_deleted ADD COLUMN merge_busy TEXT;
ALTER TABLE contact_deleted ADD COLUMN merge_busy_at INTEGER;
ALTER TABLE contact_deleted ADD COLUMN merge_undo INTEGER NOT NULL DEFAULT 0;
ALTER TABLE contact_deleted ADD COLUMN merge_skipped TEXT;
CREATE INDEX contact_deleted_merge ON contact_deleted (merge_of);

CREATE TABLE contact_not_same (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    host       TEXT    NOT NULL,
    key_a      TEXT    NOT NULL,
    key_b      TEXT    NOT NULL,
    made_at    INTEGER NOT NULL,
    UNIQUE (account_id, key_a, key_b)
);

ALTER TABLE contact_index ADD COLUMN dup_name TEXT;
ALTER TABLE contact_index ADD COLUMN dup_phones TEXT;
ALTER TABLE contact_index ADD COLUMN dup_changed TEXT;

INSERT OR REPLACE INTO meta (key, value) VALUES ('contacts_reindex', '1');
",
    // 27: one open move or split per event (`store/calendar_transfer.rs`).
    //    `start_transfer` already refuses a second running or half-done row
    //    for the item it starts from; this unique index makes the database
    //    hold that rule too, whatever writes the row. Only an index: no row
    //    changes (the check has refused such a pair since it was added).
    r"
CREATE UNIQUE INDEX calendar_transfers_one_open
    ON calendar_transfers (account_id, from_calendar, from_href)
    WHERE state IN ('running', 'half');
",
    // 28: calendars subscribed by address (`engine::calendar_subscribe`).
    //    A subscription is a read-only, shared `dav_collections` row that
    //    lives in WeMailIt only (`href` = `wemailit-subscription:<random>`,
    //    never sent to the mail server): `subscribed` 1 while it is shown,
    //    2 once removed (kept under Recently Deleted, then forgotten after
    //    30 days with its events), 0 for every calendar of the mail server.
    //    `calendar_subscriptions` holds the address, sealed with the
    //    account's calendar feed key kept beside its mail password (never
    //    sent to a client), the address's host as shown (`feed_host`), how
    //    often it is read (`refresh_secs`), when it was last tried and read
    //    cleanly (`last_attempt_at`, `fetched_at`), when reading it first
    //    failed since (`failing_since`, with `problem`), when it is next due,
    //    the validators of the last answer (`etag`, `last_modified`) and how
    //    many events were left out (too large to keep).
    r"
ALTER TABLE dav_collections
    ADD COLUMN subscribed INTEGER NOT NULL DEFAULT 0 CHECK (subscribed IN (0, 1, 2));

CREATE TABLE calendar_subscriptions (
    collection_id   INTEGER PRIMARY KEY REFERENCES dav_collections(id) ON DELETE CASCADE,
    account_id      INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    address         TEXT    NOT NULL,
    feed_host       TEXT    NOT NULL,
    refresh_secs    INTEGER NOT NULL,
    created_at      INTEGER NOT NULL,
    last_attempt_at INTEGER,
    fetched_at      INTEGER,
    failing_since   INTEGER,
    problem         TEXT,
    next_due_at     INTEGER NOT NULL,
    removed_at      INTEGER,
    etag            TEXT,
    last_modified   TEXT,
    left_out        INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX calendar_subscriptions_due ON calendar_subscriptions (next_due_at);
CREATE INDEX calendar_subscriptions_account ON calendar_subscriptions (account_id);
",
    // 29: a failing subscription backs off (`engine::calendar_subscribe`):
    //    `failures` counts the failed refreshes in a row (0 after a clean
    //    one), so the wait grows with each; `not_before` is when the site
    //    said to ask again (`Retry-After` of a `429` or `503`), honoured by
    //    Refresh Now too. Both start empty: an old failing subscription
    //    starts its back-off from the first wait.
    r"
ALTER TABLE calendar_subscriptions ADD COLUMN failures INTEGER NOT NULL DEFAULT 0;
ALTER TABLE calendar_subscriptions ADD COLUMN not_before INTEGER;
",
    // 30: Recently Deleted of events, meetings (`store/calendar_write.rs`).
    //    `meeting` holds what the copy is as a meeting (who Put Back invites
    //    again, the account's answer), worked out once when it is kept, so
    //    the list never reads every copy; NULL for copies kept before (read
    //    from the copy then). `origin_frame` is the frame time of a day the
    //    series' rule makes, kept when that day was removed (Remove This
    //    Day), so Put Back can tell whether the series still has that day.
    r"
ALTER TABLE calendar_deleted ADD COLUMN meeting TEXT;
ALTER TABLE calendar_deleted ADD COLUMN origin_frame INTEGER;
",
    // 31: the desktop app's tag list (`store/tag_list.rs`, design/mockups/
    //    tags.html D5). One list per owner (D19), not per account: a name,
    //    a colour and the tag's fixed IMAP keyword (D2). The tag itself is
    //    the keyword on the mail; nothing here touches mail. `removed_at` is
    //    set when the tag is removed from the list (Recently Removed, D16);
    //    30 days later the row is deleted (the owner's one exception to
    //    "nothing is deleted": only the list entry goes, the mail keeps its
    //    keyword). The server keeps its own list in its own store and does
    //    not use this table.
    //
    //    The constraints are the server's `mail_tags` ones: a name of 1 to
    //    40 characters, one of the six colours, a keyword of 1 to 50 bytes
    //    (an ASCII atom), each keyword once per owner ignoring case (removed
    //    rows too, so Restore never meets a clash), and each name once among
    //    the listed tags. `lower()` folds ASCII letters only on both back
    //    ends; the store also compares names in full Unicode before writing
    //    (`same_tag_name`), so this index only ever backs that check up.
    r"
CREATE TABLE tag_list (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    owner      TEXT    NOT NULL,
    name       TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 40),
    color      TEXT    NOT NULL
               CHECK (color IN ('cyan', 'green', 'blue', 'amber', 'pink', 'grey')),
    keyword    TEXT    NOT NULL CHECK (length(keyword) BETWEEN 1 AND 50),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    removed_at INTEGER
);
CREATE INDEX tag_list_owner ON tag_list (owner, removed_at);
CREATE UNIQUE INDEX tag_list_keyword ON tag_list (owner, lower(keyword));
CREATE UNIQUE INDEX tag_list_listed_name ON tag_list (owner, lower(name))
    WHERE removed_at IS NULL;
",
    // 32: an address book that discovery no longer lists is kept for 30
    //    days (`crate::dav::GONE_KEEP_SECS`, the owner's decision of
    //    2026-12-05) instead of being dropped at once: `gone_at` is when it
    //    went (Unix seconds), NULL while it is listed. While it is set the
    //    book and its contacts are hidden from every read, never synced or
    //    written to, and not counted toward any limit; listed again, the
    //    mark is cleared and the book comes back with its id and contacts.
    //    A book gone more than 30 days is deleted with its contacts.
    //    Existing rows start listed. Calendars of the mail server use the
    //    same column, with no schema change, since a later decision of the
    //    same day (kept 30 days with their events, hidden); calendars
    //    subscribed by address are never marked.
    r"
ALTER TABLE dav_collections ADD COLUMN gone_at INTEGER;
",
    // 33: signatures and templates (`store/signatures.rs`, design/mockups/
    //    signatures-templates.html D24). Per owner, one list for all the
    //    owner's accounts; the defaults per account, with an address column
    //    left empty for now so a default per sending address can come later
    //    (D3). The HTML is cleaned before it is written (D12); pictures are
    //    kept inside with their details removed (D5). `removed_at` is set
    //    by Remove (Recently Removed, D26); a row removed more than 30 days
    //    ago is deleted with its pictures or files (the approved exception
    //    to "nothing is deleted"). The same tables on PostgreSQL (12).
    r"
CREATE TABLE signatures (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    owner      TEXT    NOT NULL,
    name       TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 60),
    format     TEXT    NOT NULL CHECK (format IN ('rich', 'plain')),
    body       TEXT    NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    removed_at INTEGER
);
CREATE INDEX signatures_owner ON signatures (owner, removed_at);
CREATE UNIQUE INDEX signatures_listed_name ON signatures (owner, lower(name))
    WHERE removed_at IS NULL;
CREATE TABLE signature_pictures (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    signature_id INTEGER NOT NULL REFERENCES signatures(id) ON DELETE CASCADE,
    content_id   TEXT    NOT NULL,
    content_type TEXT    NOT NULL,
    filename     TEXT    NOT NULL,
    data         BLOB    NOT NULL
);
CREATE UNIQUE INDEX signature_pictures_content_id
    ON signature_pictures (signature_id, content_id);
CREATE TABLE signature_defaults (
    account_id          INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    address             TEXT    NOT NULL DEFAULT '',
    new_signature_id    INTEGER REFERENCES signatures(id) ON DELETE SET NULL,
    replies_signature_id INTEGER REFERENCES signatures(id) ON DELETE SET NULL,
    PRIMARY KEY (account_id, address)
);
CREATE TABLE signature_settings (
    owner     TEXT    NOT NULL PRIMARY KEY,
    dash_line INTEGER NOT NULL CHECK (dash_line IN (0, 1))
);
CREATE TABLE templates (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    owner      TEXT    NOT NULL,
    name       TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 80),
    account_id INTEGER REFERENCES accounts(id) ON DELETE SET NULL,
    subject    TEXT    NOT NULL,
    html       TEXT    NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    removed_at INTEGER
);
CREATE INDEX templates_owner ON templates (owner, removed_at);
CREATE UNIQUE INDEX templates_listed_name ON templates (owner, lower(name))
    WHERE removed_at IS NULL;
CREATE TABLE template_files (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    template_id  INTEGER NOT NULL REFERENCES templates(id) ON DELETE CASCADE,
    position     INTEGER NOT NULL,
    filename     TEXT    NOT NULL,
    content_type TEXT    NOT NULL,
    content_id   TEXT,
    size         INTEGER NOT NULL,
    data         BLOB    NOT NULL
);
CREATE INDEX template_files_template ON template_files (template_id, position);
",
    // 34: attachment file names in the search index (design/mockups/
    //    search.html D29). `messages.attachment_names` holds the file names
    //    of a message's parts, one per line (from `BODYSTRUCTURE` at sync,
    //    or from the parsed message once it is opened; never the files'
    //    contents), NULL while not known. The search source view adds them
    //    to the `body` column, and the update trigger follows the column.
    //    Existing rows have none, so the index stays as it is and nothing
    //    is indexed again; an older message gets its names once it is
    //    opened, or when a sync fills them in (`sync::fill_attachment_names`).
    //    `folders.server_messages` keeps the server's message count of the
    //    folder as a sync last opened it (D20: "of about 30,000"). The import
    //    (`import_desc`) runs only the two columns.
    r"
ALTER TABLE messages ADD COLUMN attachment_names TEXT;
ALTER TABLE folders ADD COLUMN server_messages INTEGER;

DROP TRIGGER message_search_update;
DROP VIEW message_search_source;

CREATE VIEW message_search_source AS
SELECT m.id AS id,
       COALESCE(m.subject, '') AS subject,
       (SELECT COALESCE(group_concat(
                  COALESCE(json_extract(p.value, '$.name'), '') || ' ' ||
                  COALESCE(json_extract(p.value, '$.address'), ''), ' '), '')
          FROM (SELECT value FROM json_each(m.from_json)
                UNION ALL SELECT value FROM json_each(m.to_json)
                UNION ALL SELECT value FROM json_each(m.cc_json)) p) AS people,
       COALESCE(m.snippet, '') ||
         COALESCE(' ' || (SELECT b.search_text FROM message_bodies b
                          WHERE b.message_id = m.id), '') ||
         COALESCE(' ' || m.attachment_names, '') AS body,
       'a' || m.account_id AS account
FROM messages m;

CREATE TRIGGER message_search_update
AFTER UPDATE OF subject, from_json, to_json, cc_json, snippet, account_id, attachment_names
ON messages BEGIN
    INSERT OR REPLACE INTO message_search (rowid, subject, people, body, account)
        SELECT id, subject, people, body, account FROM message_search_source
        WHERE id = new.id;
END;
",
    // 35: saved searches (design/mockups/search.html D24): a name for a
    //    search's words, filters and scope (`query_json`, checked by the
    //    store, never results), at most 20 listed per owner. Removing one
    //    sets `removed_at` (Undo clears it); the row is never deleted
    //    (the store, not the schema, decides that). It names no mail and
    //    removing it changes no mail.
    r"
CREATE TABLE saved_searches (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    owner      TEXT    NOT NULL,
    name       TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 60),
    query_json TEXT    NOT NULL CHECK (length(query_json) BETWEEN 2 AND 4096),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    removed_at INTEGER
);
CREATE INDEX saved_searches_owner ON saved_searches (owner, removed_at);
",
    // 36: Send Later and Snooze (`store/later.rs`, design/mockups/
    //    send-later-snooze.html D4 and D20). `scheduled_sends`: one row per
    //    scheduled draft of an owner, naming the exact copy (local message
    //    id, draft id, revision) and when; `claim` is the random token of
    //    the sender that moved it to `sending` (at most once: the move is
    //    one conditional write). `snoozes`: one row per snoozed
    //    conversation of a folder, with the folder it came from (by path)
    //    and when it comes back; `snoozed_messages` names its messages by
    //    their `Message-ID`, which survives the moves. The rows are the
    //    app's own bookkeeping: nothing here is mail, and nothing in Mailcow
    //    is removed with them. The same tables on PostgreSQL (15).
    r"
CREATE TABLE scheduled_sends (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    owner       TEXT    NOT NULL,
    account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    message_id  INTEGER NOT NULL,
    draft_id    TEXT    NOT NULL CHECK (length(draft_id) = 32),
    revision    INTEGER NOT NULL CHECK (revision >= 1),
    send_at     INTEGER NOT NULL,
    time_zone   TEXT    NOT NULL CHECK (length(time_zone) BETWEEN 1 AND 64),
    state       TEXT    NOT NULL CHECK (state IN ('waiting', 'paused', 'sending', 'sent',
                                                  'not_sent', 'kept', 'maybe_sent', 'held')),
    problem     TEXT    CHECK (problem IN ('unavailable', 'password_refused', 'no_password',
                                           'changed_elsewhere', 'draft_gone', 'limits',
                                           'recipients_refused', 'some_refused', 'held',
                                           'paused_by_administrator', 'late',
                                           'time_passed_while_editing',
                                           'credentials_changed')),
    attempts    INTEGER NOT NULL DEFAULT 0,
    next_try_at INTEGER NOT NULL,
    claim       TEXT,
    claimed_at  INTEGER,
    sent_at     INTEGER,
    refused     TEXT    NOT NULL DEFAULT '[]',
    host_scope  TEXT    NOT NULL DEFAULT '',
    handed_at   INTEGER,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE INDEX scheduled_sends_owner ON scheduled_sends (owner, state);
CREATE INDEX scheduled_sends_due ON scheduled_sends (state, next_try_at);
CREATE UNIQUE INDEX scheduled_sends_one_per_draft ON scheduled_sends (owner, draft_id)
    WHERE state IN ('waiting', 'paused', 'sending', 'not_sent', 'maybe_sent', 'held');
CREATE TABLE snoozes (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    owner       TEXT    NOT NULL,
    account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    origin_path TEXT    NOT NULL,
    wake_at     INTEGER NOT NULL,
    time_zone   TEXT    NOT NULL CHECK (length(time_zone) BETWEEN 1 AND 64),
    state       TEXT    NOT NULL CHECK (state IN ('snoozed', 'waking', 'woken', 'ended')),
    woke_because TEXT   CHECK (woke_because IN ('time', 'by_hand', 'new_reply')),
    woke_at     INTEGER,
    back_path   TEXT,
    claim       TEXT,
    claimed_at  INTEGER,
    host_scope  TEXT    NOT NULL DEFAULT '',
    snoozed_path TEXT   NOT NULL DEFAULT '',
    reply_checked_at INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE INDEX snoozes_owner ON snoozes (owner, state);
CREATE INDEX snoozes_due ON snoozes (state, wake_at);
CREATE TABLE snoozed_messages (
    snooze_id         INTEGER NOT NULL REFERENCES snoozes(id) ON DELETE CASCADE,
    message_id_header TEXT    NOT NULL,
    PRIMARY KEY (snooze_id, message_id_header)
);
CREATE TABLE snoozed_folders (
    account_id INTEGER NOT NULL PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    path       TEXT    NOT NULL
);
",
];

/// The part of migration 34 the import runs (no search index there).
#[cfg(feature = "postgres")]
pub(super) const ATTACHMENT_NAMES_COLUMN: &str =
    "ALTER TABLE messages ADD COLUMN attachment_names TEXT;
ALTER TABLE folders ADD COLUMN server_messages INTEGER;";

/// The migration that makes `calendar_transfers_one_open` (PostgreSQL 6):
/// before it runs, a store with two open rows for one item is refused by
/// name (`calendar_transfer::check_no_open_duplicates`).
pub(super) const ONE_OPEN_TRANSFER_VERSION: usize = 27;

/// The `meta` key of the database's identifier ([`ensure_store_id`]).
pub(super) const STORE_ID_KEY: &str = "store_id";

/// Brings the schema up to date, and gives the database its identifier if it
/// has none yet.
pub(super) fn migrate(conn: &Conn) -> Result<()> {
    migrate_to(conn, MIGRATIONS.len())?;
    ensure_store_id(conn)
}

/// Stores a new random identifier under [`STORE_ID_KEY`] unless the database
/// already has one: 128 bits from the operating system's random source, as 32
/// lower-case hex digits. Once stored it never changes. It is not a secret.
pub(super) fn ensure_store_id(conn: &Conn) -> Result<()> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM meta WHERE key = ?1)",
        [STORE_ID_KEY],
        |r| r.get(0),
    )?;
    if exists {
        return Ok(());
    }
    let mut bytes = [0u8; 16];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| Error::Store("the random source failed".into()))?;
    let id: String = bytes
        .iter()
        .flat_map(|b| [b >> 4, b & 0x0f])
        .map(|n| char::from_digit(u32::from(n), 16).unwrap_or('0'))
        .collect();
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
        params![STORE_ID_KEY, id],
    )?;
    Ok(())
}

/// Applies the migrations up to version `target` (tests start from old versions).
///
/// Foreign keys are switched off while migrations run (a table rebuild drops and
/// renames tables, which would otherwise cascade deletes), and every migration
/// checks them with `PRAGMA foreign_key_check` before it commits.
pub(super) fn migrate_to(conn: &Conn, target: usize) -> Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let current = usize::try_from(current)
        .map_err(|_| Error::Store(format!("invalid schema version {current}")))?;
    if current > MIGRATIONS.len() {
        return Err(Error::Store(format!(
            "database schema version {current} is newer than this engine supports ({})",
            MIGRATIONS.len()
        )));
    }
    if current >= target {
        return Ok(());
    }
    conn.batch("PRAGMA foreign_keys = OFF")?;
    let result = apply(conn, current, target);
    conn.batch("PRAGMA foreign_keys = ON")?;
    result
}

fn apply(conn: &Conn, current: usize, target: usize) -> Result<()> {
    for (index, sql) in MIGRATIONS.iter().enumerate().take(target).skip(current) {
        let tx = conn.write()?;
        if index + 1 == ONE_OPEN_TRANSFER_VERSION {
            super::calendar_transfer::check_no_open_duplicates(&tx)?;
        }
        tx.batch(sql)?;
        let violations: i64 =
            tx.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })?;
        if violations > 0 {
            return Err(Error::Store(format!(
                "migration {} would leave {violations} broken reference(s); not applied",
                index + 1
            )));
        }
        let version =
            i64::try_from(index + 1).map_err(|_| Error::Store("too many migrations".into()))?;
        // An integer formatted by Rust (a pragma takes no parameters).
        tx.batch(&format!("PRAGMA user_version = {version}"))?;
        tx.commit()?;
        tracing::info!(version = index + 1, "applied store migration");
    }
    Ok(())
}
