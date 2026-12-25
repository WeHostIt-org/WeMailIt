//! Reading mail: the routes under `/mail` and their access class,
//! [`Access::Mail`](super::Access::Mail).
//!
//! # Who can read what
//!
//! The guard of every mail route ([`authorize`]) checks the session like any
//! signed-in route (CSRF on `POST`), refuses recovery sessions (`403`), and builds
//! a [`MailAccess`] for **the signed-in person only**: the engine owner is
//! `user:<public id>` of the session's user ([`crate::mail::owner_of`]). Handlers
//! receive nothing else: they are registered without the application state
//! ([`super::Routes::mail`]), so they cannot reach the raw engine, the database or
//! the session, and no owner is ever taken from the path, the query or a body.
//! Administrators get no special access: an administrator who also uses mail sees
//! only their own.
//!
//! Every id in a path is looked up within that owner by the engine; an id of
//! another person, a missing id and a malformed id all give the same `404
//! not_found` with the same body.
//!
//! Which of the person's accounts a session sees depends on how it signed in
//! ([`MailScope`]): a WeMailIt-password session sees all of them; a Mailbox Login
//! session only those at the IMAP server that checked its password (recorded on
//! the session), through [`wemailit_core::OwnerHandle::restricted_to_imap`], so
//! whoever controls another checking server cannot open mail synced elsewhere;
//! a single sign-on session only the person's linked mailboxes at the Mail
//! Server, and only once the person stored a mail password themselves (Link
//! Mailbox or Mailbox Login), else `403`. Mailboxes the person unlinked are
//! hidden from every session ([`wemailit_core::OwnerHandle::without_accounts`]).
//!
//! # What is exposed
//!
//! Reading: accounts, folders, conversations, messages, and message text. HTML
//! bodies are **not** returned (they are not sanitised); `hasHtml` says one exists.
//! Searching (`POST /mail/search`) looks through the mail the server has stored
//! for the person (never the mail server), in the accounts the session sees; it
//! is limited per person (at most
//! [`SEARCHES_PER_PERSON`](crate::mail::SEARCHES_PER_PERSON) at once, and a rate
//! limit) and server-wide (at most
//! [`SEARCHES_SERVER_WIDE`](crate::mail::SEARCHES_SERVER_WIDE) at once, fewer
//! than the store's read connections). A search counts until its store work has
//! ended, and a dropped request stops its store query. Its words travel in the
//! JSON body, never in the URL, so neither WeMailIt nor a reverse proxy's access
//! log records them (WeMailIt never logs or audits them).
//! Attachments are listed with the text and downloaded one at a time as inert
//! files (see [`super::download`]).
//! Sync is rate limited per person and runs one at a time per person: a Sync
//! of another account or of a folder waits for the person's running Sync
//! (`202` if that takes longer than [`SYNC_WAIT`]; at most
//! [`MAX_WAITING_PRESSES`](wemailit_core::background::MAX_WAITING_PRESSES)
//! wait, each up to [`QUEUE_WAIT`](wemailit_core::background::QUEUE_WAIT), and
//! one that waited is checked again before it runs: `401` if its session no
//! longer opens the mail); `409 sync_in_progress` while a Sync of the same
//! account they pressed runs or too many wait (or, not in
//! practice, when a background sync did not give way in time or joined
//! background syncs kept ending without a result). Background sync never
//! refuses a Sync: a Sync of an account that is syncing in the background
//! joins that sync and answers with its result; one of another account or a
//! folder makes the background sync give way first. Sending, the draft limits
//! and Sent-copy outcomes are in [`super::send`], under the same access class. Accounts are
//! only added by Mailbox Login; there is no route to add, change or remove one.
//! Changing mail (flags, moves to Archive, Trash or Junk) is in
//! [`super::mail_actions`], under the same access class; nothing deletes mail
//! permanently.
//!
//! # Errors
//!
//! Engine errors map to statuses as in `docs/development.md`; messages are fixed
//! texts, never the engine's or the mail server's. When the mail server rejects
//! the stored password (`authentication_failed`), the stored password is deleted
//! if it is still the version the request started with, and the person's Mailbox
//! Login sessions created before the password still stored are ended (see
//! [`super::mailbox_login`]).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use std::time::Duration;

use axum::{
    extract::{FromRequestParts, Path, RawQuery, Request},
    http::{request::Parts, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use wemailit_core::{
    AccountId, ConversationId, ErrorCode as MailCode, FolderId, MailError, MessageId, Paging,
    SearchQuery,
};

pub use self::access::{
    ActionSlot, DownloadSlot, MailAccess, PictureListSlot, SearchSlot, SendSlot, SyncSlot,
};

/// What an Apply To Mail Already Here did, for its audit entry
/// ([`MailAccess::audit_filter_apply`]): counts only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FilterApplyCounts {
    /// Messages that matched the rule.
    pub matched: u32,
    /// Messages changed.
    pub changed: u32,
    /// Messages not changed (or not wholly).
    pub failed: u32,
    /// Messages changed only in part (moved, flags not set).
    pub partly_changed: u32,
    /// Matching messages over the cap, left for another run.
    pub remaining: u32,
}
use wemailit_core::background::PressedSync;

/// What a background sync of an account shares with a Sync of it pressed
/// meanwhile: the engine's result and the version of the stored password it
/// started with, so a refusal it met deletes exactly that password (never a
/// newer one stored meanwhile; see [`MailAccess::joined_password_rejected`]).
#[derive(Debug, Clone)]
pub struct SharedSyncResult {
    /// The stored password's version the background sync started with.
    pub version: i64,
    /// The engine's result.
    pub result: wemailit_core::background::SyncResult,
}

impl wemailit_core::background::SharedResult for SharedSyncResult {
    fn sync_result(&self) -> &wemailit_core::background::SyncResult {
        &self.result
    }
}

/// What a Sync that joined a background sync does with the refusal it met.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JoinedRefusal {
    /// A newer password was stored since the background sync started: the
    /// refusal is about an old one. Nothing is deleted; the Sync runs itself.
    Stale,
    /// Handle it as any refusal, for the password of this version.
    Handle(i64),
}

impl JoinedRefusal {
    /// `refused`: the version the background sync started with; `stored`:
    /// the version stored now, if any.
    fn of(refused: i64, stored: Option<i64>) -> Self {
        match stored {
            Some(now) if now != refused => Self::Stale,
            _ => Self::Handle(refused),
        }
    }
}
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use crate::store::{self, SessionKind};
use crate::AppState;

/// How long a sync request waits for the sync to finish before answering
/// `202` (the sync continues in the background).
pub const SYNC_WAIT: Duration = Duration::from_secs(20);

/// Default page size of `GET /mail/folders/{folderId}/conversations`.
pub const DEFAULT_PAGE: u32 = 50;

/// The guard of [`Access::Mail`](super::Access::Mail): a signed-in, non-recovery
/// session. Inserts the [`MailAccess`] of its user.
///
/// # Errors
///
/// The response to send instead.
pub async fn authorize(
    state: &AppState,
    req: &mut Request,
    passive: bool,
) -> Result<(), Box<Response>> {
    if !is_own_read(req.method(), req.headers()) {
        return Err(Box::new(
            AppError::new(
                StatusCode::FORBIDDEN,
                ErrorCode::Forbidden,
                "Mail is opened only from inside WeMailIt.",
            )
            .into_response(),
        ));
    }
    super::auth::authorize_session(state, req, false, passive).await?;
    let Some(current) = req.extensions_mut().remove::<super::auth::CurrentSession>() else {
        return Err(Box::new(AppError::unauthenticated().into_response()));
    };
    if current.session.kind == SessionKind::Recovery {
        // The web client tells this from "no mailbox" by the first words.
        return Err(Box::new(
            AppError::new(
                StatusCode::FORBIDDEN,
                ErrorCode::Forbidden,
                "The recovery sign-in cannot open mail. Sign in normally to read your mail.",
            )
            .into_response(),
        ));
    }
    let hash = current.token_hash;
    let owner = crate::mail::owner_of(&current.session.user.public_id)
        .map_err(|e| Box::new(AppError::from(e).into_response()))?;
    let owner_text = owner.as_str().to_owned();
    let (origin, versions, hidden, mail_server) = state
        .db()
        .call(move |c| {
            Ok((
                store::session_origin(c, &hash)?,
                store::mail_secret_versions(c, &owner_text)?,
                store::links::hidden_accounts(c, &owner_text)?,
                store::mail_server(c)?,
            ))
        })
        .await
        .map_err(|e| Box::new(AppError::from(e).into_response()))?;
    let no_mail = || {
        Box::new(
            AppError::new(
                StatusCode::FORBIDDEN,
                ErrorCode::Forbidden,
                "This sign-in cannot open mail. Sign in with your WeMailIt password or \
                 your mailbox password.",
            )
            .into_response(),
        )
    };
    let scope = match origin {
        Some(o) if o.method == store::SESSION_METHOD_LOCAL => MailScope::Everything,
        Some(o) if o.method == store::SESSION_METHOD_MAILBOX => match o.verified_endpoint {
            Some(endpoint) => MailScope::CheckedBy(endpoint),
            // No record of which server checked it: open nothing.
            None => return Err(Box::new(AppError::unauthenticated().into_response())),
        },
        // Single sign-on (decision 22): once the person linked a mailbox
        // (a mail password they gave themselves, stored for the Mail
        // Server), only those mailboxes at the Mail Server. A provider's
        // identity proves no mailbox by itself: without a stored mail
        // password, no mail (fail closed).
        // The stored password must be one of a shown account at the Mail
        // Server (code review M1, security review L8): a password stored for
        // an account elsewhere, or for an unlinked one, opens nothing.
        Some(o) if o.method.starts_with(&store::session_method_sso("")) => {
            let Some(server) = &mail_server else {
                return Err(no_mail());
            };
            let fingerprint = crate::mail::mail_server_endpoints(server).0.fingerprint();
            let at_server = state
                .engine()
                .for_owner(owner.clone())
                .restricted_to_imap(&fingerprint)
                .accounts()
                .await
                .map_err(|e| Box::new(mail_error(&e).into_response()))?;
            let usable = at_server
                .iter()
                .any(|a| !hidden.contains(&a.id.0) && versions.iter().any(|(id, _)| *id == a.id.0));
            if !usable {
                return Err(no_mail());
            }
            MailScope::SingleSignOn(fingerprint)
        }
        // Any other method proves no mailbox: fail closed.
        _ => return Err(no_mail()),
    };
    let client_ip = super::extract::request_client_ip(req, state).await;
    let access = MailAccess::new(
        state,
        &current.session.user,
        &scope,
        &hidden,
        versions,
        state.clock().now(),
        Some(hash),
        Some(client_ip),
    )
    .map_err(|e| Box::new(AppError::from(e).into_response()))?;
    req.extensions_mut().insert(access);
    Ok(())
}

/// Whether a request may read mail: anything but a `GET` or `HEAD`, or one
/// that the browser says came from the app's own origin (`Sec-Fetch-Site:
/// same-origin`), or one without the header (clients that are not browsers,
/// and old browsers). A link in a message (or on another site) opens a
/// top-level navigation that carries the `SameSite=Lax` session cookie but
/// says `cross-site` (or `same-site`, or `none` when typed or bookmarked): it
/// gets `403`, so a message cannot make the reader download one of their own
/// attachments, or show their mail data, from the WeMailIt origin. The web app
/// reads mail with `fetch` and frames the HTML document, both same-origin.
pub(crate) fn is_own_read(method: &axum::http::Method, headers: &axum::http::HeaderMap) -> bool {
    use axum::http::Method;
    if *method != Method::GET && *method != Method::HEAD {
        return true;
    }
    headers
        .get("sec-fetch-site")
        .is_none_or(|v| v.as_bytes() == b"same-origin")
}

/// Which of the person's mail accounts a session may open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailScope {
    /// All of them: a WeMailIt password sign-in proves who the person is.
    Everything,
    /// Only accounts whose IMAP server has this fingerprint: a Mailbox Login
    /// session, whose password check proves control of a mailbox at that server
    /// only.
    CheckedBy(String),
    /// A single sign-on session of a person who linked a mailbox: only the
    /// accounts at the Mail Server (this IMAP fingerprint), whose passwords
    /// the person gave themselves (Link Mailbox or Mailbox Login), or an app
    /// password WeMailIt made (Link To Me, or their own mailbox connected through
    /// single sign-on).
    SingleSignOn(String),
}

/// The capability handed to mail handlers. Its fields are private to this
/// submodule: a handler can only use the owner-scoped engine handle and the few
/// narrowly scoped helpers below.
mod access {
    use std::sync::Arc;

    use anyhow::Result;
    use axum::http::StatusCode;
    use wemailit_core::background::{
        BackgroundSlot, KeyStatus, PressedSync, SyncChoice, SyncRunning,
    };
    use wemailit_core::{AccountId, AuthDetail, MailError, OwnerHandle};

    use super::super::error::{AppError, ErrorCode};
    use super::SharedSyncResult;
    use crate::store::{self, NewAudit, User};
    use crate::throttle::Scope;
    use crate::AppState;

    /// The signed-in person's mail.
    #[derive(Clone)]
    pub struct MailAccess {
        handle: OwnerHandle,
        ctx: Arc<Ctx>,
    }

    struct Ctx {
        state: AppState,
        user_id: i64,
        user_email: String,
        mailbox_session: bool,
        /// A single sign-on session (decision 22).
        sso_session: bool,
        /// The person's unlinked accounts, hidden from this access.
        hidden: Vec<AccountId>,
        /// The version of each stored IMAP password, by account, when the request
        /// started: a rejection removes exactly the password that was used.
        versions: Vec<(i64, i64)>,
        /// When the request started.
        started: i64,
        /// The request's session (`None` for background sync), checked again
        /// when a Sync that waited for the person's sync slot gets it.
        session: Option<[u8; 32]>,
        /// The IMAP server that checked a Mailbox Login session's password.
        checked_by: Option<String>,
        /// The client's address (`None` for background sync), for the audit
        /// log.
        client_ip: Option<std::net::IpAddr>,
    }

