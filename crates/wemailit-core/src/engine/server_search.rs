//! Searching on the mail server
//! ([`OwnerHandle::search_server`](crate::OwnerHandle::search_server)): one
//! account's folder, or its folders, searched with IMAP `UID SEARCH`, for mail
//! that is not (or not yet) downloaded. Engine only: no route or screen uses
//! it yet.
//!
//! How it runs:
//!
//! 1. The query is checked before anything is contacted: the text's length
//!    and words ([`EngineLimits::max_search_chars`] and
//!    [`EngineLimits::max_search_words`], as the local search), no control
//!    characters, at least one condition. The words reach IMAP only as quoted
//!    strings or literals ([`crate::imap::search`]).
//! 2. The account is opened like every operation ([`Access::Shared`]: another
//!    person's account, or one a restricted handle does not see, is "not
//!    found"; removing the account ends the search). A named folder must be
//!    this account's. Without one, every folder that can hold messages except
//!    Junk, Trash (unless asked) and the virtual All Mail and Flagged, at most
//!    [`SERVER_SEARCH_FOLDERS`]; the rest are reported as not searched.
//! 3. One search per person at a time (a second is `busy`); the connection
//!    is one of the person's connections ([`EngineLimits::max_connections_per_owner`]),
//!    so searches never pass the engine's connection limits.
//! 4. One connection, folder after folder: `EXAMINE` (read-only, nothing is
//!    marked read), `UID SEARCH`, then `UID FETCH (UID FLAGS INTERNALDATE)` of
//!    the newest matches only (at most the number of hits asked for per
//!    folder; the answer is read keeping only those, [`crate::imap::search::Newest`]).
//!    Each folder has [`SERVER_SEARCH_FOLDER_TIME`], the whole search
//!    [`SERVER_SEARCH_TIME`] (login included). A folder that runs out of time
//!    or breaks the connection ends the search there; one the server refuses
//!    is skipped.
//! 5. The matches of all folders are put in order (newest received first) and
//!    cut to the number asked for. Hits whose folder is downloaded with the
//!    same `UIDVALIDITY` are named by their local message and conversation;
//!    for the others the envelope, structure and first text bytes are fetched
//!    (the items a sync fetches, with `BODY.PEEK`), within the same time,
//!    and **nothing is stored**: the folder's next sync stores them as usual.
//!
//! Errors: when no folder could be searched the call fails plainly (`timeout`,
//! `refused` for a refusal or a server that cannot search the text,
//! connection and sign-in errors as for a sync); otherwise the results say
//! per folder how it went ([`ServerFolderOutcome`]) and whether they are
//! complete. The search text is never logged; refusals keep the response
//! code only, never the server's words.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use tokio::time::Instant;

use super::calendar_subscribe::Turn;
use super::{blocking, folder_not_found, Access, Inner, Scope};
use crate::error::{Error, Result};
use crate::imap::search::{ImapDate, ProgramProblem, SearchAnswer, SearchProgram, TextKey};
use crate::imap::session::{uid_batches, uid_set, Session, MAX_UID_SET_LEN};
use crate::mime::parse_internal_date;
use crate::model::{
    Account, Folder, FolderRole, MessageFlags, MessageSummary, ServerFolderOutcome, ServerSearch,
    ServerSearchField, ServerSearchFolder, ServerSearchHit, ServerSearchResults,
};
use crate::owner::OwnerId;
use crate::store::NewMessage;
use crate::sync::{new_message_items, to_new_message};

#[cfg(doc)]
use super::EngineLimits;

/// Hits returned when a [`ServerSearch`] asks for 0.
pub const SERVER_SEARCH_DEFAULT_RESULTS: u32 = 50;
/// Most hits one server search returns.
pub const SERVER_SEARCH_MAX_RESULTS: u32 = 100;
/// Most folders one server search covers; the others are reported as not
/// searched.
pub const SERVER_SEARCH_FOLDERS: usize = 25;
/// Time for one folder (open, search, read the newest matches).
pub const SERVER_SEARCH_FOLDER_TIME: Duration = Duration::from_secs(20);
/// Time for the whole search, sign-in and details included.
pub const SERVER_SEARCH_TIME: Duration = Duration::from_secs(60);
/// Time given to a polite `LOGOUT` at the end.
const LOGOUT_TIME: Duration = Duration::from_secs(2);

