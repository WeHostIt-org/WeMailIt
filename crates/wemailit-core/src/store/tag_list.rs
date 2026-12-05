//! The desktop app's tag list (`tag_list`, migration 31; design/mockups/
//! tags.html D5): each owner's tags, one list for all of the owner's mail
//! accounts (D19).
//!
//! It works as the server's own list does (`wemailit-server`'s
//! `store/tags.rs`), with the same limits and refusals: at most
//! [`MAX_TAGS`] listed tags and [`MAX_TAG_ROWS`] rows with the removed ones,
//! names unique ignoring case ([`same_tag_name`], compared here in Rust so
//! SQLite and PostgreSQL agree on letters outside English), a fixed keyword
//! made once from the name ([`Keyword::for_name`], D2).
//!
//! Every function reads and writes the rows of one owner only (`owner` in
//! every statement), and every change runs in one write transaction, so the
//! limits hold.
//!
//! Removing a tag sets `removed_at` (Recently Removed, D16); it can be
//! restored for [`RECENTLY_REMOVED_SECONDS`], and creating a tag of the same
//! name within that time brings that row back. A row removed **more than**
//! 30 days ago is hidden from every read and deleted
//! ([`delete_old_removed`]) before every create, adopt and Add The Five
//! Common Tags, so reading the list never writes: the
//! owner's one narrow exception to "nothing is deleted". Only the list entry
//! (name, colour, keyword) goes; mail is never touched and keeps its
//! keyword.

use std::collections::HashSet;

use wemailit_sql::{params, Conn, OptionalExt};

use super::Store;
use crate::error::{Error, Result};
use crate::owner::OwnerId;
use crate::tags::{
    same_tag_name, Keyword, TagChange, TagColor, TagEntry, TagRefusal, COMMON_TAGS, MAX_TAGS,
    MAX_TAG_ROWS, RECENTLY_REMOVED_SECONDS,
};

const COLUMNS: &str = "id, name, color, keyword, removed_at";

fn row(r: &wemailit_sql::Row<'_>) -> wemailit_sql::Result<TagEntry> {
    let color: String = r.get(2)?;
    Ok(TagEntry {
        id: r.get(0)?,
        name: r.get(1)?,
        // Only the six names are ever written.
        color: TagColor::parse(&color).unwrap_or(TagColor::Grey),
        keyword: r.get(3)?,
        removed_at: r.get(4)?,
    })
}

/// Every row of `owner`, listed or removed (any time ago), in id order. At
/// most [`MAX_TAG_ROWS`] (a few more only if rows were written otherwise).
fn rows(conn: &Conn, owner: &OwnerId) -> Result<Vec<TagEntry>> {
    Ok(conn.query_map(
        &format!("SELECT {COLUMNS} FROM tag_list WHERE owner = ?1 ORDER BY id"),
        params![owner.as_str()],
        row,
    )?)
}

/// Deletes `owner`'s list entries removed **more than**
/// [`RECENTLY_REMOVED_SECONDS`] before `now`: never a listed tag, never one
/// removed 30 days ago or less, never mail. Returns how many went.
fn delete_old_removed(conn: &Conn, owner: &OwnerId, now: i64) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM tag_list
          WHERE owner = ?1 AND removed_at IS NOT NULL AND removed_at < ?2",
        params![owner.as_str(), now - RECENTLY_REMOVED_SECONDS],
    )?)
}

/// The listed tag other than `except` whose name is `name` (ignoring case).
fn holder<'a>(rows: &'a [TagEntry], name: &str, except: Option<i64>) -> Option<&'a TagEntry> {
    rows.iter()
        .find(|t| t.removed_at.is_none() && Some(t.id) != except && same_tag_name(&t.name, name))
}

/// [`TagRefusal::NameTaken`] when a listed tag other than `except` has `name`.
fn check_free(rows: &[TagEntry], name: &str, except: Option<i64>) -> Option<TagRefusal> {
    holder(rows, name, except).map(|t| TagRefusal::NameTaken(t.name.clone()))
}

fn listed(rows: &[TagEntry]) -> usize {
    rows.iter().filter(|t| t.removed_at.is_none()).count()
}