    impl Ctx {
        /// How the session signed in, for the audit log.
        fn method(&self) -> &'static str {
            if self.mailbox_session {
                "mailbox_login"
            } else if self.sso_session {
                "single_sign_on"
            } else {
                "local_accounts"
            }
        }
    }

    impl std::fmt::Debug for MailAccess {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("MailAccess")
                .field("owner", self.handle.owner())
                .finish_non_exhaustive()
        }
    }

    /// One send request of a person in progress, holding one of the server-wide
    /// send permits; both are released when it is dropped.
    pub struct SendSlot {
        state: AppState,
        user_id: i64,
        _permit: tokio::sync::OwnedSemaphorePermit,
    }

    impl Drop for SendSlot {
        fn drop(&mut self) {
            let mut set = self
                .state
                .sending()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            set.remove(&self.user_id);
        }
    }

    /// One attachment download of a person in progress, holding one of the
    /// server-wide download permits; both are released when it is dropped (after
    /// the response body was sent, or the connection closed).
    pub struct DownloadSlot {
        state: AppState,
        user_id: i64,
        _permit: tokio::sync::OwnedSemaphorePermit,
    }

    impl Drop for DownloadSlot {
        fn drop(&mut self) {
            let mut map = self
                .state
                .downloading()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(n) = map.get_mut(&self.user_id) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    map.remove(&self.user_id);
                }
            }
        }
    }

    /// One picture list of a person being worked out, holding one of the
    /// server-wide picture list permits; both are released when it is dropped.
    pub struct PictureListSlot {
        state: AppState,
        user_id: i64,
        _permit: tokio::sync::OwnedSemaphorePermit,
    }

    impl Drop for PictureListSlot {
        fn drop(&mut self) {
            let mut map = self
                .state
                .listing_pictures()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(n) = map.get_mut(&self.user_id) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    map.remove(&self.user_id);
                }
            }
        }
    }

    /// One search of a person in progress, holding one of the server-wide search
    /// permits; both are released when it is dropped. The search hands it to
    /// the engine ([`wemailit_core::SearchControl::hold`]), so it counts until
    /// the store work has really ended, even if the request was dropped first.
    pub struct SearchSlot {
        state: AppState,
        user_id: i64,
        _permit: tokio::sync::OwnedSemaphorePermit,
    }

    impl Drop for SearchSlot {
        fn drop(&mut self) {
            let mut map = self
                .state
                .searching()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            super::count_out(&mut map, self.user_id);
        }
    }

    /// One mail action (flags, move) of a person in progress, holding one of the
    /// server-wide action permits; both are released when it is dropped.
    pub struct ActionSlot {
        state: AppState,
        user_id: i64,
        _permit: tokio::sync::OwnedSemaphorePermit,
    }

    impl Drop for ActionSlot {
        fn drop(&mut self) {
            let mut map = self
                .state
                .acting()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            super::count_out(&mut map, self.user_id);
        }
    }

    /// Records `mail.password_refusal_stale`: a refusal of a stored password
    /// older than the one stored now (nothing deleted, no session ended).
    fn audit_stale(
        conn: &wemailit_sql::Conn,
        ctx: &Ctx,
        account: AccountId,
        joined: bool,
        now: i64,
    ) -> Result<()> {
        store::audit(
            conn,
            &NewAudit {
                actor_user_id: Some(ctx.user_id),
                actor: &ctx.user_email,
                action: "mail.password_refusal_stale",
                client_ip: None,
                details: serde_json::json!({
                    "account": account.0,
                    "background": joined,
                }),
            },
            now,
        )
    }

    /// The answer to a refusal of an older stored password: try again (the
    /// newer password is used then).
    fn stale_answer() -> AppError {
        AppError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::MailServerUnavailable,
            "Your mailbox password was changed while this ran. Try again.",
        )
    }

    /// The audit log actor of what background sync records.
    pub(crate) const BACKGROUND_ACTOR: &str = "background-sync";

    /// The person's sync slot, held by a sync they pressed while it runs.
    pub type SyncSlot = wemailit_core::background::SyncSlot<String, SharedSyncResult>;

    impl MailAccess {
        /// Built only by the guard, from the authenticated session's user, and
        /// by background sync (`crate::background`), from a person with a live,
        /// recently active session. `session`: the request's session token
        /// hash (`None` for background sync).
        /// `hidden`: the person's unlinked accounts (never opened).
        #[allow(clippy::too_many_arguments)] // the facts the guard read, in one place
        pub(crate) fn new(
            state: &AppState,
            user: &User,
            scope: &super::MailScope,
            hidden: &[i64],
            versions: Vec<(i64, i64)>,
            started: i64,
            session: Option<[u8; 32]>,
            client_ip: Option<std::net::IpAddr>,
        ) -> Result<Self> {
            let owner = crate::mail::owner_of(&user.public_id)?;
            let hidden: Vec<AccountId> = hidden.iter().copied().map(AccountId).collect();
            let handle = state.engine().for_owner(owner).without_accounts(&hidden);
            let sso_session = matches!(scope, super::MailScope::SingleSignOn(_));
            let (handle, checked_by) = match scope {
                super::MailScope::Everything => (handle, None),
                super::MailScope::CheckedBy(imap) | super::MailScope::SingleSignOn(imap) => {
                    (handle.restricted_to_imap(imap), Some(imap.clone()))
                }
            };
            Ok(Self {
                handle,
                ctx: Arc::new(Ctx {
                    state: state.clone(),
                    user_id: user.id,
                    user_email: user.email.clone(),
                    mailbox_session: checked_by.is_some() && !sso_session,
                    sso_session,
                    hidden,
                    versions,
                    started,
                    session,
                    checked_by,
                    client_ip,
                }),
            })
        }

        /// Whether the request's session still opens this mail: live, its
        /// person enabled, and still the same kind of sign-in (a Mailbox Login
        /// session still checked by the same IMAP server). Always true for
        /// background sync, which checks its own authorization.
        async fn still_authorized(&self) -> Result<bool, AppError> {
            let Some(hash) = self.ctx.session else {
                return Ok(true);
            };
            let checked_by = self.ctx.checked_by.clone();
            let sso = self.ctx.sso_session;
            let now = self.ctx.state.clock().now();
            self.ctx
                .state
                .db()
                .call(move |c| {
                    if sso {
                        store::sso_session_opens_mail(c, &hash, now)
                    } else {
                        store::session_opens_mail(c, &hash, checked_by.as_deref(), now)
                    }
                })
                .await
                .map_err(AppError::from)
        }

        /// The engine, restricted to the signed-in person.
        pub fn mail(&self) -> &OwnerHandle {
            &self.handle
        }

        /// What this session reaches, as kept with a scheduled message or a
        /// snooze (Send Later D8): `everything` (a WeMailIt password),
        /// `checked:<IMAP fingerprint>` (Mailbox Login) or
        /// `sso:<IMAP fingerprint>` (single sign-on). The worker sends only
        /// within the same reach ([`crate::later`]). Not a secret.
        pub(crate) fn host_scope(&self) -> String {
            match (&self.ctx.checked_by, self.ctx.sso_session) {
                (None, _) => crate::later::SCOPE_EVERYTHING.to_owned(),
                (Some(fp), true) => format!("{}{fp}", crate::later::SCOPE_SSO),
                (Some(fp), false) => format!("{}{fp}", crate::later::SCOPE_CHECKED),
            }
        }

        /// What a Send Later item made by this session keeps: its reach and
        /// the mark of the person's credentials now (M5, `crate::later`).
        ///
        /// # Errors
        ///
        /// `500` when the store fails.
        pub(crate) async fn later_stamp(&self) -> Result<String, AppError> {
            crate::later::current_stamp(
                &self.ctx.state,
                self.ctx.user_id,
                self.handle.owner(),
                &self.host_scope(),
            )
            .await
            .map_err(AppError::Internal)
        }

        /// The server's state (for reading the administrator's settings).
        pub(crate) fn state(&self) -> &AppState {
            &self.ctx.state
        }

        /// Records each forward a filter save switched on or off
        /// (`mail.filter_forward_added`, `mail.filter_forward_removed`;
        /// [`super::super::filters::ForwardChange`]): the person, how the
        /// session signed in, the account, the client's address and the
        /// forward address, all in one transaction.
        ///
        /// # Errors
        ///
        /// The store failed.
        pub(crate) async fn audit_filter_forwards(
            &self,
            account: AccountId,
            changes: Vec<super::super::filters::ForwardChange>,
        ) -> Result<(), AppError> {
            if changes.is_empty() {
                return Ok(());
            }
            let user_id = self.ctx.user_id;
            let actor = self.ctx.user_email.clone();
            let method = self.ctx.method();
            let ip = self.ctx.client_ip.map(|ip| ip.to_string());
            let now = self.ctx.state.clock().now();
            let owner = self.handle.owner().as_str().to_owned();
            self.ctx
                .state
                .db()
                .call(move |c| {
                    let tx = store::write_tx(c)?;
                    // Which mailbox: several people may open the same one, each
                    // with an account number of their own.
                    let mailbox =
                        store::links::account_link(&tx, &owner, account.0)?.map(|l| l.email);
                    for change in &changes {
                        let mut details = change.details(account, method);
                        if let Some(m) = &mailbox {
                            details["mailbox"] = m.as_str().into();
                        }
                        store::audit(
                            &tx,
                            &NewAudit {
                                actor_user_id: Some(user_id),
                                actor: &actor,
                                action: change.action(),
                                client_ip: ip.as_deref(),
                                details,
                            },
                            now,
                        )?;
                    }
                    tx.commit()?;
                    Ok(())
                })
                .await
                .map_err(AppError::from)
        }

        /// Records a mail setting change of the person: a vacation reply save
        /// that switched it on, off or changed it (`mail.vacation_on`,
        /// `mail.vacation_off`, `mail.vacation_changed`;
        /// [`super::super::vacation::audit_event`]), or one whose outcome is
        /// not known (`mail.vacation_unknown`), or an Always Load sender added
        /// or removed (`mail.image_sender_added`, `mail.image_sender_removed`):
        /// the person, how the session signed in, the client's address and
        /// `details` (ids, the days, the time zone, the fields changed).
        /// Never the subject, the message or the addresses.
        ///
        /// # Errors
        ///
        /// The store failed.
        pub(crate) async fn audit_mail(
            &self,
            action: &'static str,
            mut details: serde_json::Value,
        ) -> Result<(), AppError> {
            let user_id = self.ctx.user_id;
            let actor = self.ctx.user_email.clone();
            details["method"] = serde_json::Value::from(self.ctx.method());
            let ip = self.ctx.client_ip.map(|ip| ip.to_string());
            let now = self.ctx.state.clock().now();
            self.ctx
                .state
                .db()
                .call(move |c| {
                    store::audit(
                        c,
                        &NewAudit {
                            actor_user_id: Some(user_id),
                            actor: &actor,
                            action,
                            client_ip: ip.as_deref(),
                            details,
                        },
                        now,
                    )?;
                    Ok(())
                })
                .await
                .map_err(AppError::from)
        }

        /// Records `mail.filter_applied`: an Apply To Mail Already Here that
        /// changed mail (not a count): the person, how the session signed
        /// in, the client's address, the account, what kind of change
        /// (`target`: `trash`, `folder` or `flags_only`) and the counts.
        /// Never the rule's text or the names of folders in it.
        ///
        /// # Errors
        ///
        /// The store failed.
        pub(crate) async fn audit_filter_apply(
            &self,
            account: AccountId,
            target: &'static str,
            counts: super::FilterApplyCounts,
        ) -> Result<(), AppError> {
            let user_id = self.ctx.user_id;
            let actor = self.ctx.user_email.clone();
            let method = self.ctx.method();
            let ip = self.ctx.client_ip.map(|ip| ip.to_string());
            let now = self.ctx.state.clock().now();
            self.ctx
                .state
                .db()
                .call(move |c| {
                    store::audit(
                        c,
                        &NewAudit {
                            actor_user_id: Some(user_id),
                            actor: &actor,
                            action: "mail.filter_applied",
                            client_ip: ip.as_deref(),
                            details: serde_json::json!({
                                "account": account.0,
                                "method": method,
                                "target": target,
                                "matched": counts.matched,
                                "changed": counts.changed,
                                "failed": counts.failed,
                                "partlyChanged": counts.partly_changed,
                                "remaining": counts.remaining,
                            }),
                        },
                        now,
                    )
                })
                .await
                .map_err(AppError::from)
        }

        /// Records a contacts change (`mail.contact_created`,
        /// `mail.contact_changed`, `mail.contact_deleted`): the person, how
        /// the session signed in, the client's address, the account, the
        /// address book and `extra` (counts and flags). Never a name, an
        /// address or anything else of a card.
        ///
        /// # Errors
        ///
        /// The store failed.
        pub(crate) async fn audit_contacts(
            &self,
            action: &'static str,
            account: AccountId,
            book: Option<wemailit_core::DavCollectionId>,
            extra: serde_json::Value,
        ) -> Result<(), AppError> {
            let user_id = self.ctx.user_id;
            let actor = self.ctx.user_email.clone();
            let method = self.ctx.method();
            let ip = self.ctx.client_ip.map(|ip| ip.to_string());
            let now = self.ctx.state.clock().now();
            let mut details = serde_json::json!({
                "account": account.0,
                "method": method,
            });
            if let Some(book) = book {
                details["book"] = serde_json::json!(book.0);
            }
            if let (Some(details), serde_json::Value::Object(extra)) =
                (details.as_object_mut(), extra)
            {
                details.extend(extra);
            }
            self.ctx
                .state
                .db()
                .call(move |c| {
                    store::audit(
                        c,
                        &NewAudit {
                            actor_user_id: Some(user_id),
                            actor: &actor,
                            action,
                            client_ip: ip.as_deref(),
                            details,
                        },
                        now,
                    )
                })
                .await
                .map_err(AppError::from)
        }

        /// A Sync of `account` the person pressed worked: its next background
        /// sync comes one interval later, with its failures forgotten.
        pub(crate) fn report_manual_sync(&self, account: AccountId) {
            self.ctx.state.report_manual_sync(self.ctx.user_id, account);
        }

        /// The person's group in [`AppState::sync_slots`]: the owner.
        fn sync_group(&self) -> String {
            self.handle.owner().as_str().to_owned()
        }

        /// A Sync the person pressed, of `account` (`None`: of a folder):
        /// taken from their rate limit, then run by `run` in their sync slot
        /// ([`wemailit_core::background::SyncSlots::sync_pressed`]: a
        /// background sync of the same account is joined, one of anything else
        /// gives way first).
        ///
        /// # Errors
        ///
        /// `429 rate_limited`, or `409 sync_in_progress` as
        /// [`Self::sync_in_slot`].
        pub async fn sync_pressed<T, F, Fut>(
            &self,
            account: Option<AccountId>,
            run: F,
        ) -> Result<PressedSync<T, SharedSyncResult>, AppError>
        where
            F: FnOnce(SyncSlot) -> Fut,
            Fut: std::future::Future<Output = T>,
        {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let limit = state.throttle().policies.mail_sync;
            state
                .throttle()
                .hit(Scope::MailSync, &self.ctx.user_id.to_string(), limit, now)
                .map_err(|r| AppError::rate_limited(r.0))?;
            self.sync_in_slot(account, run).await
        }

        /// [`Self::sync_pressed`] without taking from the rate limit: for a
        /// Sync that runs again after it joined a background sync whose
        /// refusal was about an older password.
        ///
        /// # Errors
        ///
        /// `409 sync_in_progress` while a Sync of the same account the person
        /// pressed earlier runs, when a background sync did not give way in
        /// time, or after joining too many background syncs that ended
        /// without a result, or while too many Syncs of the person wait
        /// ([`wemailit_core::background::SyncRunning`]); `401 unauthenticated`
        /// when the session no longer opens this mail once the slot (or the
        /// joined result) is there: a Sync that waited never runs, or answers,
        /// after a sign-out, a disabled person or a withdrawn Mail Server.
        pub async fn sync_in_slot<T, F, Fut>(
            &self,
            account: Option<AccountId>,
            run: F,
        ) -> Result<PressedSync<T, SharedSyncResult>, AppError>
        where
            F: FnOnce(SyncSlot) -> Fut,
            Fut: std::future::Future<Output = T>,
        {
            let pressed = self
                .ctx
                .state
                .sync_slots()
                .sync_pressed(&self.sync_group(), account, |slot| async move {
                    // Checked again in the slot: the press may have waited.
                    match self.still_authorized().await {
                        Ok(true) => Ok(run(slot).await),
                        Ok(false) => Err(AppError::unauthenticated()),
                        Err(e) => Err(e),
                    }
                })
                .await
                .map_err(|_: SyncRunning| {
                    AppError::new(
                        StatusCode::CONFLICT,
                        ErrorCode::SyncInProgress,
                        "A sync is already running. Wait for it to finish.",
                    )
                })?;
            match pressed {
                PressedSync::Ran(out) => out.map(PressedSync::Ran),
                PressedSync::Joined(shared) => {
                    if self.still_authorized().await? {
                        Ok(PressedSync::Joined(shared))
                    } else {
                        Err(AppError::unauthenticated())
                    }
                }
            }
        }

        /// The person's sync slot for a background sync of `account`, if free:
        /// without taking from their rate limit, so background sync never uses
        /// up the person's own Sync requests. A Sync of the account pressed
        /// meanwhile joins it; one of anything else makes it give way.
        pub(crate) fn begin_background_sync(
            &self,
            account: AccountId,
        ) -> Option<BackgroundSlot<String, SharedSyncResult>> {
            self.ctx
                .state
                .sync_slots()
                .begin_background(&self.sync_group(), account)
        }

        /// The person's sync slot for the contacts sync that follows a
        /// background mail sync of `account`, if free: any Sync pressed
        /// meanwhile (also of this account) makes it give way.
        pub(crate) fn begin_background_contacts(
            &self,
            account: AccountId,
        ) -> Option<BackgroundSlot<String, SharedSyncResult>> {
            self.ctx
                .state
                .sync_slots()
                .begin_background_after(&self.sync_group(), account)
        }

        /// Whether a mailbox password was stored for `account` when the request
        /// started. There is none after the administrator changed the server it
        /// was checked against (`mail.trust_withdrawn`) or after the mail server
        /// rejected it, until the person signs in with it again.
        pub fn has_stored_password(&self, account: AccountId) -> bool {
            self.ctx.versions.iter().any(|(a, _)| *a == account.0)
        }

        /// The engine's draft limits (they are the same for everyone).
        pub fn limits(&self) -> wemailit_core::EngineLimits {
            self.ctx.state.engine().limits().clone()
        }

        /// The server's clock now (Unix seconds).
        pub fn now(&self) -> i64 {
            self.ctx.state.clock().now()
        }

        /// The session's mail window is open and visible (it asked the sync
        /// status): its person stays in background sync meanwhile. It does
        /// not touch the session, which idles out as before.
        pub fn note_open_window(&self) {
            if let Some(hash) = self.ctx.session {
                self.ctx.state.note_open_window(hash);
            }
        }

        /// The server's background sync interval
        /// (`WEMAILIT_BACKGROUND_SYNC_MINUTES`); `None` while background sync
        /// does not run.
        pub fn server_sync_interval(&self) -> Option<std::time::Duration> {
            self.ctx.state.background_status().map(|r| r.interval)
        }

        /// The signed-in person's background sync choice (the default when
        /// they made none).
        ///
        /// # Errors
        ///
        /// Database errors.
        pub async fn sync_choice(&self) -> Result<SyncChoice, AppError> {
            crate::background::choice_of(&self.ctx.state, self.ctx.user_id)
                .await
                .map_err(AppError::from)
        }

        /// Saves the signed-in person's background sync choice. It applies to
        /// all of their accounts, so a Mailbox Login session must open every
        /// one of them, and at least one (a person without mail accounts has
        /// nothing this session proves it may change).
        ///
        /// # Errors
        ///
        /// `403 partial_mail_access` when this Mailbox Login session opens only
        /// some of the person's accounts, or none; database errors.
        pub async fn set_sync_choice(&self, choice: SyncChoice) -> Result<(), AppError> {
            if self.ctx.checked_by.is_some() {
                // Every account the person has linked (unlinked ones are not
                // theirs to sync).
                let everything = self
                    .ctx
                    .state
                    .engine()
                    .for_owner(self.handle.owner().clone())
                    .without_accounts(&self.ctx.hidden);
                let all = everything
                    .accounts()
                    .await
                    .map_err(|e| super::mail_error(&e))?;
                let open = self
                    .handle
                    .accounts()
                    .await
                    .map_err(|e| super::mail_error(&e))?;
                if open.is_empty() {
                    return Err(AppError::new(
                        StatusCode::FORBIDDEN,
                        ErrorCode::PartialMailAccess,
                        "This sign-in opens none of your mail accounts, so it cannot \
                         change how often they sync. Sign in with your WeMailIt \
                         password to change it.",
                    ));
                }
                if all.iter().any(|a| !open.iter().any(|o| o.id == a.id)) {
                    return Err(AppError::new(
                        StatusCode::FORBIDDEN,
                        ErrorCode::PartialMailAccess,
                        "This sign-in opens only some of your mail accounts, so it cannot \
                         change how often all of them sync. Sign in with your WeMailIt \
                         password to change it.",
                    ));
                }
            }
            let user = self.ctx.user_id;
            let now = self.now();
            self.ctx
                .state
                .db()
                .call(move |c| store::set_mail_sync_choice(c, user, choice, now))
                .await
                .map_err(AppError::from)
        }

        /// Runs `op` on the signed-in person's own tag list
        /// (design/mockups/tags.html), inside one write transaction that is
        /// committed when `op` succeeds. The person is the session's: a
        /// handler cannot name another one.
        ///
        /// # Errors
        ///
        /// Database errors, and `op`'s.
        pub async fn own_tags<T, F>(&self, op: F) -> Result<T, AppError>
        where
            T: Send + 'static,
            F: FnOnce(&store::tags::OwnTags<'_>) -> Result<T> + Send + 'static,
        {
            let user = self.ctx.user_id;
            let now = self.now();
            self.ctx
                .state
                .db()
                .call(move |c| {
                    let tx = store::write_tx(c)?;
                    let out = op(&store::tags::OwnTags::new(&tx, user, now))?;
                    tx.commit()?;
                    Ok(out)
                })
                .await
                .map_err(AppError::from)
        }

        /// Like [`Self::own_tags`] for reading only: no write transaction.
        ///
        /// # Errors
        ///
        /// Database errors, and `op`'s.
        pub async fn read_own_tags<T, F>(&self, op: F) -> Result<T, AppError>
        where
            T: Send + 'static,
            F: FnOnce(&store::tags::OwnTags<'_>) -> Result<T> + Send + 'static,
        {
            let user = self.ctx.user_id;
            let now = self.now();
            self.ctx
                .state
                .db()
                .call(move |c| op(&store::tags::OwnTags::new(c, user, now)))
                .await
                .map_err(AppError::from)
        }

        /// What background sync publishes for the signed-in person's
        /// accounts in `accounts` (those this session can open): only their
        /// own entries are ever looked at. `None` while background sync does
        /// not run.
        pub fn background_accounts(
            &self,
            accounts: &[AccountId],
        ) -> Option<Vec<(AccountId, KeyStatus)>> {
            let user = self.ctx.user_id;
            self.ctx.state.background_status().map(|r| {
                r.status
                    .select(|k| k.user == user && accounts.contains(&k.account))
                    .into_iter()
                    .map(|(k, s)| (k.account, s))
                    .collect()
            })
        }

        /// The fixed part of an attachment download's sending deadline.
        pub fn download_send_time(&self) -> std::time::Duration {
            self.ctx.state.mail_options().download_send_time
        }

        /// The slowest rate an attachment download is given time for.
        pub fn download_min_rate(&self) -> u64 {
            self.ctx.state.mail_options().download_min_rate
        }

        /// How long a send request waits for the Sent copy.
        pub fn sent_copy_wait(&self) -> std::time::Duration {
            self.ctx.state.mail_options().sent_copy_wait
        }

        /// Marks a send request of this person as running and takes a server-wide
        /// send permit.
        ///
        /// # Errors
        ///
        /// `429 mail_busy` while another send of the person runs or all permits
        /// are taken.
        pub fn begin_send(&self) -> Result<SendSlot, AppError> {
            let state = &self.ctx.state;
            let user_id = self.ctx.user_id;
            {
                let mut set = state
                    .sending()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !set.insert(user_id) {
                    return Err(super::super::send::mail_busy(
                        "Another message of yours is being sent. Wait a moment and try again.",
                    ));
                }
            }
            if let Ok(permit) = state.send_permits().clone().try_acquire_owned() {
                Ok(SendSlot {
                    state: state.clone(),
                    user_id,
                    _permit: permit,
                })
            } else {
                state
                    .sending()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&user_id);
                Err(super::super::send::mail_busy(
                    "The server is sending many messages right now. Wait a moment and try \
                     again.",
                ))
            }
        }

        /// Takes a download from the person's rate limit, counts it as running
        /// and takes a server-wide download permit.
        ///
        /// # Errors
        ///
        /// `429 rate_limited` (too many downloads in the last minute), or `429
        /// mail_busy` while the person has
        /// [`DOWNLOADS_PER_PERSON`](crate::mail::DOWNLOADS_PER_PERSON) downloads
        /// running or all permits are taken.
        pub fn begin_download(&self) -> Result<DownloadSlot, AppError> {
            let state = &self.ctx.state;
            let user_id = self.ctx.user_id;
            let limit = state.throttle().policies.mail_download;
            state
                .throttle()
                .hit(
                    Scope::MailDownload,
                    &user_id.to_string(),
                    limit,
                    state.clock().now(),
                )
                .map_err(|r| AppError::rate_limited(r.0))?;
            self.download_slot()
        }

        /// A download slot without a rate count (the caller counted the
        /// request already, e.g. with [`Self::count_pictures`]): counts it as
        /// running and takes a server-wide download permit.
        ///
        /// # Errors
        ///
        /// `429 mail_busy` as [`Self::begin_download`].
        pub fn download_slot(&self) -> Result<DownloadSlot, AppError> {
            let state = &self.ctx.state;
            let user_id = self.ctx.user_id;
            {
                let mut map = state
                    .downloading()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let n = map.entry(user_id).or_insert(0);
                if *n >= crate::mail::DOWNLOADS_PER_PERSON {
                    return Err(super::super::send::mail_busy(
                        "Other downloads of yours are still running. Wait for them to finish \
                         and try again.",
                    ));
                }
                *n += 1;
            }
            if let Ok(permit) = state.download_permits().clone().try_acquire_owned() {
                // From here the slot undoes the count when dropped.
                return Ok(DownloadSlot {
                    state: state.clone(),
                    user_id,
                    _permit: permit,
                });
            }
            let mut map = state
                .downloading()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(n) = map.get_mut(&user_id) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    map.remove(&user_id);
                }
            }
            Err(super::super::send::mail_busy(
                "The server is handing out many attachments right now. Wait a moment and try \
                 again.",
            ))
        }

        /// Counts a picture list as being worked out and takes a server-wide
        /// picture list permit (the request was counted already with
        /// [`Self::count_pictures`]).
        ///
        /// # Errors
        ///
        /// `429 mail_busy` while the person has
        /// [`PICTURE_LISTS_PER_PERSON`](crate::mail::PICTURE_LISTS_PER_PERSON)
        /// lists being worked out or all permits are taken.
        pub fn picture_list_slot(&self) -> Result<PictureListSlot, AppError> {
            let state = &self.ctx.state;
            let user_id = self.ctx.user_id;
            {
                let mut map = state
                    .listing_pictures()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let n = map.entry(user_id).or_insert(0);
                if *n >= crate::mail::PICTURE_LISTS_PER_PERSON {
                    return Err(super::super::send::mail_busy(
                        "WeMailIt is still looking at the pictures of other messages of yours. \
                         Wait a moment and try again.",
                    ));
                }
                *n += 1;
            }
            if let Ok(permit) = state.picture_list_permits().clone().try_acquire_owned() {
                return Ok(PictureListSlot {
                    state: state.clone(),
                    user_id,
                    _permit: permit,
                });
            }
            let mut map = state
                .listing_pictures()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(n) = map.get_mut(&user_id) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    map.remove(&user_id);
                }
            }
            Err(super::super::send::mail_busy(
                "The server is looking at many messages' pictures right now. Wait a moment and \
                 try again.",
            ))
        }

        /// Takes a search from the person's rate limit, counts it as running and
        /// takes a server-wide search permit.
        ///
        /// # Errors
        ///
        /// `429 rate_limited`, or `429 mail_busy` while the person has
        /// [`SEARCHES_PER_PERSON`](crate::mail::SEARCHES_PER_PERSON) searches
        /// running or all
        /// [`SEARCHES_SERVER_WIDE`](crate::mail::SEARCHES_SERVER_WIDE) permits
        /// are taken.
        pub fn begin_search(&self) -> Result<SearchSlot, AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let user_id = self.ctx.user_id;
            let limit = state.throttle().policies.mail_search;
            state
                .throttle()
                .hit(Scope::MailSearch, &user_id.to_string(), limit, now)
                .map_err(|r| AppError::rate_limited(r.0))?;
            let mut map = state
                .searching()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match super::claim_slot(
                &mut map,
                state.search_permits(),
                user_id,
                crate::mail::SEARCHES_PER_PERSON,
            ) {
                Ok(permit) => Ok(SearchSlot {
                    state: state.clone(),
                    user_id,
                    _permit: permit,
                }),
                Err(super::Busy::Person) => Err(super::super::send::mail_busy(
                    "Other searches of yours are still running. Wait a moment and try again.",
                )),
                Err(super::Busy::Server) => Err(super::super::send::mail_busy(
                    "The server is running many searches right now. Wait a moment and try \
                     again.",
                )),
            }
        }

        /// Takes a Search On The Mail Server request from the person's rate
        /// limit (`mail_server_search`; design/mockups/search.html D22). The
        /// engine itself runs at most one per person at a time.
        ///
        /// # Errors
        ///
        /// `429 rate_limited`.
        pub fn count_server_search(&self) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let limit = state.throttle().policies.mail_server_search;
            state
                .throttle()
                .hit(
                    Scope::MailServerSearch,
                    &self.ctx.user_id.to_string(),
                    limit,
                    now,
                )
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Takes a mail action request from the person's rate limit
        /// (`mail_action`). Called first thing in each action route, before the
        /// folder or the body is looked at, so every request counts, also one
        /// that only probes ids.
        ///
        /// # Errors
        ///
        /// `429 rate_limited`.
        pub fn count_action(&self) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let limit = state.throttle().policies.mail_action;
            state
                .throttle()
                .hit(Scope::MailAction, &self.ctx.user_id.to_string(), limit, now)
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Takes a draft save or Drafts folder change from the person's rate
        /// limit (`mail_drafts`). Called first thing, before any id or the
        /// body is looked at, so every request counts, also one that only
        /// probes ids.
        ///
        /// # Errors
        ///
        /// `429 rate_limited`.
        pub fn count_drafts(&self) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let limit = state.throttle().policies.mail_drafts;
            state
                .throttle()
                .hit(Scope::MailDrafts, &self.ctx.user_id.to_string(), limit, now)
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Takes a Drafts folder read or a draft opened for editing from the
        /// person's rate limit for those (`mail_drafts_read`), apart from the
        /// saves. Called first thing, like [`Self::count_drafts`].
        ///
        /// # Errors
        ///
        /// `429 rate_limited`.
        pub fn count_draft_reads(&self) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let limit = state.throttle().policies.mail_drafts_read;
            state
                .throttle()
                .hit(
                    Scope::MailDraftsRead,
                    &self.ctx.user_id.to_string(),
                    limit,
                    now,
                )
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Takes a Load Images request from the person's rate limit
        /// (`mail_images`). Called first thing, before the message is looked
        /// at, so every request counts, also one that only probes ids.
        ///
        /// # Errors
        ///
        /// `429 rate_limited`.
        pub fn count_images(&self) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let limit = state.throttle().policies.mail_images;
            state
                .throttle()
                .hit(Scope::MailImages, &self.ctx.user_id.to_string(), limit, now)
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Takes a pictures request (a list, a picture, Save All, a trusted
        /// sender change) from the person's rate limit (`mail_pictures`).
        /// Called first thing, so every request counts.
        ///
        /// # Errors
        ///
        /// `429 rate_limited`.
        pub fn count_pictures(&self) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let limit = state.throttle().policies.mail_pictures;
            state
                .throttle()
                .hit(
                    Scope::MailPictures,
                    &self.ctx.user_id.to_string(),
                    limit,
                    now,
                )
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Takes a vacation reply read from the person's rate limit for those
        /// (`mail_vacation_read`), apart from the saves. Called first thing,
        /// like [`Self::count_filters`].
        ///
        /// # Errors
        ///
        /// `429 rate_limited`.
        pub fn count_vacation_reads(&self) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let limit = state.throttle().policies.mail_vacation_read;
            state
                .throttle()
                .hit(
                    Scope::MailVacationRead,
                    &self.ctx.user_id.to_string(),
                    limit,
                    now,
                )
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Takes a filters request (read or save) or a vacation reply save
        /// from the person's rate limit (`mail_filters`). Called first thing,
        /// before the account is looked at, so every request counts, also one
        /// that only probes ids.
        ///
        /// # Errors
        ///
        /// `429 rate_limited`.
        pub fn count_filters(&self) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let limit = state.throttle().policies.mail_filters;
            state
                .throttle()
                .hit(
                    Scope::MailFilters,
                    &self.ctx.user_id.to_string(),
                    limit,
                    now,
                )
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Takes an Apply To Mail Already Here request (counting or applying)
        /// from the person's rate limit (`mail_filter_apply`). Called first
        /// thing, before the account or the body is looked at.
        ///
        /// # Errors
        ///
        /// `429 rate_limited`.
        pub fn count_filter_apply(&self) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let limit = state.throttle().policies.mail_filter_apply;
            state
                .throttle()
                .hit(
                    Scope::MailFilterApply,
                    &self.ctx.user_id.to_string(),
                    limit,
                    now,
                )
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Takes a contacts request from the person's rate limit of its kind
        /// (`mail_contacts`, `mail_contacts_complete` or `mail_contacts_sync`).
        /// Called first thing, before any id or the body is looked at, so
        /// every request counts, also one that only probes ids.
        ///
        /// # Errors
        ///
        /// `429 rate_limited`.
        pub fn count_contacts(
            &self,
            kind: super::super::contacts::Counted,
        ) -> Result<(), AppError> {
            use super::super::contacts::Counted;
            let state = &self.ctx.state;
            let now = state.clock().now();
            let policies = &state.throttle().policies;
            let (scope, limit) = match kind {
                Counted::Read => (Scope::MailContacts, policies.mail_contacts),
                Counted::Complete => (Scope::MailContactsComplete, policies.mail_contacts_complete),
                Counted::Sync => (Scope::MailContactsSync, policies.mail_contacts_sync),
                Counted::Write => (Scope::MailContactsWrite, policies.mail_contacts_write),
                Counted::Recipients => (
                    Scope::MailContactsRecipients,
                    policies.mail_contacts_recipients,
                ),
                Counted::Duplicates => (
                    Scope::MailContactsDuplicates,
                    policies.mail_contacts_duplicates,
                ),
            };
            state
                .throttle()
                .hit(scope, &self.ctx.user_id.to_string(), limit, now)
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Counts one calendar request towards its window (`sync`: starting a
        /// calendar sync; else a read or show/hide), before anything else is
        /// looked at.
        ///
        /// # Errors
        ///
        /// `rate_limited` once the window is full.
        pub fn count_calendar(&self, sync: bool) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let policies = &state.throttle().policies;
            let (scope, limit) = if sync {
                (Scope::MailCalendarSync, policies.mail_calendar_sync)
            } else {
                (Scope::MailCalendar, policies.mail_calendar)
            };
            state
                .throttle()
                .hit(scope, &self.ctx.user_id.to_string(), limit, now)
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Counts one calendar change towards `mail_calendar_write`, before
        /// anything else is looked at.
        ///
        /// # Errors
        ///
        /// `rate_limited` once the window is full.
        pub fn count_calendar_write(&self) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let limit = state.throttle().policies.mail_calendar_write;
            state
                .throttle()
                .hit(
                    Scope::MailCalendarWrite,
                    &self.ctx.user_id.to_string(),
                    limit,
                    now,
                )
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Counts one busy-time question towards `mail_calendar_free_busy`,
        /// before anything else is looked at.
        ///
        /// # Errors
        ///
        /// `rate_limited` once the window is full.
        pub fn count_calendar_free_busy(&self) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let limit = state.throttle().policies.mail_calendar_free_busy;
            state
                .throttle()
                .hit(
                    Scope::MailCalendarFreeBusy,
                    &self.ctx.user_id.to_string(),
                    limit,
                    now,
                )
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Counts a mail action as running and takes a server-wide action permit
        /// (the request was counted by [`Self::count_action`]).
        ///
        /// # Errors
        ///
        /// `429 mail_busy` while the person has
        /// [`ACTIONS_PER_PERSON`](crate::mail::ACTIONS_PER_PERSON) actions running
        /// or all [`ACTIONS_SERVER_WIDE`](crate::mail::ACTIONS_SERVER_WIDE)
        /// permits are taken.
        pub fn begin_action(&self) -> Result<ActionSlot, AppError> {
            let state = &self.ctx.state;
            let user_id = self.ctx.user_id;
            let mut map = state
                .acting()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match super::claim_slot(
                &mut map,
                state.action_permits(),
                user_id,
                crate::mail::ACTIONS_PER_PERSON,
            ) {
                Ok(permit) => Ok(ActionSlot {
                    state: state.clone(),
                    user_id,
                    _permit: permit,
                }),
                Err(super::Busy::Person) => Err(super::super::send::mail_busy(
                    "Other changes to your mail are still being made. Wait a moment and try \
                     again.",
                )),
                Err(super::Busy::Server) => Err(super::super::send::mail_busy(
                    "The server is making many mail changes right now. Wait a moment and try \
                     again.",
                )),
            }
        }

        /// Checks that one more message to `recipients` recipients fits in the
        /// person's sending limits, without counting it.
        ///
        /// # Errors
        ///
        /// `429 rate_limited`.
        pub fn check_send_budget(&self, recipients: u32) -> Result<(), AppError> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let p = state.throttle().policies;
            let key = self.ctx.user_id.to_string();
            state
                .throttle()
                .check_n(Scope::MailSend, &key, p.mail_send, 1, now)
                .and_then(|()| {
                    state.throttle().check_n(
                        Scope::MailSendRecipients,
                        &key,
                        p.mail_send_recipients,
                        recipients,
                        now,
                    )
                })
                .map_err(|r| AppError::rate_limited(r.0))
        }

        /// Counts a message to `recipients` recipients against the person's
        /// sending limits.
        pub fn count_send(&self, recipients: u32) {
            let state = &self.ctx.state;
            let now = state.clock().now();
            let p = state.throttle().policies;
            let key = self.ctx.user_id.to_string();
            state
                .throttle()
                .count_n(Scope::MailSend, &key, p.mail_send, 1, now);
            state.throttle().count_n(
                Scope::MailSendRecipients,
                &key,
                p.mail_send_recipients,
                recipients,
                now,
            );
        }

        /// Records what became of this person's send with `key` on `account`.
        pub fn record_sent_copy(
            &self,
            account: AccountId,
            key: &str,
            copy: super::super::send::Recorded,
        ) {
            let state = &self.ctx.state;
            let now = state.clock().now();
            state
                .sent_copies()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(self.registry_key(account, key), copy, now);
        }

        /// What is recorded for this person's send with `key` on `account`
        /// (`None`: nothing, another person's, or expired).
        pub fn sent_copy(
            &self,
            account: AccountId,
            key: &str,
        ) -> Option<super::super::send::Recorded> {
            let state = &self.ctx.state;
            let now = state.clock().now();
            state
                .sent_copies()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&self.registry_key(account, key), now)
        }

        fn registry_key(&self, account: AccountId, key: &str) -> super::super::send::RegistryKey {
            (
                self.handle.owner().as_str().to_owned(),
                account.0,
                key.to_owned(),
            )
        }

        /// The mail server rejected the stored password of `account`: delete
        /// that stored password — compared by version — and end the person's
        /// Mailbox Login sessions created before this request. If another
        /// password is stored by then (a sign-in with a new password meanwhile),
        /// the refusal is about an old one: nothing is deleted, no session ends,
        /// `mail.password_refusal_stale` is recorded and the answer is a
        /// retryable `502 mail_server_unavailable`. Returns the error to answer
        /// with. `err` is the engine's refusal: when no
        /// password was stored ([`AuthDetail::NoSavedPassword`]: no mail server
        /// was asked) nothing is deleted or ended, and only the answer is given.
        /// Only for a request the person made: background sync never calls
        /// this ([`Self::background_password_refused`]).
        pub async fn password_rejected(&self, account: AccountId, err: &MailError) -> AppError {
            let used = self
                .ctx
                .versions
                .iter()
                .find(|(a, _)| *a == account.0)
                .map(|(_, v)| *v);
            self.handle_refusal(account, err, used, false).await
        }

        /// A Sync the person pressed joined a background sync of `account`
        /// that met a refused sign-in with the stored password of `version`
        /// (the one it started with, not the one this request read): as
        /// [`Self::password_rejected`] for that version, so a newer password
        /// stored meanwhile is kept; the audit entry says the login was a
        /// background one (`"background": true`).
        pub(crate) async fn joined_password_rejected(
            &self,
            account: AccountId,
            err: &MailError,
            version: i64,
        ) -> AppError {
            self.handle_refusal(account, err, Some(version), true).await
        }

        /// The version of the password stored for `account` now, if any.
        pub(crate) async fn stored_password_version(
            &self,
            account: AccountId,
        ) -> Result<Option<i64>, AppError> {
            let owner = self.handle.owner().as_str().to_owned();
            let versions = self
                .ctx
                .state
                .db()
                .call(move |c| store::mail_secret_versions(c, &owner))
                .await
                .map_err(AppError::from)?;
            Ok(versions
                .into_iter()
                .find(|(a, _)| *a == account.0)
                .map(|(_, v)| v))
        }

        /// [`Self::password_rejected`] for the stored password of version
        /// `used` (`None`: none was stored, nothing is deleted); `joined`
        /// marks a refusal met by a background sync a Sync joined.
        async fn handle_refusal(
            &self,
            account: AccountId,
            err: &MailError,
            used: Option<i64>,
            joined: bool,
        ) -> AppError {
            if err.auth == Some(AuthDetail::NoSavedPassword) {
                return self.password_rejected_answer(account).await;
            }
            let ctx = self.ctx.clone();
            let owner = self.handle.owner().as_str().to_owned();
            let now = ctx.state.clock().now();
            let done = ctx
                .state
                .db()
                .call({
                    let ctx = ctx.clone();
                    move |c| {
                        let tx = store::write_tx(c)?;
                        let secrets = match used {
                            Some(version) => store::delete_mail_account_secrets_if_version(
                                &tx, &owner, account.0, version,
                            )?,
                            None => 0,
                        };
                        if secrets == 0
                            && store::mail_secret_updated_at(&tx, &owner, account.0)?.is_some()
                        {
                            // Another password is stored than the one refused
                            // (stored since): the refusal is about an old one.
                            // Nothing is deleted and no session ends (a new
                            // Mailbox Login session is older than the password
                            // it stored, so a cut-off by time would end it).
                            audit_stale(&tx, &ctx, account, joined, now)?;
                            tx.commit()?;
                            return Ok(None);
                        }
                        // The refused password is gone now: the Mailbox Login
                        // sessions from before this request (to the second, as
                        // `created_at` is stored) signed in with it or an older
                        // one. A session that signed in since with a newer
                        // password stored one, so it never gets here (above).
                        // A shared mailbox, or somebody else's, signs nobody
                        // in: no session ends for it.
                        let signs_in = store::links::account_link(&tx, &owner, account.0)?
                            .is_none_or(|l| l.linked_by.is_own());
                        let sessions = if signs_in {
                            store::delete_user_method_sessions_before(
                                &tx,
                                ctx.user_id,
                                store::SESSION_METHOD_MAILBOX,
                                ctx.started.saturating_add(1),
                            )?
                        } else {
                            0
                        };
                        let mut details = serde_json::json!({
                            "passwordsDeleted": secrets,
                            "sessionsEnded": sessions,
                        });
                        if joined {
                            details["background"] = true.into();
                        }
                        store::audit(
                            &tx,
                            &NewAudit {
                                actor_user_id: Some(ctx.user_id),
                                actor: &ctx.user_email,
                                action: "mail.password_rejected",
                                client_ip: None,
                                details,
                            },
                            now,
                        )?;
                        tx.commit()?;
                        Ok(Some((secrets, sessions)))
                    }
                })
                .await;
            match done {
                Err(err) => AppError::from(err),
                Ok(None) => {
                    tracing::info!(
                        account = account.0,
                        "the mail server refused an older stored mailbox password; a newer one \
                         is stored, so nothing was deleted and no session ended"
                    );
                    stale_answer()
                }
                Ok(Some((secrets, sessions))) => {
                    tracing::info!(
                        account = account.0,
                        passwords_deleted = secrets,
                        sessions_ended = sessions,
                        "the mail server rejected a stored mailbox password"
                    );
                    self.password_rejected_answer(account).await
                }
            }
        }

        /// A Sync that joined a background sync met a refusal of a password
        /// older than the one stored now, ran again, and joined another such
        /// refusal: nothing is deleted and no session ends; recorded as
        /// `mail.password_refusal_stale` and answered with a retryable error.
        pub(crate) async fn stale_refusal(&self, account: AccountId) -> AppError {
            let ctx = self.ctx.clone();
            let now = ctx.state.clock().now();
            let done = ctx
                .state
                .db()
                .call({
                    let ctx = ctx.clone();
                    move |c| audit_stale(c, &ctx, account, true, now)
                })
                .await;
            if let Err(err) = done {
                return AppError::from(err);
            }
            stale_answer()
        }

        /// A background sync of `account` met a refused sign-in: nothing is
        /// deleted and no session ends (a mail server that refuses every login
        /// for a while must not wipe everyone's stored passwords unattended);
        /// the account is parked by the scheduler, and a Sync the person
        /// presses handles the refusal ([`Self::password_rejected`]). Recorded
        /// in the audit log as `mail.background_password_refused`, with the
        /// actor `background-sync` and the person as target, repeats of the
        /// same account merged.
        /// A failure to record it is logged by its kind only.
        pub(crate) async fn background_password_refused(
            &self,
            account: AccountId,
            err: &MailError,
        ) {
            let target = self.ctx.user_email.clone();
            let reason = match err.auth {
                Some(AuthDetail::CredentialsRefused) => "credentials_refused",
                _ => "refused",
            };
            let now = self.ctx.state.clock().now();
            let done = self
                .ctx
                .state
                .db()
                .call(move |c| {
                    store::audit_coalesced_for_account(
                        c,
                        &NewAudit {
                            actor_user_id: None,
                            actor: BACKGROUND_ACTOR,
                            action: "mail.background_password_refused",
                            client_ip: None,
                            details: serde_json::json!({
                                "target": target,
                                "account": account.0,
                                "reason": reason,
                            }),
                        },
                        &target,
                        account.0,
                        now,
                    )
                })
                .await;
            if let Err(err) = done {
                tracing::warn!(
                    error = %err,
                    "background sync: recording a refused password failed"
                );
            }
        }

        /// The answer to a request whose sync met a refused stored password.
        /// Only for the person's own mailbox are they told to sign in again: a
        /// shared one, or somebody else's, signs nobody in.
        async fn password_rejected_answer(&self, account: AccountId) -> AppError {
            let owner = self.handle.owner().as_str().to_owned();
            let link = match self
                .ctx
                .state
                .db()
                .call(move |c| store::links::account_link(c, &owner, account.0))
                .await
            {
                Ok(link) => link,
                Err(err) => return AppError::from(err),
            };
            let own = link.as_ref().is_none_or(|l| l.linked_by.is_own());
            if own && self.ctx.mailbox_session {
                AppError::new(
                    StatusCode::UNAUTHORIZED,
                    ErrorCode::Unauthenticated,
                    "Your mailbox password has changed. Sign in again with your new mailbox \
                     password.",
                )
            } else if link.is_some_and(|l| l.linked_by.through_app_password()) {
                AppError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ErrorCode::MailAuthenticationFailed,
                    "The mail server no longer accepts WeMailIt's app password for this \
                     mailbox. Connect the mailbox again.",
                )
            } else {
                AppError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ErrorCode::MailAuthenticationFailed,
                    "The mail server no longer accepts the saved mailbox password. Replace \
                     it in Settings, Mail Accounts, while signed in with your WeMailIt \
                     password, or sign in with your new mailbox password.",
                )
            }
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for MailAccess {
    type Rejection = AppError;

    fn from_request_parts(
        parts: &mut Parts,
        _: &S,
    ) -> impl std::future::Future<Output = Result<Self, Self::Rejection>> + Send {
        // Absent only if a mail handler were registered under another access class:
        // fail closed.
        std::future::ready(
            parts
                .extensions
                .get::<Self>()
                .cloned()
                .ok_or_else(AppError::unauthenticated),
        )
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub(super) fn not_found() -> AppError {
    AppError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "Not found.")
}

/// Maps an engine error to the API (see the table in `docs/development.md`).
/// `authentication_failed` is handled by the callers that know the account.
pub(super) fn mail_error(err: &MailError) -> AppError {
    if let Some(answer) = scheduled_sending(err) {
        return answer;
    }
    match err.code {
        MailCode::NotFound => not_found(),
        MailCode::InvalidInput => AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::ValidationFailed,
            "The request could not be carried out with these settings.",
        ),
        MailCode::AuthenticationFailed => AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::MailAuthenticationFailed,
            "The mail server did not accept the stored mailbox password.",
        ),
        MailCode::TooLarge => AppError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::MessageTooLarge,
            "This message is larger than this server downloads.",
        ),
        MailCode::Busy => AppError::Api {
            status: StatusCode::TOO_MANY_REQUESTS,
            body: ApiError {
                code: ErrorCode::RateLimited,
                message: "The mail server connection is busy. Wait a moment and try again."
                    .to_owned(),
                fields: None,
                retry_after_seconds: Some(5),
            },
        },
        MailCode::Timeout => AppError::new(
            StatusCode::GATEWAY_TIMEOUT,
            ErrorCode::MailServerTimeout,
            "The mail server did not answer in time.",
        ),
        MailCode::ConnectionFailed | MailCode::ServerRejected | MailCode::OutcomeUnknown => {
            AppError::new(
                StatusCode::BAD_GATEWAY,
                ErrorCode::MailServerUnavailable,
                "The mail server could not be reached or did not answer as expected.",
            )
        }
        _ => AppError::Internal(anyhow::anyhow!("mail engine error {}", err.code.as_str())),
    }
}