const BUSY: &str = "A search on the mail server is running already. Try again in a moment";
const CANNOT_SEARCH_TEXT: &str = "The mail server cannot search for this text. Try other words.";
const REFUSED: &str = "The mail server refused the search.";

/// The bounds of one server search ([`Scope::search_server_within`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ServerSearchCaps {
    pub folders: usize,
    pub folder_time: Duration,
    pub total_time: Duration,
}

impl Default for ServerSearchCaps {
    fn default() -> Self {
        Self {
            folders: SERVER_SEARCH_FOLDERS,
            folder_time: SERVER_SEARCH_FOLDER_TIME,
            total_time: SERVER_SEARCH_TIME,
        }
    }
}

fn server_search_turns(inner: &Inner) -> &Mutex<HashSet<OwnerId>> {
    &inner.server_search_turns
}

fn timed_out() -> Error {
    Error::Timeout("searching on the mail server")
}

/// The time left until `deadline`, at most `most`.
fn step(deadline: Instant, most: Duration) -> Duration {
    deadline.saturating_duration_since(Instant::now()).min(most)
}

fn date(value: Option<jiff::civil::Date>, field: &'static str) -> Result<Option<ImapDate>> {
    value
        .map(|d| {
            ImapDate::new(d.year(), d.month(), d.day())
                .ok_or_else(|| Error::invalid_config(field, "must be a day between 1900 and 9999"))
        })
        .transpose()
}

/// Checks the query and makes its search program. Nothing is contacted.
fn program(query: &ServerSearch, max_chars: usize, max_words: usize) -> Result<SearchProgram> {
    if query.text.chars().count() > max_chars {
        return Err(Error::invalid_config(
            "search.text",
            format!("must be at most {max_chars} characters"),
        ));
    }
    let words: Vec<String> = query.text.split_whitespace().map(str::to_owned).collect();
    if words.len() > max_words {
        return Err(Error::invalid_config(
            "search.text",
            format!("must have at most {max_words} words"),
        ));
    }
    let key = match query.field {
        ServerSearchField::All => TextKey::Text,
        ServerSearchField::Subject => TextKey::Subject,
        ServerSearchField::From => TextKey::From,
        ServerSearchField::To => TextKey::To,
        ServerSearchField::Body => TextKey::Body,
    };
    let since = date(query.since, "search.since")?;
    let before = date(query.before, "search.before")?;
    // Control characters are checked on the whole text: `split_whitespace`
    // already takes CR, LF and tabs apart, which must still be refused.
    if query.text.chars().any(char::is_control) {
        return Err(Error::invalid_config(
            "search.text",
            "must not contain control characters",
        ));
    }
    SearchProgram::new(key, words, since, before, query.unread, query.flagged).map_err(|p| {
        Error::invalid_config(
            "search.text",
            match p {
                ProgramProblem::ControlCharacter => "must not contain control characters",
                ProgramProblem::Empty => "must not be empty without another condition",
            },
        )
    })
}

/// What one folder's search found: its `UIDVALIDITY`, how many matched, and
/// the newest matches with when they were received and their flags.
struct FolderFound {
    uidvalidity: u32,
    matched: u64,
    hits: Vec<(u32, Option<i64>, MessageFlags)>,
}

/// Why one folder's search stopped.
enum FolderStop {
    /// The server refused (tagged `NO` / `BAD`): the session is usable.
    Refused,
    /// `BADCHARSET`: it cannot search this text in any folder.
    BadCharset,
    /// Something unusable or a failed connection: the session is dropped.
    Broken(Error),
}

fn stop(err: Error) -> FolderStop {
    match err {
        Error::CommandFailed { .. } => FolderStop::Refused,
        other => FolderStop::Broken(other),
    }
}