fn listed_colors(rows: &[TagEntry]) -> Vec<TagColor> {
    rows.iter()
        .filter(|t| t.removed_at.is_none())
        .map(|t| t.color)
        .collect()
}

fn get(conn: &Conn, owner: &OwnerId, id: i64) -> Result<Option<TagEntry>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM tag_list WHERE owner = ?1 AND id = ?2"),
            params![owner.as_str(), id],
            row,
        )
        .optional()?)
}

/// The row `id` of `owner` as it is now (after a change in the same
/// transaction).
fn changed(conn: &Conn, owner: &OwnerId, id: i64) -> Result<TagChange> {
    Ok(get(conn, owner, id)?.ok_or(TagRefusal::NotFound))
}

fn bring_back(
    conn: &Conn,
    owner: &OwnerId,
    id: i64,
    color: TagColor,
    now: i64,
) -> Result<TagChange> {
    conn.execute(
        "UPDATE tag_list SET removed_at = NULL, color = ?3, updated_at = ?4
          WHERE owner = ?1 AND id = ?2",
        params![owner.as_str(), id, color.as_str(), now],
    )?;
    changed(conn, owner, id)
}

fn insert(
    conn: &Conn,
    owner: &OwnerId,
    name: &str,
    color: TagColor,
    keyword: &Keyword,
    now: i64,
) -> Result<TagEntry> {
    let id: i64 = conn.query_row(
        "INSERT INTO tag_list (owner, name, color, keyword, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5) RETURNING id",
        params![owner.as_str(), name, color.as_str(), keyword.as_str(), now],
        |r| r.get(0),
    )?;
    Ok(TagEntry {
        id,
        name: name.to_owned(),
        color,
        keyword: keyword.as_str().to_owned(),
        removed_at: None,
    })
}

/// The list order (D21): listed tags by name, then the removed ones, the
/// latest removal first.
fn list_order(a: &TagEntry, b: &TagEntry) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a.removed_at, b.removed_at) {
        (None, None) => a
            .name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.id.cmp(&b.id)),
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(x), Some(y)) => y.cmp(&x).then(b.id.cmp(&a.id)),
    }
}

fn create(
    conn: &Conn,
    owner: &OwnerId,
    name: &str,
    color: Option<TagColor>,
    now: i64,
) -> Result<TagChange> {
    // Entries removed over 30 days ago go first, so their keywords are free
    // and they do not count towards MAX_TAG_ROWS.
    delete_old_removed(conn, owner, now)?;
    let all = rows(conn, owner)?;
    if listed(&all) >= MAX_TAGS {
        return Ok(Err(TagRefusal::Full));
    }
    if let Some(r) = check_free(&all, name, None) {
        return Ok(Err(r));
    }
    let color = color.unwrap_or_else(|| TagColor::next(&listed_colors(&all)));
    let old = all
        .iter()
        .filter(|t| t.removed_at.is_some() && same_tag_name(&t.name, name))
        .max_by_key(|t| (t.removed_at, t.id));
    if let Some(old) = old {
        return bring_back(conn, owner, old.id, color, now);
    }
    if all.len() >= MAX_TAG_ROWS {
        return Ok(Err(TagRefusal::TooManyRows));
    }
    let taken: HashSet<String> = all.iter().map(|t| t.keyword.to_ascii_lowercase()).collect();
    let Some(keyword) = Keyword::for_name(name, |k| taken.contains(&k.to_ascii_lowercase())) else {
        return Ok(Err(TagRefusal::TooManyRows));
    };
    Ok(Ok(insert(conn, owner, name, color, &keyword, now)?))
}

fn adopt(
    conn: &Conn,
    owner: &OwnerId,
    keyword: &Keyword,
    name: &str,
    color: Option<TagColor>,
    now: i64,
) -> Result<TagChange> {
    delete_old_removed(conn, owner, now)?;
    let all = rows(conn, owner)?;
    let existing = all
        .iter()
        .find(|t| t.keyword.eq_ignore_ascii_case(keyword.as_str()));
    if existing.is_some_and(|t| t.removed_at.is_none()) {
        return Ok(Err(TagRefusal::AlreadyListed));
    }
    if listed(&all) >= MAX_TAGS {
        return Ok(Err(TagRefusal::Full));
    }
    let color = color.unwrap_or_else(|| TagColor::next(&listed_colors(&all)));
    if let Some(old) = existing {
        if let Some(r) = check_free(&all, &old.name, None) {
            return Ok(Err(r));
        }
        return bring_back(conn, owner, old.id, color, now);
    }
    if let Some(r) = check_free(&all, name, None) {
        return Ok(Err(r));
    }
    if all.len() >= MAX_TAG_ROWS {
        return Ok(Err(TagRefusal::TooManyRows));
    }
    Ok(Ok(insert(conn, owner, name, color, keyword, now)?))
}