/// `409 conflict`: the draft or message is a scheduled message being sent from
/// Scheduled right now (re-review E4); nothing was done. Checked first by every
/// mapping of a send, save or move.
pub(super) fn scheduled_sending(err: &MailError) -> Option<AppError> {
    (err.field == Some(wemailit_core::SCHEDULED_SENDING_FIELD)).then(|| {
        AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "This message is being sent from Scheduled right now. Nothing else was done.",
        )
    })
}

/// Parses a path id. Anything that is not a positive number is "not found", like an
/// unknown or foreign id.
pub(super) fn parse_id(raw: &str) -> ApiResult<i64> {
    raw.parse::<i64>()
        .ok()
        .filter(|v| *v > 0 && raw.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(not_found)
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// A mail account of the signed-in person.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailAccountView {
    /// Account id.
    #[schema(example = "1")]
    pub id: String,
    /// Email address.
    pub email: String,
    /// Display name.
    pub display_name: String,
}

/// The special purpose of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailFolderRole {
    /// Inbox.
    Inbox,
    /// Sent messages.
    Sent,
    /// Drafts.
    Drafts,
    /// Deleted messages.
    Trash,
    /// Spam.
    Junk,
    /// Archive.
    Archive,
    /// All messages (virtual).
    All,
    /// Flagged messages (virtual).
    Flagged,
}

