//! Each person's tags on mail (design/mockups/tags.html): table `mail_tags`
//! (see [`crate::store_pg_schema::MAIL_TAGS`]).
//!
//! The tag itself lives on the mail as an IMAP keyword (D1); a row keeps the
//! name, the colour and that keyword, which is made once when the tag is
//! created and never changes (D2). Every function works on the rows of one
//! person (`user`) only, and every change runs inside the caller's
//! [`super::write_tx`], so the limit of [`MAX_TAGS`] listed tags holds.
//!
//! Removing a tag from the list sets `removed_at`; it can be restored for
//! [`RECENTLY_REMOVED_SECONDS`] (D16). Within that time, creating a tag of the
//! same name again brings that row back. Once it was removed more than 30
//! days ago, its row is deleted ([`delete_old_removed`]: by the server's
//! housekeeping every minute, and for the person before each create or
//! adopt). That is the owner's one narrow exception to "nothing is deleted":
//! only the list entry (name, colour, keyword) goes; the mail is never
//! touched and keeps the keyword.

use std::collections::HashSet;

use anyhow::Result;
use wemailit_core::tags::{
    Keyword, TagColor, COMMON_TAGS, MAX_TAGS, MAX_TAG_ROWS, RECENTLY_REMOVED_SECONDS,
};
use wemailit_sql::{params, Conn, OptionalExt};

/// One tag of the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// Public id (what the web app sends, D22).
    pub public_id: String,
    /// The name (1 to 40 characters).
    pub name: String,
    /// The colour.
    pub color: TagColor,
    /// The fixed IMAP keyword.
    pub keyword: String,
    /// When it was removed from the list (`None` while listed).
    pub removed_at: Option<i64>,
}

/// Why a change to the list was not made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagRefusal {
    /// The list holds [`MAX_TAGS`] tags already.
    Full,
    /// Another listed tag has this name (ignoring case): its name as listed.
    NameTaken(String),
    /// No such tag of the person (or, for Restore, removed too long ago).
    NotFound,
    /// The keyword is a tag of the list already.
    AlreadyListed,
    /// A new row would pass [`MAX_TAG_ROWS`] (removed tags count too), or no
    /// free keyword could be made for the name.
    TooManyRows,
}

/// The tag list of one person, in one transaction: the only way the API
/// reaches `mail_tags`. Built by [`crate::api::mail::MailAccess`] from the
/// signed-in person's own id, so a handler never names a person.
pub struct OwnTags<'a> {
    conn: &'a Conn,
    user: i64,
    now: i64,
}

/// What a change to the list gives: the tag, or why it was not made.
pub type TagChange = std::result::Result<Tag, TagRefusal>;

impl<'a> OwnTags<'a> {
    /// The list of `user` on `conn` (inside [`super::write_tx`] for changes).
    pub(crate) fn new(conn: &'a Conn, user: i64, now: i64) -> Self {
        Self { conn, user, now }
    }

    /// See [`list`].
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn list(&self) -> Result<Vec<Tag>> {
        list(self.conn, self.user, self.now)
    }

    /// See [`get`].
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn get(&self, public_id: &str) -> Result<Option<Tag>> {
        get(self.conn, self.user, public_id)
    }

    /// See [`create`].
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn create(&self, name: &str, color: Option<TagColor>) -> Result<TagChange> {
        create(self.conn, self.user, name, color, self.now)
    }

    /// See [`adopt`].
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn adopt(
        &self,
        keyword: &Keyword,
        name: &str,
        color: Option<TagColor>,
    ) -> Result<TagChange> {
        adopt(self.conn, self.user, keyword, name, color, self.now)
    }

    /// See [`add_common`].
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn add_common(&self) -> Result<usize> {
        add_common(self.conn, self.user, self.now)
    }

    /// See [`change`].
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn change(
        &self,
        public_id: &str,
        name: Option<&str>,
        color: Option<TagColor>,
    ) -> Result<TagChange> {
        change(self.conn, self.user, public_id, name, color, self.now)
    }

    /// See [`remove`].
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn remove(&self, public_id: &str) -> Result<TagChange> {
        remove(self.conn, self.user, public_id, self.now)
    }

    /// See [`restore`].
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn restore(&self, public_id: &str) -> Result<TagChange> {
        restore(self.conn, self.user, public_id, self.now)
    }
}

const COLUMNS: &str = "public_id, name, color, keyword, removed_at";

fn row(r: &wemailit_sql::Row<'_>) -> wemailit_sql::Result<Tag> {
    let color: String = r.get(2)?;
    Ok(Tag {
        public_id: r.get(0)?,
        name: r.get(1)?,
        // The table's check allows only these names.
        color: TagColor::parse(&color).unwrap_or(TagColor::Grey),
        keyword: r.get(3)?,
        removed_at: r.get(4)?,
    })
}

