//! Saved searches (design/mockups/search.html D24): the owner's named
//! searches kept in the mail store (`store/saved_searches.rs`), words,
//! filters and scope only. Nothing here searches or connects: the screens
//! turn a saved search into an ordinary [`Scope::search`].
//!
//! Every name and query is checked here before it is stored (bounded
//! texts, no control characters, known presets, days as `YYYY-MM-DD`), and
//! the account and folders it names must be the owner's and visible to this
//! scope: another owner's id is "not found", exactly like one that does not
//! exist. The search itself checks them again when it runs.

use super::{contacts::unix_now, folder_not_found, Scope};
use crate::error::{Error, Result};
use crate::model::{
    AccountId, FolderId, SavedSearch, SavedSearchChange, SavedSearchQuery, SavedSearchScope,
    MAX_SAVED_SEARCH_NAME_CHARS, MAX_SAVED_SEARCH_QUERY_BYTES, SEARCH_MAX_FILTER_FOLDERS,
    SEARCH_MAX_KEYWORDS,
};

/// The date presets a saved search may keep.
pub(crate) const DATE_PRESETS: [&str; 3] = ["last7Days", "last30Days", "last12Months"];

/// `name` trimmed, if it is 1 to 60 characters without control characters.
pub(crate) fn check_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_SAVED_SEARCH_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(Error::InvalidAction {
            field: "name",
            reason: format!(
                "A saved search's name is 1 to {MAX_SAVED_SEARCH_NAME_CHARS} characters."
            ),
        });
    }
    Ok(name.to_owned())
}

fn invalid(field: &'static str, reason: &str) -> Error {
    Error::invalid_config(field, reason.to_owned())
}