impl From<wemailit_core::FolderRole> for MailFolderRole {
    fn from(r: wemailit_core::FolderRole) -> Self {
        use wemailit_core::FolderRole as F;
        match r {
            F::Inbox => Self::Inbox,
            F::Sent => Self::Sent,
            F::Drafts => Self::Drafts,
            F::Trash => Self::Trash,
            F::Junk => Self::Junk,
            F::Archive => Self::Archive,
            F::All => Self::All,
            F::Flagged => Self::Flagged,
        }
    }
}

/// A folder.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailFolderView {
    /// Folder id.
    pub id: String,
    /// Account id.
    pub account_id: String,
    /// Full path for display, e.g. `Archive/2024`.
    pub name: String,
    /// Hierarchy delimiter, e.g. `/`.
    pub delimiter: Option<String>,
    /// Special purpose, if any.
    pub role: Option<MailFolderRole>,
    /// Whether it can hold messages.
    pub selectable: bool,
    /// Messages stored for it.
    pub total_count: u32,
    /// Unread messages stored for it.
    pub unread_count: u32,
    /// Last successful sync (Unix seconds), if any.
    pub last_synced_at: Option<i64>,
}

/// The view of a folder.
pub(super) fn folder_view(f: wemailit_core::Folder) -> MailFolderView {
    MailFolderView {
        id: f.id.0.to_string(),
        account_id: f.account_id.0.to_string(),
        name: f.name,
        delimiter: f.delimiter,
        role: f.role.map(Into::into),
        selectable: f.selectable,
        total_count: f.total_count,
        unread_count: f.unread_count,
        last_synced_at: f.last_synced_at,
    }
}