/// The person's listed tags by name (D21), then those removed less than
/// [`RECENTLY_REMOVED_SECONDS`] ago, newest removal first.
///
/// # Errors
///
/// Database errors.
fn list(conn: &Conn, user: i64, now: i64) -> Result<Vec<Tag>> {
    Ok(conn.query_map(
        &format!(
            "SELECT {COLUMNS} FROM mail_tags
              WHERE user_id = ?1 AND (removed_at IS NULL OR removed_at > ?2)
              ORDER BY removed_at IS NOT NULL, removed_at DESC, lower(name), id"
        ),
        params![user, now - RECENTLY_REMOVED_SECONDS],
        row,
    )?)
}

/// One tag of the person, listed or removed (any time ago).
///
/// # Errors
///
/// Database errors.
fn get(conn: &Conn, user: i64, public_id: &str) -> Result<Option<Tag>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM mail_tags WHERE user_id = ?1 AND public_id = ?2"),
            params![user, public_id],
            row,
        )
        .optional()?)
}

/// Every keyword of the person's rows, listed or not (taken for a new tag),
/// in lower case (keywords are compared without case).
fn keywords(conn: &Conn, user: i64) -> Result<HashSet<String>> {
    let rows: Vec<String> = conn.query_map(
        "SELECT lower(keyword) FROM mail_tags WHERE user_id = ?1",
        params![user],
        |r| r.get(0),
    )?;
    Ok(rows.into_iter().collect())
}

/// The most rows one [`delete_old_removed`] call deletes.
pub const MAX_DELETED_PER_RUN: i64 = 500;

/// Deletes list entries removed **more than** [`RECENTLY_REMOVED_SECONDS`]
/// ago (the owner's decision: a removed tag's entry goes 30 days after it was
/// removed). Only `mail_tags` rows with `removed_at` set and older than that
/// are touched, never a listed tag; the mail is never touched and keeps its
/// keyword, which can then show under Found In Your Mail again and be used
/// by a new tag. `user` limits it to one person (the lazy run before a
/// create); `None` is the housekeeping sweep over everyone. At most
/// [`MAX_DELETED_PER_RUN`] rows a call, oldest removal first. Returns how
/// many were deleted.
///
/// # Errors
///
/// Database errors.
pub fn delete_old_removed(conn: &Conn, now: i64, user: Option<i64>) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM mail_tags WHERE id IN (
           SELECT id FROM mail_tags
            WHERE removed_at IS NOT NULL AND removed_at < ?1
              AND (CAST(?2 AS BIGINT) IS NULL OR user_id = CAST(?2 AS BIGINT))
            ORDER BY removed_at, id
            LIMIT ?3)",
        params![now - RECENTLY_REMOVED_SECONDS, user, MAX_DELETED_PER_RUN],
    )?)
}

/// Every row of the person, listed or removed (any time ago): what
/// [`MAX_TAG_ROWS`] limits. Rows that are not kept any more (should old
/// removed rows ever be cleared) simply stop counting.
fn row_count(conn: &Conn, user: i64) -> Result<usize> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM mail_tags WHERE user_id = ?1",
        params![user],
        |r| r.get(0),
    )?;
    Ok(usize::try_from(n).unwrap_or(usize::MAX))
}

fn listed_count(conn: &Conn, user: i64) -> Result<usize> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM mail_tags WHERE user_id = ?1 AND removed_at IS NULL",
        params![user],
        |r| r.get(0),
    )?;
    Ok(usize::try_from(n).unwrap_or(usize::MAX))
}

fn listed_colors(conn: &Conn, user: i64) -> Result<Vec<TagColor>> {
    let names: Vec<String> = conn.query_map(
        "SELECT color FROM mail_tags WHERE user_id = ?1 AND removed_at IS NULL",
        params![user],
        |r| r.get(0),
    )?;
    Ok(names.iter().filter_map(|c| TagColor::parse(c)).collect())
}

/// The name of a listed tag other than `except` that has this name (ignoring
/// case), as it is spelled on the list.
fn taken_name(conn: &Conn, user: i64, name: &str, except: Option<&str>) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT name FROM mail_tags
              WHERE user_id = ?1 AND removed_at IS NULL AND lower(name) = lower(?2)
                AND public_id IS DISTINCT FROM ?3
              LIMIT 1",
            params![user, name, except],
            |r| r.get(0),
        )
        .optional()?)
}

/// [`TagRefusal::NameTaken`] when a listed tag other than `except` has the
/// name.
fn check_free(
    conn: &Conn,
    user: i64,
    name: &str,
    except: Option<&str>,
) -> Result<std::result::Result<(), TagRefusal>> {
    Ok(match taken_name(conn, user, name, except)? {
        Some(existing) => Err(TagRefusal::NameTaken(existing)),
        None => Ok(()),
    })
}