fn add_common(conn: &Conn, owner: &OwnerId, now: i64) -> Result<usize> {
    delete_old_removed(conn, owner, now)?;
    let mut added = 0;
    for common in COMMON_TAGS {
        let all = rows(conn, owner)?;
        if listed(&all) >= MAX_TAGS {
            break;
        }
        let existing = all
            .iter()
            .find(|t| t.keyword.eq_ignore_ascii_case(common.keyword));
        if existing.is_some_and(|t| t.removed_at.is_none()) {
            continue;
        }
        if let Some(old) = existing {
            if holder(&all, &old.name, None).is_some() {
                continue;
            }
            if bring_back(conn, owner, old.id, common.color, now)?.is_err() {
                continue;
            }
        } else {
            if holder(&all, common.name, None).is_some() || all.len() >= MAX_TAG_ROWS {
                continue;
            }
            let keyword = Keyword::new(common.keyword)
                .map_err(|_| Error::Internal("a common tag's keyword is refused".into()))?;
            insert(conn, owner, common.name, common.color, &keyword, now)?;
        }
        added += 1;
    }
    Ok(added)
}

fn change(
    conn: &Conn,
    owner: &OwnerId,
    id: i64,
    name: Option<&str>,
    color: Option<TagColor>,
    now: i64,
) -> Result<TagChange> {
    let all = rows(conn, owner)?;
    let Some(tag) = all.iter().find(|t| t.id == id && t.removed_at.is_none()) else {
        return Ok(Err(TagRefusal::NotFound));
    };
    if let Some(name) = name {
        if let Some(r) = check_free(&all, name, Some(id)) {
            return Ok(Err(r));
        }
    }
    let name = name.unwrap_or(&tag.name);
    let color = color.unwrap_or(tag.color);
    conn.execute(
        "UPDATE tag_list SET name = ?3, color = ?4, updated_at = ?5
          WHERE owner = ?1 AND id = ?2 AND removed_at IS NULL",
        params![owner.as_str(), id, name, color.as_str(), now],
    )?;
    changed(conn, owner, id)
}

fn remove(conn: &Conn, owner: &OwnerId, id: i64, now: i64) -> Result<TagChange> {
    let n = conn.execute(
        "UPDATE tag_list SET removed_at = ?3, updated_at = ?3
          WHERE owner = ?1 AND id = ?2 AND removed_at IS NULL",
        params![owner.as_str(), id, now],
    )?;
    if n == 0 {
        return Ok(Err(TagRefusal::NotFound));
    }
    changed(conn, owner, id)
}

fn restore(conn: &Conn, owner: &OwnerId, id: i64, now: i64) -> Result<TagChange> {
    let all = rows(conn, owner)?;
    let Some(tag) = all.iter().find(|t| t.id == id) else {
        return Ok(Err(TagRefusal::NotFound));
    };
    match tag.removed_at {
        None => return Ok(Ok(tag.clone())),
        Some(at) if at <= now - RECENTLY_REMOVED_SECONDS => return Ok(Err(TagRefusal::NotFound)),
        Some(_) => {}
    }
    if listed(&all) >= MAX_TAGS {
        return Ok(Err(TagRefusal::Full));
    }
    if let Some(r) = check_free(&all, &tag.name, Some(id)) {
        return Ok(Err(r));
    }
    bring_back(conn, owner, id, tag.color, now)
}

/// Whether `tag` is on the list or in Recently Removed at `now`: an entry
/// removed [`RECENTLY_REMOVED_SECONDS`] or more before `now` is hidden, as
/// if already deleted (it is, at the next create, adopt or Add The Five
/// Common Tags).
fn shown(tag: &TagEntry, now: i64) -> bool {
    tag.removed_at
        .is_none_or(|at| at > now - RECENTLY_REMOVED_SECONDS)
}