/// The view of an attachment.
pub(super) fn attachment_view(a: wemailit_core::Attachment) -> MailAttachmentView {
    MailAttachmentView {
        forwardable: wemailit_core::forwardable(&a),
        index: a.index,
        filename: a.filename,
        content_type: a.content_type,
        size: a.size,
        inline: a.inline,
        content_id: a.content_id.filter(|_| a.inline),
    }
}

/// An email address with an optional name.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MailAddressView {
    /// Display name.
    pub name: Option<String>,
    /// Address.
    pub address: String,
}

pub(super) fn addresses(list: &[wemailit_core::EmailAddress]) -> Vec<MailAddressView> {
    list.iter()
        .map(|a| MailAddressView {
            name: a.name.clone(),
            address: a.address.clone(),
        })
        .collect()
}

/// One conversation in a list.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // one per marker the list shows
pub struct ConversationSummaryView {
    /// Conversation id.
    pub id: String,
    /// Subject.
    pub subject: Option<String>,
    /// People in it.
    pub participants: Vec<MailAddressView>,
    /// Messages.
    pub message_count: u32,
    /// Unread messages.
    pub unread_count: u32,
    /// Any message flagged.
    pub flagged: bool,
    /// Any message replied to (`\Answered`, set by WeMailIt after a reply or by
    /// another mail program).
    pub answered: bool,
    /// Any message forwarded (the `$Forwarded` keyword).
    pub forwarded: bool,
    /// Any message with attachments.
    pub has_attachments: bool,
    /// Date of the newest message (Unix seconds).
    pub latest_date: Option<i64>,
    /// Start of the newest message's text.
    pub snippet: Option<String>,
    /// The IMAP keywords of its messages **in this folder** (tags, and other
    /// mail programs' marks), without system flags; the web app shows those
    /// that are keywords of your tags (compare without case). Empty in the
    /// Drafts folder.
    pub keywords: Vec<String>,
    /// In the account's Drafts folder only, where every row is one draft
    /// message (two drafts of one conversation are two rows; key them by
    /// `draft.messageId`): the draft, to open with `GET
    /// /mail/messages/{messageId}/draft`. Copies WeMailIt replaced but could
    /// not remove are not listed. Left out elsewhere.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<DraftEntryView>,
}

/// A draft row of the Drafts folder.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DraftEntryView {
    /// The draft message.
    pub message_id: String,
    /// Its subject.
    pub subject: Option<String>,
    /// Its first recipients (at most 5).
    pub to: Vec<MailAddressView>,
    /// Its message was sent, yet the draft is still here: `kept_here` (the
    /// copy in Sent was not saved, so this is the copy of what was sent:
    /// "Sent · Kept Here"), `removing` (removed at the next sync: "Sent ·
    /// Removing") or `in_sent` (Save To Sent put the message in Sent, but the
    /// draft stays because it changed elsewhere; never retried: "Sent · Now In
    /// Sent"). `null` for a draft not sent.
    pub sent: Option<DraftSentView>,
    /// With `kept_here`: the message as it was sent is kept here, so it can
    /// still be saved in Sent (`POST /mail/messages/{messageId}/draft/save-to-sent`,
    /// Save To Sent). `false` otherwise.
    pub sent_copy_missing: bool,
}

/// See [`DraftEntryView::sent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftSentView {
    /// The copy in Sent was not saved; the draft stays.
    KeptHere,
    /// Being removed; tried again at the next sync.
    Removing,
    /// In Sent now (Save To Sent); the draft stays as it changed elsewhere.
    InSent,
}

/// A page of conversations, newest first.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConversationPageView {
    /// The conversations.
    pub items: Vec<ConversationSummaryView>,
    /// Conversations in the folder.
    pub total: u32,
    /// Skipped.
    pub offset: u32,
    /// Page size.
    pub limit: u32,
}