fn by_keyword(conn: &Conn, user: i64, keyword: &str) -> Result<Option<Tag>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM mail_tags WHERE user_id = ?1 AND lower(keyword) = lower(?2)"
            ),
            params![user, keyword],
            row,
        )
        .optional()?)
}

/// A removed row with this name (ignoring case), the most recently removed.
fn removed_by_name(conn: &Conn, user: i64, name: &str) -> Result<Option<Tag>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM mail_tags
                  WHERE user_id = ?1 AND removed_at IS NOT NULL AND lower(name) = lower(?2)
                  ORDER BY removed_at DESC, id DESC LIMIT 1"
            ),
            params![user, name],
            row,
        )
        .optional()?)
}

fn bring_back(conn: &Conn, user: i64, public_id: &str, color: TagColor, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE mail_tags SET removed_at = NULL, color = ?3, updated_at = ?4
          WHERE user_id = ?1 AND public_id = ?2",
        params![user, public_id, color.as_str(), now],
    )?;
    Ok(())
}

fn insert(
    conn: &Conn,
    user: i64,
    name: &str,
    color: TagColor,
    keyword: &Keyword,
    now: i64,
) -> Result<Tag> {
    let public_id = crate::api::admin::new_public_id()?;
    conn.execute(
        "INSERT INTO mail_tags (public_id, user_id, name, color, keyword, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        params![public_id, user, name, color.as_str(), keyword.as_str(), now],
    )?;
    Ok(Tag {
        public_id,
        name: name.to_owned(),
        color,
        keyword: keyword.as_str().to_owned(),
        removed_at: None,
    })
}

/// Creates a tag called `name` (already checked with
/// [`wemailit_core::tags::check_tag_name`]) in `color`, or the colour fewest
/// listed tags use. Its keyword is made from the name (D2). A removed tag of
/// the same name comes back instead, with its old keyword, so mail that kept
/// it shows it again.
///
/// # Errors
///
/// Database errors.
fn create(
    conn: &Conn,
    user: i64,
    name: &str,
    color: Option<TagColor>,
    now: i64,
) -> Result<std::result::Result<Tag, TagRefusal>> {
    // Entries removed over 30 days ago go first, so their keywords are free
    // and they do not count towards MAX_TAG_ROWS.
    delete_old_removed(conn, now, Some(user))?;
    if listed_count(conn, user)? >= MAX_TAGS {
        return Ok(Err(TagRefusal::Full));
    }
    if let Err(r) = check_free(conn, user, name, None)? {
        return Ok(Err(r));
    }
    let color = match color {
        Some(c) => c,
        None => TagColor::next(&listed_colors(conn, user)?),
    };
    if let Some(old) = removed_by_name(conn, user, name)? {
        bring_back(conn, user, &old.public_id, color, now)?;
        return Ok(get(conn, user, &old.public_id)?.ok_or(TagRefusal::NotFound));
    }
    if row_count(conn, user)? >= MAX_TAG_ROWS {
        return Ok(Err(TagRefusal::TooManyRows));
    }
    let taken = keywords(conn, user)?;
    let Some(keyword) = Keyword::for_name(name, |k| taken.contains(&k.to_ascii_lowercase())) else {
        return Ok(Err(TagRefusal::TooManyRows));
    };
    Ok(Ok(insert(conn, user, name, color, &keyword, now)?))
}

/// Adds a keyword found in the person's mail to the list (D4), named with
/// [`wemailit_core::tags::name_for_keyword`] or `name`. A removed tag with
/// this keyword comes back instead. The caller has checked that the keyword
/// is in the person's own mail.
///
/// # Errors
///
/// Database errors.
fn adopt(
    conn: &Conn,
    user: i64,
    keyword: &Keyword,
    name: &str,
    color: Option<TagColor>,
    now: i64,
) -> Result<std::result::Result<Tag, TagRefusal>> {
    delete_old_removed(conn, now, Some(user))?;
    let existing = by_keyword(conn, user, keyword.as_str())?;
    if existing.as_ref().is_some_and(|t| t.removed_at.is_none()) {
        return Ok(Err(TagRefusal::AlreadyListed));
    }
    if listed_count(conn, user)? >= MAX_TAGS {
        return Ok(Err(TagRefusal::Full));
    }
    let color = match color {
        Some(c) => c,
        None => TagColor::next(&listed_colors(conn, user)?),
    };
    if let Some(old) = existing {
        if let Err(r) = check_free(conn, user, &old.name, None)? {
            return Ok(Err(r));
        }
        bring_back(conn, user, &old.public_id, color, now)?;
        return Ok(get(conn, user, &old.public_id)?.ok_or(TagRefusal::NotFound));
    }
    if let Err(r) = check_free(conn, user, name, None)? {
        return Ok(Err(r));
    }
    if row_count(conn, user)? >= MAX_TAG_ROWS {
        return Ok(Err(TagRefusal::TooManyRows));
    }
    Ok(Ok(insert(conn, user, name, color, keyword, now)?))
}