/// `query` checked and tidied: texts trimmed and bounded (blank ones
/// dropped), ids that the scope does not use dropped, presets and days
/// known, lists bounded and without repeats, at most 4 KiB as JSON.
pub(crate) fn check_query(
    mut query: SavedSearchQuery,
    max_chars: usize,
    max_words: usize,
) -> Result<SavedSearchQuery> {
    let text_ok = |t: &str| t.chars().count() <= max_chars && !t.chars().any(char::is_control);
    query.text = String::from(query.text.trim());
    if !text_ok(&query.text) || query.text.split_whitespace().count() > max_words {
        return Err(invalid(
            "saved_search.text",
            "must be at most the search's characters and words",
        ));
    }
    for (value, field) in [
        (&mut query.from, "saved_search.from"),
        (&mut query.sent_to, "saved_search.sent_to"),
        (&mut query.subject, "saved_search.subject"),
    ] {
        let tidy = value
            .take()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        if let Some(t) = &tidy {
            if !text_ok(t) || t.split_whitespace().count() > max_words {
                return Err(invalid(
                    field,
                    "must be at most the search's characters and words",
                ));
            }
        }
        *value = tidy;
    }
    match query.scope {
        SavedSearchScope::AllAccounts => {
            query.account_id = None;
            query.folder_id = None;
        }
        SavedSearchScope::Account => {
            query.folder_id = None;
            if query.account_id.is_none() {
                return Err(invalid(
                    "saved_search.account_id",
                    "is needed for this scope",
                ));
            }
        }
        SavedSearchScope::Folder => {
            if query.folder_id.is_none() {
                return Err(invalid(
                    "saved_search.folder_id",
                    "is needed for this scope",
                ));
            }
        }
    }
    if let Some(preset) = &query.date_preset {
        if !DATE_PRESETS.contains(&preset.as_str()) {
            return Err(invalid("saved_search.date_preset", "is not a known preset"));
        }
        query.after = None;
        query.before = None;
    }
    let mut days = Vec::new();
    for (value, field) in [
        (&query.after, "saved_search.after"),
        (&query.before, "saved_search.before"),
    ] {
        if let Some(day) = value {
            let parsed = crate::search::parse_search_day(day)
                .ok_or_else(|| invalid(field, "must be a day, YYYY-MM-DD"))?;
            days.push(parsed);
        }
    }
    if let [after, before] = days[..] {
        if after > before {
            return Err(invalid("saved_search.after", "must not be after `before`"));
        }
    }
    let mut seen = std::collections::HashSet::new();
    query.tags.retain(|t| seen.insert(t.to_ascii_lowercase()));
    if query.tags.len() > SEARCH_MAX_KEYWORDS
        || query
            .tags
            .iter()
            .any(|t| t.is_empty() || t.len() > 255 || t.chars().any(char::is_control))
    {
        return Err(invalid(
            "saved_search.tags",
            "must be at most 100 keywords of 1 to 255 bytes",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    query.folders.retain(|f| seen.insert(*f));
    if query.folders.len() > SEARCH_MAX_FILTER_FOLDERS {
        return Err(invalid(
            "saved_search.folders",
            "must name at most 50 folders",
        ));
    }
    let json =
        serde_json::to_string(&query).map_err(|e| Error::Internal(format!("saved search: {e}")))?;
    if json.len() > MAX_SAVED_SEARCH_QUERY_BYTES {
        return Err(invalid("saved_search.query", "is too long"));
    }
    Ok(query)
}

impl Scope {
    /// The owner's saved searches: listed by name, then the removed ones
    /// (kept for Undo, never deleted).
    pub(crate) async fn saved_searches(&self) -> Result<Vec<SavedSearch>> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db().read(move |s| s.saved_searches(&owner, now)).await
    }

    /// `query` checked, with its account and folders the owner's and
    /// visible to this scope.
    async fn checked_query(&self, query: SavedSearchQuery) -> Result<SavedSearchQuery> {
        let limits = &self.inner().limits;
        let query = check_query(query, limits.max_search_chars, limits.max_search_words)?;
        if let Some(id) = query.account_id {
            self.account(AccountId(id)).await?;
        }
        let folders: Vec<FolderId> = query
            .folder_id
            .into_iter()
            .chain(query.folders.iter().copied())
            .map(FolderId)
            .collect();
        for id in folders {
            let owner = self.owner.clone();
            let folder = self
                .db()
                .read(move |s| s.folder(&owner, id))
                .await?
                .ok_or_else(|| folder_not_found(id))?;
            self.check_visible(folder.account_id, folder_not_found(id))
                .await?;
            if query.scope == SavedSearchScope::Folder
                && Some(folder.id.0) == query.folder_id
                && query.account_id.is_some_and(|a| a != folder.account_id.0)
            {
                return Err(folder_not_found(id));
            }
        }
        Ok(query)
    }

    /// Saves a search as `name`.
    pub(crate) async fn create_saved_search(
        &self,
        name: String,
        query: SavedSearchQuery,
    ) -> Result<SavedSearchChange> {
        let name = check_name(&name)?;
        let query = self.checked_query(query).await?;
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.create_saved_search(&owner, &name, &query, now))
            .await
    }

    /// Renames saved search `id` and/or replaces its query.
    pub(crate) async fn change_saved_search(
        &self,
        id: i64,
        name: Option<String>,
        query: Option<SavedSearchQuery>,
    ) -> Result<SavedSearchChange> {
        let name = name.as_deref().map(check_name).transpose()?;
        let query = match query {
            Some(q) => Some(self.checked_query(q).await?),
            None => None,
        };
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.change_saved_search(&owner, id, name.as_deref(), query.as_ref(), now))
            .await
    }

    /// Removes saved search `id` (kept for Undo, never deleted).
    pub(crate) async fn remove_saved_search(&self, id: i64) -> Result<SavedSearchChange> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.remove_saved_search(&owner, id, now))
            .await
    }

    /// Puts saved search `id` back (Undo).
    pub(crate) async fn restore_saved_search(&self, id: i64) -> Result<SavedSearchChange> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.restore_saved_search(&owner, id, now))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q() -> SavedSearchQuery {
        SavedSearchQuery {
            text: "invoice".into(),
            ..SavedSearchQuery::default()
        }
    }

    #[test]
    fn names_are_bounded() {
        assert_eq!(check_name("  Bank  ").unwrap(), "Bank");
        assert!(check_name("   ").is_err());
        assert!(check_name(&"n".repeat(61)).is_err());
        assert!(check_name("a\nb").is_err());
        assert_eq!(check_name(&"é".repeat(60)).unwrap().chars().count(), 60);
    }

    #[test]
    fn queries_are_checked_and_tidied() {
        let ok = |query: SavedSearchQuery| check_query(query, 200, 10);
        let tidy = ok(SavedSearchQuery {
            from: Some("  ".into()),
            sent_to: Some(" lee ".into()),
            account_id: Some(4),
            folders: vec![1, 1, 2],
            tags: vec!["Work".into(), "work".into()],
            date_preset: Some("last7Days".into()),
            after: Some("2026-01-01".into()),
            ..q()
        })
        .unwrap();
        assert_eq!(tidy.from, None);
        assert_eq!(tidy.sent_to.as_deref(), Some("lee"));
        assert_eq!(tidy.account_id, None, "all accounts names none");
        assert_eq!(tidy.folders, [1, 2]);
        assert_eq!(tidy.tags, ["Work"]);
        assert_eq!(tidy.after, None, "a preset replaces the days");
        for bad in [
            SavedSearchQuery {
                text: "x".repeat(201),
                ..q()
            },
            SavedSearchQuery {
                subject: Some("a\u{7}".into()),
                ..q()
            },
            SavedSearchQuery {
                scope: SavedSearchScope::Account,
                ..q()
            },
            SavedSearchQuery {
                scope: SavedSearchScope::Folder,
                ..q()
            },
            SavedSearchQuery {
                date_preset: Some("forever".into()),
                ..q()
            },
            SavedSearchQuery {
                after: Some("2026-1-1".into()),
                ..q()
            },
            SavedSearchQuery {
                after: Some("2026-02-01".into()),
                before: Some("2026-01-01".into()),
                ..q()
            },
            SavedSearchQuery {
                tags: (0..101).map(|i| format!("t{i}")).collect(),
                ..q()
            },
            SavedSearchQuery {
                folders: (0..51).collect(),
                ..q()
            },
            SavedSearchQuery {
                tags: (0..60).map(|i| format!("{i}{}", "t".repeat(80))).collect(),
                ..q()
            },
        ] {
            assert!(ok(bad.clone()).is_err(), "{bad:?}");
        }
    }
}