/// Message flags.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[allow(clippy::struct_excessive_bools)] // mirrors the IMAP flags one to one
pub struct MailFlagsView {
    /// Read.
    pub seen: bool,
    /// Replied to (`\Answered`).
    pub answered: bool,
    /// Flagged.
    pub flagged: bool,
    /// A draft.
    pub draft: bool,
    /// Forwarded (the `$Forwarded` keyword).
    pub forwarded: bool,
    /// Its IMAP keywords (tags, and other mail programs' marks), without
    /// system flags and marks such as `$Forwarded` or `$Junk`.
    pub keywords: Vec<String>,
}

/// One message (metadata only).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailMessageView {
    /// Message id.
    pub id: String,
    /// Folder id.
    pub folder_id: String,
    /// Date (Unix seconds).
    pub date: Option<i64>,
    /// Subject.
    pub subject: Option<String>,
    /// Sender(s).
    pub from: Vec<MailAddressView>,
    /// To.
    pub to: Vec<MailAddressView>,
    /// Cc.
    pub cc: Vec<MailAddressView>,
    /// Flags.
    pub flags: MailFlagsView,
    /// Has attachments.
    pub has_attachments: bool,
    /// Holds a calendar invitation (a `text/calendar` part, as the mail
    /// server's structure of the message says). Left out when not known yet
    /// (a message stored before this was read): ask the invitation route.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_invitation: Option<bool>,
    /// Start of the text.
    pub snippet: Option<String>,
    /// Size in bytes.
    pub size: u32,
}

/// A conversation with its messages, oldest first.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConversationView {
    /// Conversation id.
    pub id: String,
    /// Account id.
    pub account_id: String,
    /// Messages, oldest first.
    pub messages: Vec<MailMessageView>,
}

/// An attachment (metadata). Download it with `GET
/// /mail/messages/{messageId}/attachments/{index}`.
///
/// `filename` and `contentType` are the sender's: show them as text only.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailAttachmentView {
    /// Position among the message's attachments (0-based), the `index` of the
    /// download route.
    pub index: u32,
    /// File name.
    pub filename: Option<String>,
    /// MIME type.
    pub content_type: String,
    /// Size in bytes.
    pub size: u64,
    /// Shown inline (e.g. an embedded image).
    pub inline: bool,
    /// Can be sent along with a forward (`forwardAttachments` of `POST
    /// /mail/accounts/{accountId}/send`): every part is. A picture the HTML
    /// shows by `cid:` (inline with a `Content-ID`) goes along as an
    /// ordinary file.
    pub forwardable: bool,
    /// Its `Content-ID` (without angle brackets) when it is shown inline by
    /// `cid:`, else `null`. The sender's text. The composer finds the
    /// pictures in the text of a saved draft by it (`keptPictures`).
    pub content_id: Option<String>,
}

/// The text of a message.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageBodyView {
    /// Message id.
    pub message_id: String,
    /// The plain text: the text part, or, for a message with only an HTML part,
    /// its text as converted by the server. Show it as text, never as HTML. This
    /// is also what Reply and Forward quote.
    pub text: Option<String>,
    /// The message also (or only) has an HTML part. The HTML itself is never
    /// returned here; see `html`.
    pub has_html: bool,
    /// How the HTML part can be shown, when there is one: the sanitised document
    /// is at `GET /mail/messages/{messageId}/html`, to be loaded only into a
    /// sandboxed frame.
    pub html: Option<MessageHtmlView>,
    /// Attachments.
    pub attachments: Vec<MailAttachmentView>,
}

/// Whether a message's HTML can be shown, and what was left out of it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageHtmlView {
    /// `ready`: the frame document shows the sanitised HTML. Otherwise it
    /// shows the plain text with a notice, because the HTML is `too_large`,
    /// `too_complex`, `timed_out` (took too long to sanitise) or `unsafe`
    /// (could not be made safe), or the server was `busy` preparing other
    /// messages (the frame document tries again, and shows the text if the
    /// server is still busy).
    pub status: MessageHtmlStatus,
    /// Remote images that are not loaded (always blocked).
    pub remote_images_blocked: u32,
    /// Other images left out: missing or unsupported embedded images, or over
    /// the size limits.
    pub images_removed: u32,
}

/// See [`MessageHtmlView::status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MessageHtmlStatus {
    /// Shown as sanitised HTML.
    Ready,
    /// Larger than the limit; the text is shown.
    TooLarge,
    /// Too many elements or nested too deeply; the text is shown.
    TooComplex,
    /// Took longer than the time budget; the text is shown.
    TimedOut,
    /// Could not be made safe; the text is shown.
    Unsafe,
    /// The server's display slots were busy.
    Busy,
}

impl MessageHtmlView {
    fn not_shown(status: MessageHtmlStatus) -> Self {
        Self {
            status,
            remote_images_blocked: 0,
            images_removed: 0,
        }
    }

    /// The view of a status, `None` when the message has no HTML.
    pub(super) fn of(status: wemailit_core::HtmlStatus) -> Option<Self> {
        use wemailit_core::{HtmlProblem, HtmlStatus};
        Some(match status {
            HtmlStatus::NoHtml => return None,
            HtmlStatus::Shown {
                remote_images_blocked,
                images_removed,
            } => Self {
                status: MessageHtmlStatus::Ready,
                remote_images_blocked,
                images_removed,
            },
            HtmlStatus::NotShown(problem) => Self::not_shown(match problem {
                HtmlProblem::TooLarge => MessageHtmlStatus::TooLarge,
                HtmlProblem::TooComplex => MessageHtmlStatus::TooComplex,
                HtmlProblem::TimedOut => MessageHtmlStatus::TimedOut,
                HtmlProblem::Unsafe => MessageHtmlStatus::Unsafe,
            }),
        })
    }
}

/// Whether a sync finished within the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncStatus {
    /// Finished; the counts are filled in.
    Completed,
    /// Still running in the background; fetch the lists again later.
    Running,
}

/// The result of a sync request.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncResultView {
    /// Finished or still running.
    pub status: SyncStatus,
    /// New messages stored.
    pub new_messages: u32,
    /// Folders that failed (they are retried next time).
    pub failed_folders: u32,
    /// The sync stopped early (time budget or message cap); the next continues.
    pub partial: bool,
}

/// Paging of `GET /mail/folders/{folderId}/conversations`.
#[derive(Debug, IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation only; the query is parsed by `paging`
pub struct PageParams {
    /// Conversations to skip. Default 0.
    offset: Option<u32>,
    /// Page size, 1–500. Default 50.
    limit: Option<u32>,
}

pub(super) fn paging(query: Option<&str>) -> ApiResult<Paging> {
    let mut paging = Paging {
        offset: 0,
        limit: DEFAULT_PAGE,
    };
    for (k, v) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        let parsed = v.parse::<u32>().ok();
        match (k.as_ref(), parsed) {
            ("offset", Some(n)) => paging.offset = n,
            ("limit", Some(n)) if (1..=Paging::MAX_LIMIT).contains(&n) => paging.limit = n,
            ("offset" | "limit", _) => {
                let mut e = crate::settings::Errors::default();
                e.add(
                    k.into_owned(),
                    "invalid",
                    "Use a whole number (limit: 1 to 500).",
                );
                return Err(AppError::validation(e.into_vec()));
            }
            _ => {}
        }
    }
    Ok(paging)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// The signed-in person's mail accounts.
#[utoipa::path(
    get,
    path = "/mail/accounts",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "Accounts", body = [MailAccountView]),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`)", body = ApiError),
    )
)]
pub async fn accounts(mail: MailAccess) -> ApiResult<Json<Vec<MailAccountView>>> {
    let list = mail.mail().accounts().await.map_err(|e| mail_error(&e))?;
    Ok(Json(
        list.into_iter()
            .map(|a| MailAccountView {
                id: a.id.0.to_string(),
                email: a.config.email,
                display_name: a.config.display_name,
            })
            .collect(),
    ))
}

/// Folders of one account.
#[utoipa::path(
    get,
    path = "/mail/accounts/{accountId}/folders",
    tag = "mail",
    security(("session" = [])),
    params(("accountId" = String, Path, description = "Account id")),
    responses(
        (status = 200, description = "Folders", body = [MailFolderView]),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`)", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours", body = ApiError),
    )
)]
pub async fn folders(
    mail: MailAccess,
    Path(account): Path<String>,
) -> ApiResult<Json<Vec<MailFolderView>>> {
    let id = AccountId(parse_id(&account)?);
    let list = mail
        .mail()
        .list_folders(id)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(list.into_iter().map(folder_view).collect()))
}

/// One page of conversations in a folder, newest first.
#[utoipa::path(
    get,
    path = "/mail/folders/{folderId}/conversations",
    tag = "mail",
    security(("session" = [])),
    params(("folderId" = String, Path, description = "Folder id"), PageParams),
    responses(
        (status = 200, description = "Conversations", body = ConversationPageView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`)", body = ApiError),
        (status = 404, description = "`not_found`: no such folder of yours", body = ApiError),
        (status = 422, description = "`validation_failed`: bad `offset` or `limit`", body = ApiError),
    )
)]
pub async fn conversations(
    mail: MailAccess,
    Path(folder): Path<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<ConversationPageView>> {
    let id = FolderId(parse_id(&folder)?);
    let paging = paging(query.as_deref())?;
    let page = mail
        .mail()
        .list_conversations(id, paging)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(ConversationPageView {
        items: page
            .items
            .into_iter()
            .map(|c| ConversationSummaryView {
                id: c.id.0.to_string(),
                subject: c.subject,
                participants: addresses(&c.participants),
                message_count: c.message_count,
                unread_count: c.unread_count,
                flagged: c.flagged,
                answered: c.answered,
                forwarded: c.forwarded,
                has_attachments: c.has_attachments,
                latest_date: c.latest_date,
                snippet: c.snippet,
                keywords: c.keywords,
                draft: c.draft.map(|d| DraftEntryView {
                    message_id: d.message.0.to_string(),
                    subject: d.subject,
                    to: addresses(&d.to),
                    sent: d.sent.map(|s| match s {
                        wemailit_core::DraftSentState::KeptHere => DraftSentView::KeptHere,
                        wemailit_core::DraftSentState::InSent => DraftSentView::InSent,
                        _ => DraftSentView::Removing,
                    }),
                    sent_copy_missing: d.sent_copy_missing,
                }),
            })
            .collect(),
        total: page.total,
        offset: page.paging.offset,
        limit: page.paging.limit,
    }))
}

/// A conversation with its messages (metadata), oldest first.
#[utoipa::path(
    get,
    path = "/mail/conversations/{conversationId}",
    tag = "mail",
    security(("session" = [])),
    params(("conversationId" = String, Path, description = "Conversation id")),
    responses(
        (status = 200, description = "The conversation", body = ConversationView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`)", body = ApiError),
        (status = 404, description = "`not_found`: no such conversation of yours", body = ApiError),
    )
)]
pub async fn conversation(
    mail: MailAccess,
    Path(conversation): Path<String>,
) -> ApiResult<Json<ConversationView>> {
    let id = ConversationId(parse_id(&conversation)?);
    let c = mail
        .mail()
        .conversation(id)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(ConversationView {
        id: c.id.0.to_string(),
        account_id: c.account_id.0.to_string(),
        messages: c
            .messages
            .into_iter()
            .map(|m| MailMessageView {
                id: m.id.0.to_string(),
                folder_id: m.folder_id.0.to_string(),
                date: m.date,
                subject: m.subject,
                from: addresses(&m.from),
                to: addresses(&m.to),
                cc: addresses(&m.cc),
                flags: MailFlagsView {
                    seen: m.flags.seen,
                    answered: m.flags.answered,
                    flagged: m.flags.flagged,
                    draft: m.flags.draft,
                    forwarded: m.flags.forwarded(),
                    keywords: m
                        .flags
                        .keywords
                        .iter()
                        .filter(|k| !wemailit_core::tags::is_system_keyword(k))
                        .cloned()
                        .collect(),
                },
                has_attachments: m.has_attachments,
                has_invitation: m.has_invitation,
                snippet: m.snippet,
                size: m.size,
            })
            .collect(),
    }))
}