/// Adds the five common tags (D3) that are not listed yet, as far as the
/// limit allows: one whose keyword or name is listed already is skipped; a
/// removed one comes back. Returns how many were added.
///
/// # Errors
///
/// Database errors.
fn add_common(conn: &Conn, user: i64, now: i64) -> Result<usize> {
    let mut added = 0;
    for common in COMMON_TAGS {
        if listed_count(conn, user)? >= MAX_TAGS {
            break;
        }
        let existing = by_keyword(conn, user, common.keyword)?;
        if existing.as_ref().is_some_and(|t| t.removed_at.is_none()) {
            continue;
        }
        if let Some(old) = existing {
            if taken_name(conn, user, &old.name, None)?.is_some() {
                continue;
            }
            bring_back(conn, user, &old.public_id, common.color, now)?;
        } else {
            if taken_name(conn, user, common.name, None)?.is_some()
                || row_count(conn, user)? >= MAX_TAG_ROWS
            {
                continue;
            }
            let keyword = Keyword::new(common.keyword)?;
            insert(conn, user, common.name, common.color, &keyword, now)?;
        }
        added += 1;
    }
    Ok(added)
}

/// Renames a listed tag and/or changes its colour (D17; the keyword stays),
/// in one statement: every check comes first, so either both change or
/// neither does (security review N2).
///
/// # Errors
///
/// Database errors.
fn change(
    conn: &Conn,
    user: i64,
    public_id: &str,
    name: Option<&str>,
    color: Option<TagColor>,
    now: i64,
) -> Result<std::result::Result<Tag, TagRefusal>> {
    let Some(tag) = get(conn, user, public_id)?.filter(|t| t.removed_at.is_none()) else {
        return Ok(Err(TagRefusal::NotFound));
    };
    if let Some(name) = name {
        if let Err(r) = check_free(conn, user, name, Some(public_id))? {
            return Ok(Err(r));
        }
    }
    let name = name.unwrap_or(&tag.name);
    let color = color.unwrap_or(tag.color);
    let n = conn.execute(
        "UPDATE mail_tags SET name = ?3, color = ?4, updated_at = ?5
          WHERE user_id = ?1 AND public_id = ?2 AND removed_at IS NULL",
        params![user, public_id, name, color.as_str(), now],
    )?;
    if n == 0 {
        return Ok(Err(TagRefusal::NotFound));
    }
    Ok(get(conn, user, public_id)?.ok_or(TagRefusal::NotFound))
}

/// Removes a listed tag from the list (D16): marked removed, kept.
///
/// # Errors
///
/// Database errors.
fn remove(
    conn: &Conn,
    user: i64,
    public_id: &str,
    now: i64,
) -> Result<std::result::Result<Tag, TagRefusal>> {
    let n = conn.execute(
        "UPDATE mail_tags SET removed_at = ?3, updated_at = ?3
          WHERE user_id = ?1 AND public_id = ?2 AND removed_at IS NULL",
        params![user, public_id, now],
    )?;
    if n == 0 {
        return Ok(Err(TagRefusal::NotFound));
    }
    Ok(get(conn, user, public_id)?.ok_or(TagRefusal::NotFound))
}

/// Puts a tag removed less than [`RECENTLY_REMOVED_SECONDS`] ago back on
/// the list (D16), keeping its colour.
///
/// # Errors
///
/// Database errors.
fn restore(
    conn: &Conn,
    user: i64,
    public_id: &str,
    now: i64,
) -> Result<std::result::Result<Tag, TagRefusal>> {
    let Some(tag) = get(conn, user, public_id)? else {
        return Ok(Err(TagRefusal::NotFound));
    };
    match tag.removed_at {
        None => return Ok(Ok(tag)),
        Some(at) if at <= now - RECENTLY_REMOVED_SECONDS => return Ok(Err(TagRefusal::NotFound)),
        Some(_) => {}
    }
    if listed_count(conn, user)? >= MAX_TAGS {
        return Ok(Err(TagRefusal::Full));
    }
    if let Err(r) = check_free(conn, user, &tag.name, Some(public_id))? {
        return Ok(Err(r));
    }
    bring_back(conn, user, public_id, tag.color, now)?;
    Ok(get(conn, user, public_id)?.ok_or(TagRefusal::NotFound))
}
