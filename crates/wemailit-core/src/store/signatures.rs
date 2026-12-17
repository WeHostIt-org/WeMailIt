//! Signatures and templates (migration 33, PostgreSQL 12; design/mockups/
//! signatures-templates.html D24): each owner's signatures with their
//! pictures, the two defaults of each account, the "-- " setting, and the
//! owner's templates with their files and pictures.
//!
//! Every function reads and writes the rows of one owner only (`owner` in
//! every statement, or an account or item of that owner), and every change
//! runs in one write transaction, so the limits hold. What is written was
//! checked and cleaned before (`crate::signatures`).
//!
//! Remove sets `removed_at` (Recently Removed, D26): the item can be
//! restored for [`RECENTLY_REMOVED_SECONDS`]. A row removed **more than**
//! 30 days ago is hidden from every read and deleted, with its pictures or
//! files, before every create and save ([`delete_old_removed`]): the
//! approved exception to "nothing is deleted". A default that names a
//! removed signature reads as No Signature; restoring it brings the default
//! back. Saving a template keeps only the files the person kept in the
//! editor.

use wemailit_sql::{params, Conn, OptionalExt};

use super::Store;
use crate::error::Result;
use crate::model::AccountId;
use crate::owner::OwnerId;
use crate::signatures::{
    same_name, CheckedSignature, CheckedTemplate, ItemChange, ItemRefusal, KeptFiles, Signature,
    SignatureDefaults, SignatureFormat, SignatureList, SignatureSummary, StoredPicture, Template,
    TemplateFile, TemplateFileData, TemplateList, MAX_SIGNATURES, MAX_SIGNATURE_ROWS,
    MAX_TEMPLATES, MAX_TEMPLATE_ROWS, MAX_TEMPLATE_STORAGE_BYTES, RECENTLY_REMOVED_SECONDS,
};

/// Whether an item removed at `removed_at` is still shown at `now`.
fn shown(removed_at: Option<i64>, now: i64) -> bool {
    removed_at.is_none_or(|at| at > now - RECENTLY_REMOVED_SECONDS)
}

/// Listed by name ignoring case, then the removed ones, the latest first.
fn list_order(a: (&str, i64, Option<i64>), b: (&str, i64, Option<i64>)) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a.2, b.2) {
        (None, None) => {
            a.0.to_lowercase()
                .cmp(&b.0.to_lowercase())
                .then(a.1.cmp(&b.1))
        }
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(x), Some(y)) => y.cmp(&x).then(b.1.cmp(&a.1)),
    }
}

fn to_usize(n: i64) -> usize {
    usize::try_from(n).unwrap_or(0)
}

fn to_i64(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

// ---- Signatures ----

const SIGNATURE_COLUMNS: &str = "s.id, s.name, s.format, s.body, s.updated_at, s.removed_at,
     (SELECT COUNT(*) FROM signature_pictures p WHERE p.signature_id = s.id),
     (SELECT COALESCE(SUM(length(p.data)), 0) FROM signature_pictures p
       WHERE p.signature_id = s.id)";

fn signature_row(r: &wemailit_sql::Row<'_>) -> wemailit_sql::Result<SignatureSummary> {
    let format: String = r.get(2)?;
    Ok(SignatureSummary {
        id: r.get(0)?,
        name: r.get(1)?,
        // Only the two words are ever written.
        format: SignatureFormat::parse(&format).unwrap_or(SignatureFormat::Plain),
        body: r.get(3)?,
        updated_at: r.get(4)?,
        removed_at: r.get(5)?,
        picture_count: to_usize(r.get(6)?),
        picture_bytes: to_usize(r.get(7)?),
    })
}

/// Every signature row of `owner` (any removal time), without pictures.
fn signature_rows(conn: &Conn, owner: &OwnerId) -> Result<Vec<SignatureSummary>> {
    Ok(conn.query_map(
        &format!("SELECT {SIGNATURE_COLUMNS} FROM signatures s WHERE s.owner = ?1 ORDER BY s.id"),
        params![owner.as_str()],
        signature_row,
    )?)
}

fn signature_summary(conn: &Conn, owner: &OwnerId, id: i64) -> Result<Option<SignatureSummary>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {SIGNATURE_COLUMNS} FROM signatures s WHERE s.owner = ?1 AND s.id = ?2"
            ),
            params![owner.as_str(), id],
            signature_row,
        )
        .optional()?)
}

