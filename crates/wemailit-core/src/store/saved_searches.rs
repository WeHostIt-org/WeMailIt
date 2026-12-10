//! Saved searches (`saved_searches`, migration 34; design/mockups/
//! search.html D24): a person's named searches, words, filters and scope
//! only (never results or counts, so nothing runs in the background).
//!
//! Every function reads and writes the rows of one owner only (`owner` in
//! every statement), and every change runs in one write transaction, so the
//! limits hold: at most [`MAX_SAVED_SEARCHES`] listed and
//! [`MAX_SAVED_SEARCH_ROWS`] rows with the removed ones.
//!
//! Removing one sets `removed_at`; Undo (restore) clears it at any time.
//! A removed row is never deleted: the mockup states no rule for a
//! permanent delete, so removal stays recoverable. No mail is named or
//! touched.

use wemailit_sql::{params, Conn, OptionalExt};

use super::Store;
use crate::error::{Error, Result};
use crate::model::{
    SavedSearch, SavedSearchChange, SavedSearchQuery, SavedSearchRefusal, MAX_SAVED_SEARCHES,
    MAX_SAVED_SEARCH_ROWS,
};
use crate::owner::OwnerId;

const COLUMNS: &str = "id, name, query_json, created_at, updated_at, removed_at";

fn row(r: &wemailit_sql::Row<'_>) -> wemailit_sql::Result<(SavedSearch, bool)> {
    let json: String = r.get(2)?;
    // Only checked queries are written; a row that does not read (written
    // by something else) is listed with no conditions rather than failing
    // the whole list.
    let parsed = serde_json::from_str::<SavedSearchQuery>(&json);
    let ok = parsed.is_ok();
    Ok((
        SavedSearch {
            id: r.get(0)?,
            name: r.get(1)?,
            query: parsed.unwrap_or_default(),
            created_at: r.get(3)?,
            updated_at: r.get(4)?,
            removed_at: r.get(5)?,
        },
        ok,
    ))
}

/// Every row of `owner`, in id order.
fn rows(conn: &Conn, owner: &OwnerId) -> Result<Vec<SavedSearch>> {
    let all: Vec<(SavedSearch, bool)> = conn.query_map(
        &format!("SELECT {COLUMNS} FROM saved_searches WHERE owner = ?1 ORDER BY id"),
        params![owner.as_str()],
        row,
    )?;
    Ok(all.into_iter().map(|(s, _)| s).collect())
}

fn get(conn: &Conn, owner: &OwnerId, id: i64) -> Result<Option<SavedSearch>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM saved_searches WHERE owner = ?1 AND id = ?2"),
            params![owner.as_str(), id],
            row,
        )
        .optional()?
        .map(|(s, _)| s))
}

fn listed(rows: &[SavedSearch]) -> usize {
    rows.iter().filter(|s| s.removed_at.is_none()).count()
}

fn changed(conn: &Conn, owner: &OwnerId, id: i64) -> Result<SavedSearchChange> {
    Ok(get(conn, owner, id)?.ok_or(SavedSearchRefusal::NotFound))
}

fn query_json(query: &SavedSearchQuery) -> Result<String> {
    serde_json::to_string(query).map_err(|e| Error::Internal(format!("saved search: {e}")))
}

impl Store {
    /// `owner`'s listed saved searches by name (ASCII case ignored), then
    /// the removed ones, the latest removal first. Only reads (`_now` is
    /// kept for the callers' symmetry with the changes).
    pub(crate) fn saved_searches(&self, owner: &OwnerId, _now: i64) -> Result<Vec<SavedSearch>> {
        let mut all = rows(&self.conn, owner)?;
        all.sort_by(|a, b| match (a.removed_at, b.removed_at) {
            (None, None) => a
                .name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.id.cmp(&b.id)),
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (Some(x), Some(y)) => y.cmp(&x).then(b.id.cmp(&a.id)),
        });
        Ok(all)
    }

    /// Saves a search as `name` (both checked by the caller).
    pub(crate) fn create_saved_search(
        &mut self,
        owner: &OwnerId,
        name: &str,
        query: &SavedSearchQuery,
        now: i64,
    ) -> Result<SavedSearchChange> {
        let json = query_json(query)?;
        let tx = self.conn.write()?;
        let all = rows(&tx, owner)?;
        if listed(&all) >= MAX_SAVED_SEARCHES {
            return Ok(Err(SavedSearchRefusal::Full));
        }
        if all.len() >= MAX_SAVED_SEARCH_ROWS {
            return Ok(Err(SavedSearchRefusal::TooManyRows));
        }
        let id: i64 = tx.query_row(
            "INSERT INTO saved_searches (owner, name, query_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4) RETURNING id",
            params![owner.as_str(), name, json, now],
            |r| r.get(0),
        )?;
        let result = changed(&tx, owner, id)?;
        tx.commit()?;
        Ok(result)
    }

    /// Renames listed saved search `id` and/or replaces what it searches
    /// for (both checked by the caller).
    pub(crate) fn change_saved_search(
        &mut self,
        owner: &OwnerId,
        id: i64,
        name: Option<&str>,
        query: Option<&SavedSearchQuery>,
        now: i64,
    ) -> Result<SavedSearchChange> {
        let json = query.map(query_json).transpose()?;
        let tx = self.conn.write()?;
        let Some(old) = get(&tx, owner, id)?.filter(|s| s.removed_at.is_none()) else {
            return Ok(Err(SavedSearchRefusal::NotFound));
        };
        let json = match json {
            Some(json) => json,
            None => query_json(&old.query)?,
        };
        tx.execute(
            "UPDATE saved_searches SET name = ?3, query_json = ?4, updated_at = ?5
              WHERE owner = ?1 AND id = ?2 AND removed_at IS NULL",
            params![owner.as_str(), id, name.unwrap_or(&old.name), json, now],
        )?;
        let result = changed(&tx, owner, id)?;
        tx.commit()?;
        Ok(result)
    }

    /// Removes listed saved search `id` (kept for Undo, never deleted).
    pub(crate) fn remove_saved_search(
        &mut self,
        owner: &OwnerId,
        id: i64,
        now: i64,
    ) -> Result<SavedSearchChange> {
        let tx = self.conn.write()?;
        let n = tx.execute(
            "UPDATE saved_searches SET removed_at = ?3, updated_at = ?3
              WHERE owner = ?1 AND id = ?2 AND removed_at IS NULL",
            params![owner.as_str(), id, now],
        )?;
        let result = if n == 0 {
            Err(SavedSearchRefusal::NotFound)
        } else {
            changed(&tx, owner, id)?
        };
        tx.commit()?;
        Ok(result)
    }

    /// Puts removed saved search `id` back on the list (Undo), whenever it
    /// was removed.
    pub(crate) fn restore_saved_search(
        &mut self,
        owner: &OwnerId,
        id: i64,
        now: i64,
    ) -> Result<SavedSearchChange> {
        let tx = self.conn.write()?;
        let all = rows(&tx, owner)?;
        let Some(found) = all.iter().find(|s| s.id == id) else {
            return Ok(Err(SavedSearchRefusal::NotFound));
        };
        if found.removed_at.is_none() {
            return Ok(Ok(found.clone()));
        }
        if listed(&all) >= MAX_SAVED_SEARCHES {
            return Ok(Err(SavedSearchRefusal::Full));
        }
        tx.execute(
            "UPDATE saved_searches SET removed_at = NULL, updated_at = ?3
              WHERE owner = ?1 AND id = ?2",
            params![owner.as_str(), id, now],
        )?;
        let result = changed(&tx, owner, id)?;
        tx.commit()?;
        Ok(result)
    }
}