/// Opens `path` read-only, runs `program` and reads the newest `keep`
/// matches' flags and dates.
async fn search_folder(
    session: &mut Session,
    path: &str,
    program: &SearchProgram,
    keep: usize,
) -> std::result::Result<FolderFound, FolderStop> {
    let selected = session.examine(path).await.map_err(stop)?;
    let Some(uidvalidity) = selected.uidvalidity else {
        // Without it the hits cannot be named.
        return Err(FolderStop::Refused);
    };
    let mut found = FolderFound {
        uidvalidity,
        matched: 0,
        hits: Vec::new(),
    };
    if selected.exists == 0 {
        return Ok(found);
    }
    let (newest, matched) = match session
        .search_newest(program, keep)
        .await
        .map_err(FolderStop::Broken)?
    {
        SearchAnswer::Found { newest, matched } => (newest, matched),
        SearchAnswer::BadCharset => return Err(FolderStop::BadCharset),
        SearchAnswer::Refused { .. } => return Err(FolderStop::Refused),
    };
    found.matched = matched;
    for batch in uid_batches(&newest, MAX_UID_SET_LEN) {
        let fetched = session
            .uid_fetch(&uid_set(batch), "UID FLAGS INTERNALDATE", None)
            .await
            .map_err(stop)?;
        // A match expunged meanwhile has no answer and is left out.
        found.hits.extend(fetched.into_iter().map(|f| {
            let flags = MessageFlags::from_imap(f.flags.iter().flatten().map(String::as_str));
            (
                f.uid,
                f.internal_date.as_deref().and_then(parse_internal_date),
                flags,
            )
        }));
    }
    Ok(found)
}

/// The details of the messages `uids` (ascending) of `path`, as a sync
/// fetches them; nothing if the folder's `UIDVALIDITY` changed.
async fn fetch_details(
    session: &mut Session,
    path: &str,
    uidvalidity: u32,
    uids: &[u32],
) -> Result<Vec<NewMessage>> {
    let selected = session.examine(path).await?;
    if selected.uidvalidity != Some(uidvalidity) {
        return Ok(Vec::new());
    }
    let mut fetched = Vec::new();
    for batch in uid_batches(uids, MAX_UID_SET_LEN) {
        let (got, mut too_deep) = session
            .uid_fetch_partial(&uid_set(batch), &new_message_items(false, true), None)
            .await?;
        fetched.extend(got);
        if !too_deep.is_empty() {
            // A structure nested too deeply: fetched again without it, as the
            // sync does.
            too_deep.sort_unstable();
            too_deep.dedup();
            fetched.extend(
                session
                    .uid_fetch(&uid_set(&too_deep), &new_message_items(false, false), None)
                    .await?,
            );
        }
    }
    blocking(move || Ok(fetched.iter().map(to_new_message).collect())).await
}

/// One match before the hits are chosen.
struct Candidate {
    folder: usize,
    uid: u32,
    received: Option<i64>,
    flags: MessageFlags,
}

/// The error when no folder could be searched, from the first folder that
/// was tried.
fn nothing_searched(outcomes: &[ServerFolderOutcome], error: Option<Error>) -> Error {
    match outcomes
        .iter()
        .find(|o| !matches!(o, ServerFolderOutcome::NotSearched))
    {
        Some(ServerFolderOutcome::NotSupported) => Error::Refused(CANNOT_SEARCH_TEXT.into()),
        Some(ServerFolderOutcome::Refused) => Error::Refused(REFUSED.into()),
        Some(ServerFolderOutcome::Failed) => {
            error.unwrap_or_else(|| Error::Refused(REFUSED.into()))
        }
        _ => timed_out(),
    }
}

async fn logout(session: Option<Session>) {
    if let Some(session) = session {
        let _ = tokio::time::timeout(LOGOUT_TIME, session.logout()).await;
    }
}