fn signature_pictures(conn: &Conn, id: i64) -> Result<Vec<StoredPicture>> {
    Ok(conn.query_map(
        "SELECT content_id, content_type, filename, data FROM signature_pictures
          WHERE signature_id = ?1 ORDER BY id",
        params![id],
        |r| {
            Ok(StoredPicture {
                content_id: r.get(0)?,
                content_type: r.get(1)?,
                filename: r.get(2)?,
                data: r.get(3)?,
            })
        },
    )?)
}

fn full_signature(conn: &Conn, owner: &OwnerId, id: i64) -> Result<Option<Signature>> {
    let Some(s) = signature_summary(conn, owner, id)? else {
        return Ok(None);
    };
    Ok(Some(Signature {
        id: s.id,
        name: s.name,
        format: s.format,
        body: s.body,
        pictures: signature_pictures(conn, id)?,
        updated_at: s.updated_at,
        removed_at: s.removed_at,
    }))
}

fn changed_signature(conn: &Conn, owner: &OwnerId, id: i64) -> Result<ItemChange<Signature>> {
    Ok(full_signature(conn, owner, id)?.ok_or(ItemRefusal::NotFound))
}

/// Deletes `owner`'s signatures and templates removed **more than**
/// [`RECENTLY_REMOVED_SECONDS`] before `now`, with their pictures and files
/// (the defaults naming such a signature become No Signature). Never a
/// listed item, never one removed 30 days ago or less.
fn delete_old_removed(conn: &Conn, owner: &OwnerId, now: i64) -> Result<()> {
    let before = now - RECENTLY_REMOVED_SECONDS;
    let old = "SELECT id FROM signatures
                WHERE owner = ?1 AND removed_at IS NOT NULL AND removed_at < ?2";
    conn.execute(
        &format!("DELETE FROM signature_pictures WHERE signature_id IN ({old})"),
        params![owner.as_str(), before],
    )?;
    conn.execute(
        &format!(
            "UPDATE signature_defaults SET new_signature_id = NULL WHERE new_signature_id IN ({old})"
        ),
        params![owner.as_str(), before],
    )?;
    conn.execute(
        &format!(
            "UPDATE signature_defaults SET replies_signature_id = NULL
              WHERE replies_signature_id IN ({old})"
        ),
        params![owner.as_str(), before],
    )?;
    conn.execute(
        "DELETE FROM signatures WHERE owner = ?1 AND removed_at IS NOT NULL AND removed_at < ?2",
        params![owner.as_str(), before],
    )?;
    conn.execute(
        "DELETE FROM template_files WHERE template_id IN (
             SELECT id FROM templates
              WHERE owner = ?1 AND removed_at IS NOT NULL AND removed_at < ?2)",
        params![owner.as_str(), before],
    )?;
    conn.execute(
        "DELETE FROM templates WHERE owner = ?1 AND removed_at IS NOT NULL AND removed_at < ?2",
        params![owner.as_str(), before],
    )?;
    Ok(())
}

/// The listed item other than `except` named `name` (ignoring case).
fn taken<'a>(
    rows: impl Iterator<Item = (&'a str, i64, Option<i64>)>,
    name: &str,
    except: Option<i64>,
) -> Option<ItemRefusal> {
    rows.into_iter()
        .find(|(n, id, removed)| removed.is_none() && Some(*id) != except && same_name(n, name))
        .map(|(n, _, _)| ItemRefusal::NameTaken(n.to_owned()))
}

fn insert_pictures(conn: &Conn, id: i64, pictures: &[StoredPicture]) -> Result<()> {
    for p in pictures {
        conn.execute(
            "INSERT INTO signature_pictures (signature_id, content_id, content_type, filename, data)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, p.content_id.as_str(), p.content_type.as_str(), p.filename.as_str(), p.data.as_slice()],
        )?;
    }
    Ok(())
}