/// The text of a message (downloaded from the mail server on first use), and
/// whether its HTML can be shown. The HTML itself is never returned here: the
/// sanitised document is at `GET /mail/messages/{messageId}/html`.
#[utoipa::path(
    get,
    path = "/mail/messages/{messageId}/body",
    tag = "mail",
    security(("session" = [])),
    params(("messageId" = String, Path, description = "Message id")),
    responses(
        (status = 200, description = "The message text", body = MessageBodyView),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session (the session has ended)", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`)", body = ApiError),
        (status = 404, description = "`not_found`: no such message of yours", body = ApiError),
        (status = 413, description = "`message_too_large`", body = ApiError),
        (status = 422, description = "`mail_authentication_failed`: the mail server rejected the stored password", body = ApiError),
        (status = 429, description = "`rate_limited`: the mail connections are busy", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn body(
    mail: MailAccess,
    Path(message): Path<String>,
) -> ApiResult<Json<MessageBodyView>> {
    let id = MessageId(parse_id(&message)?);
    // The single owner-scoped lookup; also tells which account a rejected password
    // belongs to.
    let summary = mail.mail().message(id).await.map_err(|e| mail_error(&e))?;
    let body = match mail.mail().fetch_body(id).await {
        Ok(b) => b,
        Err(e) if e.code == MailCode::AuthenticationFailed => {
            return Err(mail.password_rejected(summary.account_id, &e).await);
        }
        Err(e) => return Err(mail_error(&e)),
    };
    // Sanitised here for the status and the counts; the outcome is remembered
    // by the engine, so the frame document that follows does not sanitise
    // again.
    let html = if body.html.is_some() {
        match mail.mail().html_status(id).await {
            Ok(status) => MessageHtmlView::of(status),
            Err(e) if e.code == MailCode::Busy => {
                Some(MessageHtmlView::not_shown(MessageHtmlStatus::Busy))
            }
            Err(e) if e.code == MailCode::AuthenticationFailed => {
                return Err(mail.password_rejected(summary.account_id, &e).await);
            }
            Err(e) => return Err(mail_error(&e)),
        }
    } else {
        None
    };
    Ok(Json(MessageBodyView {
        message_id: body.message_id.0.to_string(),
        text: body.text,
        has_html: body.html.is_some(),
        html,
        attachments: body.attachments.into_iter().map(attachment_view).collect(),
    }))
}

/// What a sync request asks for.
#[derive(Debug, Clone, Copy)]
enum SyncTarget {
    Account(AccountId),
    Folder(FolderId),
}

/// Starts a sync in the background and waits for it up to [`SYNC_WAIT`].
///
/// It runs in the person's sync slot ([`MailAccess::sync_pressed`]): a Sync of
/// an account that is syncing in the background joins that sync; a background
/// sync of another account makes way for it (as for a Sync of a folder).
async fn run_sync(mail: MailAccess, target: SyncTarget) -> ApiResult<Response> {
    if let SyncTarget::Account(id) = target {
        // Only for an account this session sees, before it waits for or joins
        // anything: a background sync may cover accounts that another session
        // of the person reaches.
        mail.mail()
            .list_folders(id)
            .await
            .map_err(|e| mail_error(&e))?;
    }
    let task_mail = mail.clone();
    let task = tokio::spawn(async move {
        match target {
            SyncTarget::Account(id) => account_sync(&task_mail, id).await,
            SyncTarget::Folder(id) => folder_sync(&task_mail, id).await,
        }
    });
    match tokio::time::timeout(SYNC_WAIT, task).await {
        Ok(Ok(Ok(view))) => Ok(Json(view).into_response()),
        Ok(Ok(Err(err))) => Err(err),
        Ok(Err(join)) => Err(AppError::Internal(anyhow::anyhow!(
            "sync task failed: {join}"
        ))),
        Err(_) => Ok((
            StatusCode::ACCEPTED,
            Json(SyncResultView {
                status: SyncStatus::Running,
                new_messages: 0,
                failed_folders: 0,
                partial: false,
            }),
        )
            .into_response()),
    }
}

/// The view of a finished account sync.
fn account_sync_view(r: &wemailit_core::AccountSyncReport) -> SyncResultView {
    SyncResultView {
        status: SyncStatus::Completed,
        new_messages: r.folders.iter().map(|f| f.new_messages).sum(),
        failed_folders: u32::try_from(r.failed.len()).unwrap_or(u32::MAX),
        partial: !r.deferred.is_empty() || r.folders.iter().any(|f| f.partial),
    }
}

/// A Sync of account `id` pressed by the person. It runs in their sync slot,
/// or, while a background sync of the account runs, waits for that sync and
/// answers with its result as if it had run it. Either way the result is
/// handled the same: a refused stored password as on any request
/// ([`MailAccess::password_rejected`], which the background sync never does
/// itself; for a joined one, the password the background sync started with,
/// [`MailAccess::joined_password_rejected`]), and a success pushes the
/// account's next background sync on. A joined refusal of a password older
/// than the one stored now deletes nothing: the Sync runs itself (once, not
/// taken from the rate limit again).
async fn account_sync(mail: &MailAccess, id: AccountId) -> Result<SyncResultView, AppError> {
    let handle = mail.mail();
    let run = |slot: SyncSlot| async move {
        let _slot = slot;
        handle.sync_account(id).await
    };
    let mut pressed = mail.sync_pressed(Some(id), run).await?;
    let mut again = true;
    loop {
        let (result, joined) = match pressed {
            PressedSync::Ran(result) => (result, None),
            PressedSync::Joined(shared) => (shared.result, Some(shared.version)),
        };
        return match result {
            Ok(report) => {
                mail.report_manual_sync(id);
                Ok(account_sync_view(&report))
            }
            Err(e) if e.code == MailCode::AuthenticationFailed => match joined {
                None => Err(mail.password_rejected(id, &e).await),
                Some(refused) => {
                    let stored = mail.stored_password_version(id).await?;
                    match JoinedRefusal::of(refused, stored) {
                        JoinedRefusal::Stale if again => {
                            again = false;
                            pressed = mail.sync_in_slot(Some(id), run).await?;
                            continue;
                        }
                        // Again stale (a third password): nothing is deleted
                        // and no session ends.
                        JoinedRefusal::Stale => Err(mail.stale_refusal(id).await),
                        JoinedRefusal::Handle(version) => {
                            Err(mail.joined_password_rejected(id, &e, version).await)
                        }
                    }
                }
            },
            Err(e) => Err(mail_error(&e)),
        };
    }
}

/// A Sync of folder `id` pressed by the person, in their sync slot (a
/// background sync gives way first).
async fn folder_sync(mail: &MailAccess, id: FolderId) -> Result<SyncResultView, AppError> {
    let handle = mail.mail();
    let result = match mail
        .sync_pressed(None, |slot| async move {
            let _slot = slot;
            handle.sync_folder(id).await
        })
        .await?
    {
        PressedSync::Ran(result) => result,
        // A folder Sync never joins.
        PressedSync::Joined(_) => {
            return Err(AppError::Internal(anyhow::anyhow!(
                "a folder sync joined a background sync"
            )))
        }
    };
    match result {
        Ok(r) => Ok(SyncResultView {
            status: SyncStatus::Completed,
            new_messages: r.new_messages,
            failed_folders: 0,
            partial: r.partial,
        }),
        Err(e) if e.code == MailCode::AuthenticationFailed => {
            Err(match folder_account(handle, id).await {
                Some(account) => mail.password_rejected(account, &e).await,
                None => mail_error(&e),
            })
        }
        Err(e) => Err(mail_error(&e)),
    }
}

/// The account of one of the owner's folders.
async fn folder_account(
    handle: &wemailit_core::OwnerHandle,
    folder: FolderId,
) -> Option<AccountId> {
    for account in handle.accounts().await.ok()? {
        if let Ok(folders) = handle.list_folders(account.id).await {
            if folders.iter().any(|f| f.id == folder) {
                return Some(account.id);
            }
        }
    }
    None
}

/// Synchronise every folder of an account with the mail server.
///
/// Waits up to 20 seconds; a longer sync continues in the background (`202`).
#[utoipa::path(
    post,
    path = "/mail/accounts/{accountId}/sync",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "Account id")),
    responses(
        (status = 200, description = "Finished", body = SyncResultView),
        (status = 202, description = "Still running in the background", body = SyncResultView),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session (the session has ended), or when your session ended while this Sync waited for another (it did not run)", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours", body = ApiError),
        (status = 409, description = "`sync_in_progress`: a Sync of this account that you pressed earlier is still running or three Syncs of yours already wait (or, very unlikely, a background sync did not give way within 10 seconds, or three background syncs of the account that this Sync joined in a row ended without a result). A Sync of another account or folder that you pressed is waited for (at most three wait); a Sync of an account that is syncing in the background joins that sync and answers with its result; a background sync of another account gives way", body = ApiError),
        (status = 422, description = "`mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`, also when the mail server refused a password older than the one stored by then (nothing was deleted; try again)", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn sync_account(mail: MailAccess, Path(account): Path<String>) -> ApiResult<Response> {
    let id = AccountId(parse_id(&account)?);
    run_sync(mail, SyncTarget::Account(id)).await
}

/// Synchronise one folder with the mail server.
///
/// Waits up to 20 seconds; a longer sync continues in the background (`202`).
#[utoipa::path(
    post,
    path = "/mail/folders/{folderId}/sync",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("folderId" = String, Path, description = "Folder id")),
    responses(
        (status = 200, description = "Finished", body = SyncResultView),
        (status = 202, description = "Still running in the background", body = SyncResultView),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session (the session has ended), or when your session ended while this Sync waited for another (it did not run)", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such folder of yours", body = ApiError),
        (status = 409, description = "`sync_in_progress`: three Syncs of yours already wait, or, very unlikely, a background sync did not give way within 10 seconds. A Sync you pressed earlier is waited for (at most three wait); a background sync gives way", body = ApiError),
        (status = 422, description = "`mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`, also when the mail server refused a password older than the one stored by then (nothing was deleted; try again)", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn sync_folder(mail: MailAccess, Path(folder): Path<String>) -> ApiResult<Response> {
    let id = FolderId(parse_id(&folder)?);
    run_sync(mail, SyncTarget::Folder(id)).await
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

/// Counts one more running request of `user` in `map`, unless `max` are running.
fn count_in(map: &mut std::collections::HashMap<i64, usize>, user: i64, max: usize) -> bool {
    let n = map.entry(user).or_insert(0);
    if *n >= max {
        return false;
    }
    *n += 1;
    true
}

/// Uncounts one running request of `user` (see [`count_in`]).
fn count_out(map: &mut std::collections::HashMap<i64, usize>, user: i64) {
    if let Some(n) = map.get_mut(&user) {
        *n = n.saturating_sub(1);
        if *n == 0 {
            map.remove(&user);
        }
    }
}

/// Which limit refused a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Busy {
    /// The person has `max` running.
    Person,
    /// Every server-wide permit is taken.
    Server,
}

/// Counts one more running request of `user` in `map` (at most `max` per
/// person) and takes one of the server-wide `permits`; on refusal nothing is
/// counted. The caller undoes the count with [`count_out`] and drops the permit
/// when the request has ended.
fn claim_slot(
    map: &mut std::collections::HashMap<i64, usize>,
    permits: &std::sync::Arc<tokio::sync::Semaphore>,
    user: i64,
    max: usize,
) -> Result<tokio::sync::OwnedSemaphorePermit, Busy> {
    if !count_in(map, user, max) {
        return Err(Busy::Person);
    }
    permits.clone().try_acquire_owned().map_err(|_| {
        count_out(map, user);
        Busy::Server
    })
}

/// Stops a search's store work when dropped (the request ended, or was dropped
/// because the client went away).
struct CancelOnDrop(wemailit_core::SearchControl);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Default page size of `POST /mail/search`.
pub const DEFAULT_SEARCH_PAGE: u32 = 50;

/// One conversation a search found, with the account and the folder of its
/// newest matching message.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // one per marker the list shows
pub struct SearchResultView {
    /// Conversation id.
    pub id: String,
    /// Account id.
    pub account_id: String,
    /// Folder of the newest matching message.
    pub folder_id: String,
    /// Subject.
    pub subject: Option<String>,
    /// People in it.
    pub participants: Vec<MailAddressView>,
    /// Messages (Junk and Trash are counted apart from the other folders).
    pub message_count: u32,
    /// Unread messages.
    pub unread_count: u32,
    /// Any message flagged.
    pub flagged: bool,
    /// Any message replied to (`\Answered`).
    pub answered: bool,
    /// Any message forwarded (`$Forwarded`).
    pub forwarded: bool,
    /// Any message with attachments.
    pub has_attachments: bool,
    /// Date of the newest message (Unix seconds).
    pub latest_date: Option<i64>,
    /// Start of the newest message's text.
    pub snippet: Option<String>,
    /// The IMAP keywords of its messages in `folderId` (tags, and other mail
    /// programs' marks), without system flags; the web app shows those that
    /// are keywords of your tags (compare without case).
    pub keywords: Vec<String>,
    /// How many of its messages match ("2 of 5 match"; a tag list counts
    /// every message).
    pub matched_messages: u32,
    /// How many folders its messages are in (Junk and Trash apart from the
    /// others), for "+1 folder".
    pub folder_count: u32,
}

/// How complete and fresh the stored copy of one searched account is: a
/// search finds only what was synced (design/mockups/search.html D19, D20).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchedAccountView {
    /// Account id.
    pub account_id: String,
    /// Folders searched in it.
    pub folders: u32,
    /// Of those, folders never synced yet: their mail is not found.
    pub unsynced_folders: u32,
    /// The oldest last sync among the searched folders that synced (Unix
    /// seconds): the mail searched is at least this fresh.
    pub synced_up_to: Option<i64>,
    /// When the account last synced (Unix seconds).
    pub last_synced: Option<i64>,
    /// Messages listed (stored) in the searched folders.
    pub stored_messages: u64,
    /// About how many messages the mail server holds in them (as each folder
    /// was last opened by a sync); `null` while not known. With
    /// `storedMessages`: "12,400 of about 30,000 messages listed" (D20).
    pub server_messages: Option<u64>,
    /// What the last sync found: `connected`, `password_needed` (the mail
    /// server refused the saved password) or `cannot_connect`; `null` when
    /// nothing was recorded.
    pub sync_state: Option<String>,
    /// When `syncState` was recorded (Unix seconds).
    pub sync_state_at: Option<i64>,
}

/// A page of search results, the conversation with the newest matching message
/// first.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchPageView {
    /// The conversations.
    pub items: Vec<SearchResultView>,
    /// All conversations that match (counted in full, though no page reaches
    /// past the first 1,000).
    pub total: u32,
    /// Skipped.
    pub offset: u32,
    /// Page size.
    pub limit: u32,
    /// For a search: each searched account's sync state (empty for a tag
    /// list).
    pub accounts: Vec<SearchedAccountView>,
}

/// The order of search results.
#[derive(Debug, Clone, Copy, Default, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchSortView {
    /// Newest matching message first (default).
    #[default]
    Newest,
    /// Oldest first.
    Oldest,
}

/// The body of `POST /mail/search`. The words travel in the body, not the URL,
/// so a reverse proxy's access log (which records URLs) never sees them.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchRequest {
    /// The words to look for: at most 200 characters and 10 words. Taken as
    /// plain words (no operators). Every word must match; the last one also
    /// matches the start of a longer word. Case and accents are ignored.
    /// Required unless a filter is set (then: every message matching the
    /// filters).
    #[serde(default)]
    pub q: Option<String>,
    /// Only this account of yours. Default: all of them.
    #[serde(default)]
    pub account_id: Option<String>,
    /// Only this folder of yours (it may be Junk or Trash). Default: every
    /// folder except Junk and Trash.
    #[serde(default)]
    pub folder_id: Option<String>,
    /// Also search Junk and Trash (with no `folderId`). Default false.
    #[serde(default)]
    pub include_junk_and_trash: Option<bool>,
    /// Filter: a sender's name or address contains this text (at most 200
    /// characters; ASCII letters without regard to case; never a pattern).
    #[serde(default)]
    pub from: Option<String>,
    /// Filter: a `To` or `Cc` recipient's name or address contains this text.
    #[serde(default)]
    pub sent_to: Option<String>,
    /// Filter: the subject contains each of these words (at most 10).
    #[serde(default)]
    pub subject: Option<String>,
    /// Filter: the message's date is at or after this time (Unix seconds).
    #[serde(default)]
    pub after: Option<i64>,
    /// Filter: the message's date is before this time (Unix seconds).
    #[serde(default)]
    pub before: Option<i64>,
    /// Filter: the message has attachments (the list's marker).
    #[serde(default)]
    pub has_attachment: Option<bool>,
    /// Filter: the message is unread.
    #[serde(default)]
    pub unread: Option<bool>,
    /// Filter: the message is flagged.
    #[serde(default)]
    pub flagged: Option<bool>,
    /// Filter: the message carries one of these keywords (your tags'
    /// keywords; at most 100).
    #[serde(default)]
    pub keywords: Option<Vec<String>>,
    /// Filter: the message is in one of these folders of yours (at most 50;
    /// Junk and Trash may be named).
    #[serde(default)]
    pub folder_ids: Option<Vec<String>>,
    /// The order. Default `newest`.
    #[serde(default)]
    pub sort: Option<SearchSortView>,
    /// Conversations to skip. Default 0; below 1,000 (no page reaches past
    /// the first 1,000 results).
    #[serde(default)]
    pub offset: Option<u32>,
    /// Page size, 1–100. Default 50.
    #[serde(default)]
    pub limit: Option<u32>,
}