impl Scope {
    /// [`OwnerHandle::search_server`](crate::OwnerHandle::search_server).
    pub(crate) async fn search_server(&self, query: ServerSearch) -> Result<ServerSearchResults> {
        self.search_server_within(query, ServerSearchCaps::default())
            .await
    }

    /// [`Self::search_server`] within `caps` (tests use shorter times).
    pub(crate) async fn search_server_within(
        &self,
        query: ServerSearch,
        caps: ServerSearchCaps,
    ) -> Result<ServerSearchResults> {
        let limits = &self.inner().limits;
        let program = program(&query, limits.max_search_chars, limits.max_search_words)?;
        let limit = match query.limit {
            0 => SERVER_SEARCH_DEFAULT_RESULTS,
            n => n.min(SERVER_SEARCH_MAX_RESULTS),
        };
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        // Another person's account (or one this handle does not see) is not
        // found here, before anything else.
        let access = self.access(query.account, Access::Shared).await?;
        let folders = self.server_search_folders(&query).await?;
        let Some(_turn) = Turn::take(&self.engine.inner, &self.owner, server_search_turns) else {
            return Err(Error::Busy(BUSY.into()));
        };
        tracing::debug!(
            owner = %self.owner,
            account = %query.account,
            folders = folders.len(),
            "server search"
        );
        let result = access
            .interruptible(self.search_server_run(&access.account, &folders, &program, limit, caps))
            .await;
        match &result {
            Ok(found) => tracing::info!(
                owner = %self.owner,
                account = %query.account,
                hits = found.hits.len(),
                complete = found.complete,
                "server search done"
            ),
            Err(err) => tracing::info!(
                owner = %self.owner,
                account = %query.account,
                code = self.client_error(err).code.as_str(),
                "server search failed"
            ),
        }
        result
    }

    /// The folders to search, with their IMAP paths, in the store's order
    /// (Inbox first).
    async fn server_search_folders(&self, query: &ServerSearch) -> Result<Vec<(Folder, String)>> {
        let owner = self.owner.clone();
        let account = query.account;
        let named = query.folder;
        let with_trash_and_junk = query.include_trash_and_junk;
        let folders = self
            .db()
            .read(move |s| {
                let chosen: Vec<Folder> = match named {
                    Some(id) => match s.folder(&owner, id)? {
                        Some(f) if f.account_id == account => vec![f],
                        _ => return Err(folder_not_found(id)),
                    },
                    None => s
                        .folders(&owner, account)?
                        .into_iter()
                        .filter(|f| {
                            f.selectable
                                && !matches!(f.role, Some(FolderRole::All | FolderRole::Flagged))
                                && (with_trash_and_junk
                                    || !matches!(
                                        f.role,
                                        Some(FolderRole::Trash | FolderRole::Junk)
                                    ))
                        })
                        .collect(),
                };
                let mut out = Vec::with_capacity(chosen.len());
                for f in chosen {
                    if let Some(path) = s.folder_path(&owner, f.id)? {
                        out.push((f, path));
                    }
                }
                Ok(out)
            })
            .await?;
        if let (Some(_), Some((f, _))) = (named, folders.first()) {
            if !f.selectable {
                return Err(Error::InvalidAction {
                    field: "folder",
                    reason: "This folder cannot hold messages.".into(),
                });
            }
        }
        Ok(folders)
    }