fn create_signature(
    conn: &Conn,
    owner: &OwnerId,
    s: &CheckedSignature,
    now: i64,
) -> Result<ItemChange<Signature>> {
    delete_old_removed(conn, owner, now)?;
    let all = signature_rows(conn, owner)?;
    let rows = || all.iter().map(|x| (x.name.as_str(), x.id, x.removed_at));
    if all.iter().filter(|x| x.removed_at.is_none()).count() >= MAX_SIGNATURES {
        return Ok(Err(ItemRefusal::Full));
    }
    if let Some(r) = taken(rows(), &s.name, None) {
        return Ok(Err(r));
    }
    if all.len() >= MAX_SIGNATURE_ROWS {
        return Ok(Err(ItemRefusal::TooManyRows));
    }
    let id: i64 = conn.query_row(
        "INSERT INTO signatures (owner, name, format, body, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5) RETURNING id",
        params![
            owner.as_str(),
            s.name.as_str(),
            s.format.as_str(),
            s.body.as_str(),
            now
        ],
        |r| r.get(0),
    )?;
    insert_pictures(conn, id, &s.pictures)?;
    changed_signature(conn, owner, id)
}

fn save_signature(
    conn: &Conn,
    owner: &OwnerId,
    id: i64,
    s: &CheckedSignature,
    now: i64,
) -> Result<ItemChange<Signature>> {
    delete_old_removed(conn, owner, now)?;
    let all = signature_rows(conn, owner)?;
    if !all.iter().any(|x| x.id == id && x.removed_at.is_none()) {
        return Ok(Err(ItemRefusal::NotFound));
    }
    if let Some(r) = taken(
        all.iter().map(|x| (x.name.as_str(), x.id, x.removed_at)),
        &s.name,
        Some(id),
    ) {
        return Ok(Err(r));
    }
    conn.execute(
        "UPDATE signatures SET name = ?3, format = ?4, body = ?5, updated_at = ?6
          WHERE owner = ?1 AND id = ?2 AND removed_at IS NULL",
        params![
            owner.as_str(),
            id,
            s.name.as_str(),
            s.format.as_str(),
            s.body.as_str(),
            now
        ],
    )?;
    // The pictures go with the text they belong to: the request carries all
    // of them every time (at most 3, 512 KB).
    conn.execute(
        "DELETE FROM signature_pictures WHERE signature_id = ?1",
        params![id],
    )?;
    insert_pictures(conn, id, &s.pictures)?;
    changed_signature(conn, owner, id)
}

fn remove_signature(
    conn: &Conn,
    owner: &OwnerId,
    id: i64,
    now: i64,
) -> Result<ItemChange<Signature>> {
    let n = conn.execute(
        "UPDATE signatures SET removed_at = ?3, updated_at = ?3
          WHERE owner = ?1 AND id = ?2 AND removed_at IS NULL",
        params![owner.as_str(), id, now],
    )?;
    if n == 0 {
        return Ok(Err(ItemRefusal::NotFound));
    }
    changed_signature(conn, owner, id)
}

fn restore_signature(
    conn: &Conn,
    owner: &OwnerId,
    id: i64,
    now: i64,
) -> Result<ItemChange<Signature>> {
    let all = signature_rows(conn, owner)?;
    let Some(s) = all.iter().find(|x| x.id == id) else {
        return Ok(Err(ItemRefusal::NotFound));
    };
    match s.removed_at {
        None => return changed_signature(conn, owner, id),
        Some(at) if at <= now - RECENTLY_REMOVED_SECONDS => return Ok(Err(ItemRefusal::NotFound)),
        Some(_) => {}
    }
    if all.iter().filter(|x| x.removed_at.is_none()).count() >= MAX_SIGNATURES {
        return Ok(Err(ItemRefusal::Full));
    }
    if let Some(r) = taken(
        all.iter().map(|x| (x.name.as_str(), x.id, x.removed_at)),
        &s.name,
        Some(id),
    ) {
        return Ok(Err(r));
    }
    conn.execute(
        "UPDATE signatures SET removed_at = NULL, updated_at = ?3 WHERE owner = ?1 AND id = ?2",
        params![owner.as_str(), id, now],
    )?;
    changed_signature(conn, owner, id)
}