impl Store {
    /// `owner`'s listed tags by name (D21), then those removed less than
    /// [`RECENTLY_REMOVED_SECONDS`] before `now`, the latest removal first.
    /// Only reads (on any connection, never waiting for the writer): entries
    /// removed longer ago are left out here and deleted by the next create,
    /// adopt or Add The Five Common Tags, as the server's list reads too.
    pub(crate) fn tag_list(&self, owner: &OwnerId, now: i64) -> Result<Vec<TagEntry>> {
        let mut all = rows(&self.conn, owner)?;
        all.retain(|t| shown(t, now));
        all.sort_by(list_order);
        Ok(all)
    }

    /// `owner`'s tag `id`, listed or removed less than
    /// [`RECENTLY_REMOVED_SECONDS`] before `now`; `None` for any other id.
    pub(crate) fn tag_entry(&self, owner: &OwnerId, id: i64, now: i64) -> Result<Option<TagEntry>> {
        Ok(get(&self.conn, owner, id)?.filter(|t| shown(t, now)))
    }

    /// Creates a tag called `name` (already checked with
    /// [`crate::tags::check_tag_name`]) in `color`, or the colour fewest
    /// listed tags use. Its keyword is made from the name (D2). A removed
    /// tag of the same name comes back instead, with its old keyword, so mail
    /// that kept it shows it again.
    pub(crate) fn create_tag(
        &mut self,
        owner: &OwnerId,
        name: &str,
        color: Option<TagColor>,
        now: i64,
    ) -> Result<TagChange> {
        let tx = self.conn.write()?;
        let result = create(&tx, owner, name, color, now)?;
        tx.commit()?;
        Ok(result)
    }

    /// Adds `keyword` (on the owner's mail: the caller checked) to the list
    /// as `name` (D4). A removed tag with this keyword comes back instead.
    pub(crate) fn adopt_tag(
        &mut self,
        owner: &OwnerId,
        keyword: &Keyword,
        name: &str,
        color: Option<TagColor>,
        now: i64,
    ) -> Result<TagChange> {
        let tx = self.conn.write()?;
        let result = adopt(&tx, owner, keyword, name, color, now)?;
        tx.commit()?;
        Ok(result)
    }

    /// Adds the five common tags (D3) that are not listed yet, as far as the
    /// limits allow: one whose keyword or name is listed already is skipped;
    /// a removed one comes back. Returns how many were added.
    pub(crate) fn add_common_tags(&mut self, owner: &OwnerId, now: i64) -> Result<usize> {
        let tx = self.conn.write()?;
        let added = add_common(&tx, owner, now)?;
        tx.commit()?;
        Ok(added)
    }

    /// Renames listed tag `id` and/or changes its colour (D17; the keyword
    /// stays), in one statement: every check comes first, so either both
    /// change or neither does.
    pub(crate) fn change_tag(
        &mut self,
        owner: &OwnerId,
        id: i64,
        name: Option<&str>,
        color: Option<TagColor>,
        now: i64,
    ) -> Result<TagChange> {
        let tx = self.conn.write()?;
        let result = change(&tx, owner, id, name, color, now)?;
        tx.commit()?;
        Ok(result)
    }

    /// Removes listed tag `id` from the list (D16): marked removed, kept.
    pub(crate) fn remove_tag(&mut self, owner: &OwnerId, id: i64, now: i64) -> Result<TagChange> {
        let tx = self.conn.write()?;
        let result = remove(&tx, owner, id, now)?;
        tx.commit()?;
        Ok(result)
    }

    /// Puts tag `id`, removed less than [`RECENTLY_REMOVED_SECONDS`] before
    /// `now`, back on the list (D16), keeping its colour. A listed tag is
    /// answered as it is.
    pub(crate) fn restore_tag(&mut self, owner: &OwnerId, id: i64, now: i64) -> Result<TagChange> {
        let tx = self.conn.write()?;
        let result = restore(&tx, owner, id, now)?;
        tx.commit()?;
        Ok(result)
    }
}