fn search_problem(code: &str, message: &str) -> AppError {
    let mut e = crate::settings::Errors::default();
    e.add("q", code, message);
    AppError::validation(e.into_vec())
}

/// Checks the body of `POST /mail/search`. A malformed account or folder id is
/// "not found", like an unknown or foreign one.
fn search_request(body: SearchRequest, max_page: u32) -> ApiResult<SearchQuery> {
    let mut search = SearchQuery::new("");
    search.paging = Paging {
        offset: body.offset.unwrap_or(0),
        limit: DEFAULT_SEARCH_PAGE.min(max_page),
    };
    if let Some(account) = &body.account_id {
        search.account = Some(AccountId(parse_id(account)?));
    }
    if let Some(folder) = &body.folder_id {
        search.folder = Some(FolderId(parse_id(folder)?));
    }
    match body.limit {
        None => {}
        Some(n) if (1..=max_page).contains(&n) => search.paging.limit = n,
        Some(_) => {
            let mut e = crate::settings::Errors::default();
            e.add(
                "limit",
                "invalid",
                format!("Use a whole number (limit: 1 to {max_page})."),
            );
            return Err(AppError::validation(e.into_vec()));
        }
    }
    if search.paging.offset >= wemailit_core::SEARCH_MAX_RESULTS {
        let mut e = crate::settings::Errors::default();
        e.add(
            "offset",
            "too_far",
            format!(
                "Only the first {} results can be shown. Add words or filters.",
                wemailit_core::SEARCH_MAX_RESULTS
            ),
        );
        return Err(AppError::validation(e.into_vec()));
    }
    search.include_junk_and_trash = body.include_junk_and_trash.unwrap_or(false);
    search.sort = match body.sort.unwrap_or_default() {
        SearchSortView::Newest => wemailit_core::SearchSort::Newest,
        SearchSortView::Oldest => wemailit_core::SearchSort::Oldest,
    };
    let filters = &mut search.filters;
    filters.from = body.from;
    filters.sent_to = body.sent_to;
    filters.subject = body.subject;
    filters.after = body.after;
    filters.before = body.before;
    filters.has_attachment = body.has_attachment.unwrap_or(false);
    filters.unread = body.unread.unwrap_or(false);
    filters.flagged = body.flagged.unwrap_or(false);
    if let Some(keywords) = body.keywords.filter(|k| !k.is_empty()) {
        if keywords.len() > wemailit_core::SEARCH_MAX_KEYWORDS {
            return Err(filter_problem("keywords"));
        }
        filters.keywords = Some(wemailit_core::KeywordFilter::AnyOf(keywords));
    }
    if let Some(folders) = body.folder_ids {
        if folders.len() > wemailit_core::SEARCH_MAX_FILTER_FOLDERS {
            return Err(filter_problem("folderIds"));
        }
        for folder in &folders {
            filters.folders.push(FolderId(parse_id(folder)?));
        }
    }
    // Blank text is a search only with a filter (then every message the
    // filters match). Blank filter texts are no filters.
    let blank = |t: &Option<String>| t.as_deref().is_none_or(|t| t.trim().is_empty());
    let any_filter = !blank(&filters.from)
        || !blank(&filters.sent_to)
        || !blank(&filters.subject)
        || filters.after.is_some()
        || filters.before.is_some()
        || filters.has_attachment
        || filters.unread
        || filters.flagged
        || filters.keywords.is_some()
        || !filters.folders.is_empty();
    match body.q {
        Some(t) if !t.trim().is_empty() => search.text = t,
        _ if any_filter => {}
        _ => return Err(search_problem("required", "Enter something to search for.")),
    }
    Ok(search)
}

/// A filter of `POST /mail/search` that names too many things.
fn filter_problem(field: &str) -> AppError {
    let mut e = crate::settings::Errors::default();
    e.add(field, "too_many", "This filter names too many things.");
    AppError::validation(e.into_vec())
}

/// The request field a core refusal of a search names (`search.from` →
/// `from`), `q` for the words.
fn search_field(field: Option<&'static str>) -> &'static str {
    match field {
        Some("search.from") => "from",
        Some("search.sent_to") => "sentTo",
        Some("search.subject") => "subject",
        Some("search.after") => "after",
        Some("search.keywords") => "keywords",
        Some("search.folders") => "folderIds",
        Some("search.offset") => "offset",
        _ => "q",
    }
}

/// Searches the mail the server has stored for you. It does not ask the mail
/// server, so mail that was not synced yet is not found. Looks at the subject,
/// the names and addresses of sender and recipients, the start of each
/// message's text, and the whole text of messages that were opened before
/// (while the server keeps them). Results are conversations, the one with the
/// newest matching message first.
///
/// The words travel in the body, so they are not part of the URL that a
/// reverse proxy logs; WeMailIt itself never logs or audits them. A `POST`
/// that changes nothing (it needs the CSRF token like every `POST`).
#[utoipa::path(
    post,
    path = "/mail/search",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = SearchRequest,
    responses(
        (status = 200, description = "The conversations found", body = SearchPageView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account or folder of yours (also one named in `folderIds`)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: `q` is missing with no filter set (`required`), `q`, `from`, `sentTo` or `subject` too long or with too many words (`too_long`), `after` not before `before` (`invalid`), too many `keywords` or `folderIds` (`too_many`), an `offset` of 1,000 or more (`too_far`), or the search takes too long (`too_broad`); or a bad `limit`", body = ApiError),
        (status = 429, description = "`rate_limited` (too many searches) or `mail_busy` (other searches of yours, or too many on the server, are still running)", body = ApiError),
    )
)]
pub async fn search(
    mail: MailAccess,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<SearchPageView>> {
    super::extract::require_json(&headers)?;
    let body: SearchRequest = super::extract::parse_json(&body)?;
    let limits = mail.limits();
    let request = search_request(body, limits.max_search_results)?;
    // The slot moves into the engine's store work and counts until that work
    // has ended; if this request is dropped (the client went away), the guard
    // stops the store query at its next progress check.
    let slot = mail.begin_search()?;
    request.control.hold(slot);
    let _cancel = CancelOnDrop(request.control.clone());
    let page = match mail.mail().search(request).await {
        Ok(page) => page,
        Err(e) if e.code == MailCode::InvalidInput => {
            let field = search_field(e.field);
            let message = match field {
                "q" | "from" | "sentTo" | "subject" => format!(
                    "Use at most {} characters and {} words.",
                    limits.max_search_chars, limits.max_search_words
                ),
                "after" => "The first day must come before the last day.".to_owned(),
                "offset" => format!(
                    "Only the first {} results can be shown. Add words or filters.",
                    wemailit_core::SEARCH_MAX_RESULTS
                ),
                _ => "This filter names too many things.".to_owned(),
            };
            let code = match field {
                "q" | "from" | "sentTo" | "subject" => "too_long",
                "after" => "invalid",
                "offset" => "too_far",
                _ => "too_many",
            };
            let mut errors = crate::settings::Errors::default();
            errors.add(field, code, message);
            return Err(AppError::validation(errors.into_vec()));
        }
        Err(e) if e.code == MailCode::Timeout => {
            return Err(search_problem(
                "too_broad",
                "This search takes too long. Add more words, or longer ones.",
            ));
        }
        Err(e) => return Err(mail_error(&e)),
    };
    Ok(Json(search_page_view(page)))
}

/// The view of a page of search (or tag list) results.
pub(super) fn search_page_view(page: wemailit_core::SearchPage) -> SearchPageView {
    SearchPageView {
        items: page
            .items
            .into_iter()
            .map(|r| {
                let c = r.conversation;
                SearchResultView {
                    id: c.id.0.to_string(),
                    account_id: r.account_id.0.to_string(),
                    folder_id: r.folder_id.0.to_string(),
                    subject: c.subject,
                    participants: addresses(&c.participants),
                    message_count: c.message_count,
                    unread_count: c.unread_count,
                    flagged: c.flagged,
                    answered: c.answered,
                    forwarded: c.forwarded,
                    has_attachments: c.has_attachments,
                    latest_date: c.latest_date,
                    snippet: c.snippet,
                    keywords: c.keywords,
                    matched_messages: r.matched_messages,
                    folder_count: r.folder_count,
                }
            })
            .collect(),
        total: page.total,
        offset: page.paging.offset,
        limit: page.paging.limit,
        accounts: page
            .accounts
            .into_iter()
            .map(|a| SearchedAccountView {
                account_id: a.account_id.0.to_string(),
                folders: a.folders,
                unsynced_folders: a.unsynced_folders,
                synced_up_to: a.synced_up_to,
                last_synced: a.last_synced,
                stored_messages: a.stored_messages,
                server_messages: a.server_messages,
                sync_state: a.outcome.map(|o| o.outcome.as_str().to_owned()),
                sync_state_at: a.outcome.map(|o| o.at),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A joined refusal is about the password the background sync started
    /// with: handled for that version while it is the one stored (or none
    /// is), stale (nothing deleted, the Sync runs itself) once a newer one is.
    #[test]
    fn a_joined_refusal_of_an_older_password_is_stale() {
        assert_eq!(JoinedRefusal::of(5, Some(5)), JoinedRefusal::Handle(5));
        assert_eq!(JoinedRefusal::of(5, None), JoinedRefusal::Handle(5));
        assert_eq!(JoinedRefusal::of(5, Some(9)), JoinedRefusal::Stale);
    }

    #[test]
    fn running_searches_are_counted_per_person() {
        let mut map = std::collections::HashMap::new();
        let max = crate::mail::SEARCHES_PER_PERSON;
        for _ in 0..max {
            assert!(count_in(&mut map, 1, max));
        }
        assert!(!count_in(&mut map, 1, max), "one more than the limit");
        assert!(count_in(&mut map, 2, max), "another person has their own");
        count_out(&mut map, 1);
        assert!(
            count_in(&mut map, 1, max),
            "a finished search frees its slot"
        );
        for _ in 0..max {
            count_out(&mut map, 1);
        }
        count_out(&mut map, 1);
        assert!(!map.contains_key(&1), "no entry is left behind");
        assert_eq!(map.get(&2), Some(&1));
    }

    /// The server-wide limit refuses a person who is under their own limit, and
    /// a refusal counts nothing.
    #[test]
    fn running_searches_are_limited_server_wide() {
        let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(
            crate::mail::SEARCHES_SERVER_WIDE,
        ));
        let mut map = std::collections::HashMap::new();
        let max = crate::mail::SEARCHES_PER_PERSON;
        let a = claim_slot(&mut map, &permits, 1, max).unwrap();
        let b = claim_slot(&mut map, &permits, 2, max).unwrap();
        assert_eq!(
            claim_slot(&mut map, &permits, 3, max).unwrap_err(),
            Busy::Server
        );
        assert!(!map.contains_key(&3), "a refused search is not counted");
        drop(a);
        count_out(&mut map, 1);
        let c = claim_slot(&mut map, &permits, 3, max).unwrap();
        assert_eq!(map.get(&3), Some(&1));
        drop((b, c));
        // Below the store's four reader connections.
        const { assert!(crate::mail::SEARCHES_SERVER_WIDE < 4) };
        // The per-person limit still applies first.
        let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(10));
        let mut map = std::collections::HashMap::new();
        let _held: Vec<_> = (0..max)
            .map(|_| claim_slot(&mut map, &permits, 1, max).unwrap())
            .collect();
        assert_eq!(
            claim_slot(&mut map, &permits, 1, max).unwrap_err(),
            Busy::Person
        );
        assert_eq!(permits.available_permits(), 10 - max);
    }

    fn body(json: serde_json::Value) -> SearchRequest {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn search_requests_are_checked() {
        let q = search_request(
            body(serde_json::json!({
                "q": "hello wörld", "accountId": "3", "folderId": "4", "offset": 5, "limit": 6
            })),
            100,
        )
        .unwrap();
        assert_eq!(q.text, "hello wörld");
        assert_eq!(q.account, Some(AccountId(3)));
        assert_eq!(q.folder, Some(FolderId(4)));
        assert_eq!((q.paging.offset, q.paging.limit), (5, 6));
        let q = search_request(body(serde_json::json!({ "q": "x" })), 100).unwrap();
        assert_eq!((q.paging.offset, q.paging.limit), (0, DEFAULT_SEARCH_PAGE));
        for bad in [
            serde_json::json!({ "q": "x", "accountId": "abc" }),
            serde_json::json!({ "q": "x", "folderId": "0" }),
            serde_json::json!({ "q": "x", "folderId": "-1" }),
        ] {
            let err = search_request(body(bad.clone()), 100).unwrap_err();
            assert!(
                matches!(err, AppError::Api { status, .. } if status == StatusCode::NOT_FOUND),
                "{bad}"
            );
        }
        for bad in [
            serde_json::json!({}),
            serde_json::json!({ "q": "" }),
            serde_json::json!({ "q": " " }),
            serde_json::json!({ "q": "x", "limit": 0 }),
            serde_json::json!({ "q": "x", "limit": 101 }),
        ] {
            let err = search_request(body(bad.clone()), 100).unwrap_err();
            assert!(
                matches!(err, AppError::Api { status, .. } if status == StatusCode::UNPROCESSABLE_ENTITY),
                "{bad}"
            );
        }
        // Unknown fields are refused (the client and server stay in step).
        assert!(serde_json::from_value::<SearchRequest>(serde_json::json!({ "x": 1 })).is_err());
    }
}