/// The defaults of `account` as stored (any signature id).
fn stored_defaults(conn: &Conn, account: AccountId) -> Result<(Option<i64>, Option<i64>)> {
    Ok(conn
        .query_row(
            "SELECT new_signature_id, replies_signature_id FROM signature_defaults
              WHERE account_id = ?1 AND address = ''",
            params![account.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or((None, None)))
}

fn dash_line(conn: &Conn, owner: &OwnerId) -> Result<bool> {
    let on: Option<i64> = conn
        .query_row(
            "SELECT dash_line FROM signature_settings WHERE owner = ?1",
            params![owner.as_str()],
            |r| r.get(0),
        )
        .optional()?;
    // On unless turned off (D7).
    Ok(on != Some(0))
}

// ---- Templates ----

const TEMPLATE_COLUMNS: &str = "id, name, account_id, subject, html, updated_at, removed_at";

fn template_row(r: &wemailit_sql::Row<'_>) -> wemailit_sql::Result<Template> {
    let account: Option<i64> = r.get(2)?;
    Ok(Template {
        id: r.get(0)?,
        name: r.get(1)?,
        account: account.map(AccountId),
        subject: r.get(3)?,
        html: r.get(4)?,
        files: Vec::new(),
        updated_at: r.get(5)?,
        removed_at: r.get(6)?,
    })
}

fn template_files(conn: &Conn, id: i64) -> Result<Vec<TemplateFile>> {
    Ok(conn.query_map(
        "SELECT id, filename, content_type, size, content_id FROM template_files
          WHERE template_id = ?1 ORDER BY position, id",
        params![id],
        |r| {
            Ok(TemplateFile {
                id: r.get(0)?,
                filename: r.get(1)?,
                content_type: r.get(2)?,
                size: to_usize(r.get(3)?),
                content_id: r.get(4)?,
            })
        },
    )?)
}

fn template_rows(conn: &Conn, owner: &OwnerId) -> Result<Vec<Template>> {
    Ok(conn.query_map(
        &format!("SELECT {TEMPLATE_COLUMNS} FROM templates WHERE owner = ?1 ORDER BY id"),
        params![owner.as_str()],
        template_row,
    )?)
}

fn template_of(conn: &Conn, owner: &OwnerId, id: i64) -> Result<Option<Template>> {
    let Some(mut t) = conn
        .query_row(
            &format!("SELECT {TEMPLATE_COLUMNS} FROM templates WHERE owner = ?1 AND id = ?2"),
            params![owner.as_str(), id],
            template_row,
        )
        .optional()?
    else {
        return Ok(None);
    };
    t.files = template_files(conn, id)?;
    Ok(Some(t))
}

fn changed_template(conn: &Conn, owner: &OwnerId, id: i64) -> Result<ItemChange<Template>> {
    Ok(template_of(conn, owner, id)?.ok_or(ItemRefusal::NotFound))
}

/// Bytes of all `owner`'s template files (removed templates included).
fn storage_used(conn: &Conn, owner: &OwnerId) -> Result<u64> {
    let n: i64 = conn.query_row(
        "SELECT CAST(COALESCE(SUM(f.size), 0) AS BIGINT) FROM template_files f
           JOIN templates t ON t.id = f.template_id
          WHERE t.owner = ?1",
        params![owner.as_str()],
        |r| r.get(0),
    )?;
    Ok(u64::try_from(n).unwrap_or(0))
}

fn insert_files(conn: &Conn, id: i64, first: usize, files: &[TemplateFileData]) -> Result<()> {
    for (i, f) in files.iter().enumerate() {
        conn.execute(
            "INSERT INTO template_files
                 (template_id, position, filename, content_type, content_id, size, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                to_i64(first + i),
                f.filename.as_str(),
                f.content_type.as_str(),
                f.content_id.as_deref(),
                to_i64(f.data.len()),
                f.data.as_slice()
            ],
        )?;
    }
    Ok(())
}

/// Whether the person's files stay within [`MAX_TEMPLATE_STORAGE_BYTES`]
/// after `adding` bytes and `dropping` bytes.
fn storage_check(
    conn: &Conn,
    owner: &OwnerId,
    adding: u64,
    dropping: u64,
) -> Result<Option<ItemRefusal>> {
    let used = storage_used(conn, owner)?;
    let after = used.saturating_sub(dropping).saturating_add(adding);
    Ok(
        (adding > 0 && after > MAX_TEMPLATE_STORAGE_BYTES)
            .then_some(ItemRefusal::StorageFull(used)),
    )
}

fn new_bytes(t: &CheckedTemplate) -> u64 {
    t.files.iter().fold(0u64, |n, f| {
        n.saturating_add(u64::try_from(f.data.len()).unwrap_or(u64::MAX))
    })
}

fn create_template(
    conn: &Conn,
    owner: &OwnerId,
    t: &CheckedTemplate,
    now: i64,
) -> Result<ItemChange<Template>> {
    delete_old_removed(conn, owner, now)?;
    let all = template_rows(conn, owner)?;
    if all.iter().filter(|x| x.removed_at.is_none()).count() >= MAX_TEMPLATES {
        return Ok(Err(ItemRefusal::Full));
    }
    if let Some(r) = taken(
        all.iter().map(|x| (x.name.as_str(), x.id, x.removed_at)),
        &t.name,
        None,
    ) {
        return Ok(Err(r));
    }
    if all.len() >= MAX_TEMPLATE_ROWS {
        return Ok(Err(ItemRefusal::TooManyRows));
    }
    if !t.kept_files.is_empty() {
        return Ok(Err(ItemRefusal::FileNotFound(0)));
    }
    if let Some(r) = storage_check(conn, owner, new_bytes(t), 0)? {
        return Ok(Err(r));
    }
    let id: i64 = conn.query_row(
        "INSERT INTO templates (owner, name, account_id, subject, html, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6) RETURNING id",
        params![
            owner.as_str(),
            t.name.as_str(),
            t.account.map(|a| a.0),
            t.subject.as_str(),
            t.html.as_str(),
            now
        ],
        |r| r.get(0),
    )?;
    insert_files(conn, id, 0, &t.files)?;
    changed_template(conn, owner, id)
}

fn save_template(
    conn: &Conn,
    owner: &OwnerId,
    id: i64,
    t: &CheckedTemplate,
    now: i64,
) -> Result<ItemChange<Template>> {
    delete_old_removed(conn, owner, now)?;
    let all = template_rows(conn, owner)?;
    if !all.iter().any(|x| x.id == id && x.removed_at.is_none()) {
        return Ok(Err(ItemRefusal::NotFound));
    }
    if let Some(r) = taken(
        all.iter().map(|x| (x.name.as_str(), x.id, x.removed_at)),
        &t.name,
        Some(id),
    ) {
        return Ok(Err(r));
    }
    let files = template_files(conn, id)?;
    for (i, k) in t.kept_files.iter().enumerate() {
        if !files.iter().any(|f| f.id == *k) {
            return Ok(Err(ItemRefusal::FileNotFound(i)));
        }
    }
    let dropping = files
        .iter()
        .filter(|f| !t.kept_files.contains(&f.id))
        .fold(0u64, |n, f| {
            n.saturating_add(u64::try_from(f.size).unwrap_or(0))
        });
    if let Some(r) = storage_check(conn, owner, new_bytes(t), dropping)? {
        return Ok(Err(r));
    }
    conn.execute(
        "UPDATE templates SET name = ?3, account_id = ?4, subject = ?5, html = ?6, updated_at = ?7
          WHERE owner = ?1 AND id = ?2 AND removed_at IS NULL",
        params![
            owner.as_str(),
            id,
            t.name.as_str(),
            t.account.map(|a| a.0),
            t.subject.as_str(),
            t.html.as_str(),
            now
        ],
    )?;
    // The files the person took out in the editor go; the kept ones are
    // numbered in their order, the new ones after them.
    for f in &files {
        match t.kept_files.iter().position(|k| *k == f.id) {
            Some(p) => {
                conn.execute(
                    "UPDATE template_files SET position = ?3 WHERE template_id = ?1 AND id = ?2",
                    params![id, f.id, to_i64(p)],
                )?;
            }
            None => {
                conn.execute(
                    "DELETE FROM template_files WHERE template_id = ?1 AND id = ?2",
                    params![id, f.id],
                )?;
            }
        }
    }
    insert_files(conn, id, t.kept_files.len(), &t.files)?;
    changed_template(conn, owner, id)
}

fn remove_template(
    conn: &Conn,
    owner: &OwnerId,
    id: i64,
    now: i64,
) -> Result<ItemChange<Template>> {
    let n = conn.execute(
        "UPDATE templates SET removed_at = ?3, updated_at = ?3
          WHERE owner = ?1 AND id = ?2 AND removed_at IS NULL",
        params![owner.as_str(), id, now],
    )?;
    if n == 0 {
        return Ok(Err(ItemRefusal::NotFound));
    }
    changed_template(conn, owner, id)
}

fn restore_template(
    conn: &Conn,
    owner: &OwnerId,
    id: i64,
    now: i64,
) -> Result<ItemChange<Template>> {
    let all = template_rows(conn, owner)?;
    let Some(t) = all.iter().find(|x| x.id == id) else {
        return Ok(Err(ItemRefusal::NotFound));
    };
    match t.removed_at {
        None => return changed_template(conn, owner, id),
        Some(at) if at <= now - RECENTLY_REMOVED_SECONDS => return Ok(Err(ItemRefusal::NotFound)),
        Some(_) => {}
    }
    if all.iter().filter(|x| x.removed_at.is_none()).count() >= MAX_TEMPLATES {
        return Ok(Err(ItemRefusal::Full));
    }
    if let Some(r) = taken(
        all.iter().map(|x| (x.name.as_str(), x.id, x.removed_at)),
        &t.name,
        Some(id),
    ) {
        return Ok(Err(r));
    }
    conn.execute(
        "UPDATE templates SET removed_at = NULL, updated_at = ?3 WHERE owner = ?1 AND id = ?2",
        params![owner.as_str(), id, now],
    )?;
    changed_template(conn, owner, id)
}

impl Store {
    /// `owner`'s signatures (listed by name, then those removed less than 30
    /// days before `now`), the defaults of `accounts` (the owner's accounts
    /// the caller sees; a removed signature reads as No Signature) and the
    /// "-- " setting. Only reads.
    pub(crate) fn signature_list(
        &self,
        owner: &OwnerId,
        accounts: &[AccountId],
        now: i64,
    ) -> Result<SignatureList> {
        let mut signatures = signature_rows(&self.conn, owner)?;
        signatures.retain(|s| shown(s.removed_at, now));
        signatures.sort_by(|a, b| {
            list_order((&a.name, a.id, a.removed_at), (&b.name, b.id, b.removed_at))
        });
        let listed = |id: Option<i64>| {
            id.filter(|id| {
                signatures
                    .iter()
                    .any(|s| s.id == *id && s.removed_at.is_none())
            })
        };
        let mut defaults = Vec::with_capacity(accounts.len());
        for account in accounts {
            let (new, replies) = stored_defaults(&self.conn, *account)?;
            defaults.push(SignatureDefaults {
                account: *account,
                new_messages: listed(new),
                replies: listed(replies),
            });
        }
        Ok(SignatureList {
            defaults,
            dash_line: dash_line(&self.conn, owner)?,
            signatures,
        })
    }

    /// `owner`'s signature `id` with its pictures, listed or removed less
    /// than 30 days before `now`.
    pub(crate) fn signature(
        &self,
        owner: &OwnerId,
        id: i64,
        now: i64,
    ) -> Result<Option<Signature>> {
        Ok(full_signature(&self.conn, owner, id)?.filter(|s| shown(s.removed_at, now)))
    }

    /// Creates a signature (checked and cleaned before).
    pub(crate) fn create_signature(
        &mut self,
        owner: &OwnerId,
        s: &CheckedSignature,
        now: i64,
    ) -> Result<ItemChange<Signature>> {
        let tx = self.conn.write()?;
        let result = create_signature(&tx, owner, s, now)?;
        tx.commit()?;
        Ok(result)
    }

    /// Saves listed signature `id` with its pictures (all of them).
    pub(crate) fn save_signature(
        &mut self,
        owner: &OwnerId,
        id: i64,
        s: &CheckedSignature,
        now: i64,
    ) -> Result<ItemChange<Signature>> {
        let tx = self.conn.write()?;
        let result = save_signature(&tx, owner, id, s, now)?;
        tx.commit()?;
        Ok(result)
    }

    /// Moves listed signature `id` to Recently Removed.
    pub(crate) fn remove_signature(
        &mut self,
        owner: &OwnerId,
        id: i64,
        now: i64,
    ) -> Result<ItemChange<Signature>> {
        let tx = self.conn.write()?;
        let result = remove_signature(&tx, owner, id, now)?;
        tx.commit()?;
        Ok(result)
    }

    /// Puts signature `id`, removed less than 30 days before `now`, back.
    pub(crate) fn restore_signature(
        &mut self,
        owner: &OwnerId,
        id: i64,
        now: i64,
    ) -> Result<ItemChange<Signature>> {
        let tx = self.conn.write()?;
        let result = restore_signature(&tx, owner, id, now)?;
        tx.commit()?;
        Ok(result)
    }

    /// Sets the two defaults of `account` (one of the owner's: the caller
    /// checked). Each must be a listed signature of the owner, or `None`.
    pub(crate) fn set_signature_defaults(
        &mut self,
        owner: &OwnerId,
        account: AccountId,
        new_messages: Option<i64>,
        replies: Option<i64>,
    ) -> Result<ItemChange<()>> {
        let tx = self.conn.write()?;
        for id in [new_messages, replies].into_iter().flatten() {
            let listed: Option<i64> = tx
                .query_row(
                    "SELECT id FROM signatures WHERE owner = ?1 AND id = ?2 AND removed_at IS NULL",
                    params![owner.as_str(), id],
                    |r| r.get(0),
                )
                .optional()?;
            if listed.is_none() {
                return Ok(Err(ItemRefusal::NotFound));
            }
        }
        let mine: Option<i64> = tx
            .query_row(
                "SELECT id FROM accounts WHERE owner = ?1 AND id = ?2",
                params![owner.as_str(), account.0],
                |r| r.get(0),
            )
            .optional()?;
        if mine.is_none() {
            return Ok(Err(ItemRefusal::AccountNotFound));
        }
        tx.execute(
            "INSERT INTO signature_defaults (account_id, address, new_signature_id, replies_signature_id)
             VALUES (?1, '', ?2, ?3)
             ON CONFLICT (account_id, address) DO UPDATE
                SET new_signature_id = excluded.new_signature_id,
                    replies_signature_id = excluded.replies_signature_id",
            params![account.0, new_messages, replies],
        )?;
        tx.commit()?;
        Ok(Ok(()))
    }

    /// Turns the "-- " line on or off (D7).
    pub(crate) fn set_signature_dash_line(&mut self, owner: &OwnerId, on: bool) -> Result<()> {
        let tx = self.conn.write()?;
        tx.execute(
            "INSERT INTO signature_settings (owner, dash_line) VALUES (?1, ?2)
             ON CONFLICT (owner) DO UPDATE SET dash_line = excluded.dash_line",
            params![owner.as_str(), i64::from(on)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// `owner`'s templates (listed by name, then those removed less than 30
    /// days before `now`) and the bytes their files take. Only reads.
    pub(crate) fn template_list(&self, owner: &OwnerId, now: i64) -> Result<TemplateList> {
        let mut templates = template_rows(&self.conn, owner)?;
        templates.retain(|t| shown(t.removed_at, now));
        templates.sort_by(|a, b| {
            list_order((&a.name, a.id, a.removed_at), (&b.name, b.id, b.removed_at))
        });
        for t in &mut templates {
            t.files = template_files(&self.conn, t.id)?;
        }
        Ok(TemplateList {
            templates,
            file_bytes: storage_used(&self.conn, owner)?,
        })
    }

    /// `owner`'s template `id`, listed or removed less than 30 days ago.
    pub(crate) fn template(&self, owner: &OwnerId, id: i64, now: i64) -> Result<Option<Template>> {
        Ok(template_of(&self.conn, owner, id)?.filter(|t| shown(t.removed_at, now)))
    }

    /// The files of listed template `id` that `kept` names, for the checks
    /// of a save; [`ItemRefusal::FileNotFound`] for one that is not its.
    pub(crate) fn template_kept(
        &self,
        owner: &OwnerId,
        id: i64,
        kept: &[i64],
    ) -> Result<ItemChange<KeptFiles>> {
        let Some(t) = template_of(&self.conn, owner, id)?.filter(|t| t.removed_at.is_none()) else {
            return Ok(Err(ItemRefusal::NotFound));
        };
        let mut out = KeptFiles::default();
        for (i, k) in kept.iter().enumerate() {
            let Some(f) = t.files.iter().find(|f| f.id == *k) else {
                return Ok(Err(ItemRefusal::FileNotFound(i)));
            };
            if out.files.iter().any(|x| x.0 == *k) {
                return Ok(Err(ItemRefusal::FileNotFound(i)));
            }
            out.files.push((f.id, f.content_id.clone(), f.size));
        }
        Ok(Ok(out))
    }

    /// One file of `owner`'s template `template` (listed or removed less
    /// than 30 days ago), with its bytes.
    pub(crate) fn template_file(
        &self,
        owner: &OwnerId,
        template: i64,
        file: i64,
        now: i64,
    ) -> Result<Option<TemplateFileData>> {
        if self.template(owner, template, now)?.is_none() {
            return Ok(None);
        }
        Ok(self
            .conn
            .query_row(
                "SELECT filename, content_type, content_id, data FROM template_files
                  WHERE template_id = ?1 AND id = ?2",
                params![template, file],
                |r| {
                    Ok(TemplateFileData {
                        filename: r.get(0)?,
                        content_type: r.get(1)?,
                        content_id: r.get(2)?,
                        data: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Creates a template (checked and cleaned before).
    pub(crate) fn create_template(
        &mut self,
        owner: &OwnerId,
        t: &CheckedTemplate,
        now: i64,
    ) -> Result<ItemChange<Template>> {
        let tx = self.conn.write()?;
        let result = create_template(&tx, owner, t, now)?;
        tx.commit()?;
        Ok(result)
    }

    /// Saves listed template `id`: its files are the kept ones, then the new.
    pub(crate) fn save_template(
        &mut self,
        owner: &OwnerId,
        id: i64,
        t: &CheckedTemplate,
        now: i64,
    ) -> Result<ItemChange<Template>> {
        let tx = self.conn.write()?;
        let result = save_template(&tx, owner, id, t, now)?;
        tx.commit()?;
        Ok(result)
    }

    /// Moves listed template `id` to Recently Removed, with its files.
    pub(crate) fn remove_template(
        &mut self,
        owner: &OwnerId,
        id: i64,
        now: i64,
    ) -> Result<ItemChange<Template>> {
        let tx = self.conn.write()?;
        let result = remove_template(&tx, owner, id, now)?;
        tx.commit()?;
        Ok(result)
    }

    /// Puts template `id`, removed less than 30 days before `now`, back.
    pub(crate) fn restore_template(
        &mut self,
        owner: &OwnerId,
        id: i64,
        now: i64,
    ) -> Result<ItemChange<Template>> {
        let tx = self.conn.write()?;
        let result = restore_template(&tx, owner, id, now)?;
        tx.commit()?;
        Ok(result)
    }
}

#[cfg(test)]
#[path = "signatures_tests.rs"]
mod tests;