    /// The search itself, on the account read under its gate.
    #[allow(clippy::too_many_lines)] // one server conversation, then its hits
    async fn search_server_run(
        &self,
        account: &Account,
        folders: &[(Folder, String)],
        program: &SearchProgram,
        limit: usize,
        caps: ServerSearchCaps,
    ) -> Result<ServerSearchResults> {
        let mut outcomes = vec![ServerFolderOutcome::NotSearched; folders.len()];
        let report = |outcomes: Vec<ServerFolderOutcome>| -> Vec<ServerSearchFolder> {
            folders
                .iter()
                .zip(outcomes)
                .map(|((f, _), outcome)| ServerSearchFolder {
                    folder: f.id,
                    outcome,
                })
                .collect()
        };
        if folders.is_empty() {
            return Ok(ServerSearchResults {
                hits: Vec::new(),
                matched: 0,
                more: false,
                folders: Vec::new(),
                complete: true,
            });
        }
        let deadline = Instant::now() + caps.total_time;
        let mut session = match tokio::time::timeout(
            step(deadline, caps.total_time),
            self.login(account),
        )
        .await
        {
            Ok(session) => Some(session?),
            Err(_) => return Err(timed_out()),
        };
        let mut validities: Vec<Option<u32>> = vec![None; folders.len()];
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut matched: u64 = 0;
        let mut error = None;
        let searched = folders.len().min(caps.folders);
        for (i, (_, path)) in folders.iter().enumerate().take(searched) {
            let Some(s) = session.as_mut() else { break };
            let time = step(deadline, caps.folder_time);
            if time.is_zero() {
                break;
            }
            match tokio::time::timeout(time, search_folder(s, path, program, limit)).await {
                Ok(Ok(found)) => {
                    outcomes[i] = ServerFolderOutcome::Searched {
                        matched: found.matched,
                    };
                    matched = matched.saturating_add(found.matched);
                    validities[i] = Some(found.uidvalidity);
                    candidates.extend(found.hits.into_iter().map(|(uid, received, flags)| {
                        Candidate {
                            folder: i,
                            uid,
                            received,
                            flags,
                        }
                    }));
                }
                Ok(Err(FolderStop::Refused)) => outcomes[i] = ServerFolderOutcome::Refused,
                Ok(Err(FolderStop::BadCharset)) => {
                    // The same in every folder: not asked again.
                    for o in &mut outcomes[i..searched] {
                        *o = ServerFolderOutcome::NotSupported;
                    }
                    break;
                }
                Ok(Err(FolderStop::Broken(e))) => {
                    outcomes[i] = ServerFolderOutcome::Failed;
                    error = Some(e);
                    session = None;
                    break;
                }
                Err(_) => {
                    // Cut off mid-command: the connection cannot be reused.
                    outcomes[i] = ServerFolderOutcome::TimedOut;
                    session = None;
                    break;
                }
            }
        }
        if !outcomes
            .iter()
            .any(|o| matches!(o, ServerFolderOutcome::Searched { .. }))
        {
            logout(session).await;
            return Err(nothing_searched(&outcomes, error));
        }

        // The newest matches of all folders.
        candidates.sort_by(|a, b| {
            b.received
                .cmp(&a.received)
                .then(a.folder.cmp(&b.folder))
                .then(b.uid.cmp(&a.uid))
        });
        candidates.truncate(limit);

        // Downloaded copies, when the stored UIDVALIDITY is the server's.
        let mut stored: HashMap<(usize, u32), MessageSummary> = HashMap::new();
        let mut missing: Vec<(usize, Vec<u32>)> = Vec::new();
        for (i, (folder, _)) in folders.iter().enumerate() {
            let mut uids: Vec<u32> = candidates
                .iter()
                .filter(|c| c.folder == i)
                .map(|c| c.uid)
                .collect();
            if uids.is_empty() {
                continue;
            }
            uids.sort_unstable();
            let owner = self.owner.clone();
            let id = folder.id;
            let validity = validities[i];
            let lookup = uids.clone();
            let found = self
                .db()
                .read(move |s| {
                    let state = s.sync_state(id)?;
                    if state.uidvalidity.is_none() || state.uidvalidity != validity {
                        return Ok(Vec::new());
                    }
                    s.messages_by_uid(&owner, id, &lookup)
                })
                .await?;
            for m in found {
                stored.insert((i, m.uid), m);
            }
            let left: Vec<u32> = uids
                .into_iter()
                .filter(|u| !stored.contains_key(&(i, *u)))
                .collect();
            if !left.is_empty() {
                missing.push((i, left));
            }
        }

        // The others: fetched within the same time, never stored.
        let mut details: HashMap<(usize, u32), NewMessage> = HashMap::new();
        if !missing.is_empty() && session.is_none() {
            let time = step(deadline, caps.folder_time);
            if !time.is_zero() {
                session = tokio::time::timeout(time, self.login(account))
                    .await
                    .ok()
                    .and_then(Result::ok);
            }
        }
        for (i, uids) in &missing {
            let Some(s) = session.as_mut() else { break };
            let (Some(validity), (_, path)) = (validities[*i], &folders[*i]) else {
                continue;
            };
            let time = step(deadline, caps.folder_time);
            if time.is_zero() {
                break;
            }
            match tokio::time::timeout(time, fetch_details(s, path, validity, uids)).await {
                Ok(Ok(fetched)) => {
                    for m in fetched {
                        details.insert((*i, m.uid), m);
                    }
                }
                // Refused: those hits are left out; the session is usable.
                Ok(Err(Error::CommandFailed { .. })) => {}
                Ok(Err(_)) | Err(_) => {
                    session = None;
                    break;
                }
            }
        }
        logout(session).await;

        let account_id = account.id;
        let mut left_out = false;
        let mut hits = Vec::with_capacity(candidates.len());
        for c in candidates {
            let folder_id = folders[c.folder].0.id;
            let Some(uidvalidity) = validities[c.folder] else {
                left_out = true;
                continue;
            };
            let hit = if let Some(m) = stored.remove(&(c.folder, c.uid)) {
                ServerSearchHit {
                    account_id,
                    folder_id,
                    uidvalidity,
                    uid: c.uid,
                    message: Some(m.id),
                    conversation: Some(m.conversation_id),
                    received: c.received,
                    date: m.date,
                    subject: m.subject,
                    from: m.from,
                    to: m.to,
                    flags: c.flags,
                    size: m.size,
                    has_attachments: m.has_attachments,
                    snippet: m.snippet,
                }
            } else if let Some(m) = details.remove(&(c.folder, c.uid)) {
                ServerSearchHit {
                    account_id,
                    folder_id,
                    uidvalidity,
                    uid: c.uid,
                    message: None,
                    conversation: None,
                    received: c.received,
                    date: m.date.or(m.internal_date),
                    subject: m.subject,
                    from: m.from,
                    to: m.to,
                    flags: c.flags,
                    size: m.size,
                    has_attachments: m.has_attachments,
                    snippet: m.snippet,
                }
            } else {
                // Its details could not be read in time (or it is gone).
                left_out = true;
                continue;
            };
            hits.push(hit);
        }
        let complete = !left_out
            && outcomes
                .iter()
                .all(|o| matches!(o, ServerFolderOutcome::Searched { .. }));
        let more = matched > u64::try_from(hits.len()).unwrap_or(u64::MAX);
        Ok(ServerSearchResults {
            hits,
            matched,
            more,
            folders: report(outcomes),
            complete,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AccountId;

    fn query(text: &str) -> ServerSearch {
        ServerSearch::new(AccountId(1), text)
    }

    #[test]
    fn the_query_is_checked_before_anything_is_sent() {
        let ok = program(&query("plan lunch"), 200, 10).unwrap();
        assert!(!ok.needs_utf8());
        assert!(program(&query("Grüße"), 200, 10).unwrap().needs_utf8());
        for bad in [
            "x".repeat(201),
            "x ".repeat(11),
            "a\r\nb".into(),
            "a\nb".into(),
            "a\tb".into(),
            "a\0b".into(),
            "   ".into(),
            String::new(),
        ] {
            let err = program(&query(&bad), 200, 10).unwrap_err();
            assert!(
                matches!(
                    err,
                    Error::InvalidConfig {
                        field: "search.text",
                        ..
                    }
                ),
                "{bad:?}: {err:?}"
            );
        }
        // Another condition alone is enough.
        let mut unread = query("");
        unread.unread = true;
        assert!(program(&unread, 200, 10).is_ok());
        let mut old = query("x");
        old.since = Some(jiff::civil::date(1800, 1, 1));
        assert!(matches!(
            program(&old, 200, 10),
            Err(Error::InvalidConfig {
                field: "search.since",
                ..
            })
        ));
    }
}
