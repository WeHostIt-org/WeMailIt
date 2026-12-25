//! Mailbox Login: `POST /auth/login` with `method: mailbox_login`.
//!
//! # Order of checks
//!
//! 1. Setup complete (`409 setup_required`) and Mailbox Login on (`403
//!    method_disabled`): both are public facts (`GET /auth/methods`).
//! 2. The **same throttles as a WeMailIt password sign-in**, in the same order and
//!    with the same keys (per address, per (address, account) pair, the account's
//!    budget, the server-wide ceiling on anonymous checks). Each is checked and
//!    counted in one step at the start: the attempt is counted as a failure
//!    before the mail server is contacted and given back only on success or when
//!    the password demonstrably was not checked (see "What counts" below).
//!    Nothing has been contacted yet.
//! 3. The address must be valid and in the allowed domains, a password must be
//!    given, and the server that checks passwords must be configured. Otherwise:
//!    the uniform `401`, counted as a failure, **without contacting any server**.
//! 4. At most [`MailOptions::verify_per_client`] checks per client address (its
//!    throttle key) may be running or waiting; more get `429` at once. Then a
//!    permit from the server-wide pool of Mailbox Login checks
//!    ([`MailOptions::verify_concurrency`], waiting at most
//!    [`MailOptions::verify_wait`]; else `429`).
//! 5. The IMAP login itself ([`wemailit_core::Engine::verify_login_within`])
//!    against the IMAP server **the administrator configured** (the Mail Server's,
//!    or Mailbox Login's custom one), never a host derived from the address or the
//!    request, under the engine's connect policy and its own connection limit,
//!    within [`MailOptions::verify_timeout`].
//!
//! # What counts
//!
//! An attempt counts as a guess (it is not given back) when the password may
//! have reached the mail server's check: a rejection (`NO [AUTHENTICATIONFAILED]`
//! or a `NO` without a code), and **also a timeout or broken connection after
//! the password was sent** — the mail server may have checked it, so a client
//! must not get free guesses by making the answer late. It is given back when the
//! password was never sent (name resolution, connecting, TLS or the greeting
//! failed, or no check slot was free) or the server explicitly said it cannot
//! check passwords now (`NO [UNAVAILABLE]` or any other response code, `BAD`).
//! An attempt that is cut short in any other way (the client went away, an
//! internal error) keeps counting.
//!
//! # Uniform failure
//!
//! Every failure after step 2 is the same `401 invalid_credentials` with the same
//! body: unknown mailbox, wrong password, mail server unreachable or too slow,
//! disallowed domain, malformed address, a mailbox whose WeMailIt person is an
//! administrator or disabled, and a new mailbox once
//! [`MailOptions::max_mailbox_people`] people were created this way (recorded in
//! the audit log as `auth.mailbox_people_limit`, not counted). The cause is
//! logged (without the address or password). No local account is looked up
//! before the mail server has accepted the password, so the time taken does not
//! depend on whether a local account exists.
//!
//! # Precedence with Local Accounts
//!
//! The client chooses the method; the server never tries the other one. People
//! are matched by email address: a successful Mailbox Login signs in the person
//! with that address, creating one (role `user`) if there is none. If that person
//! is an **administrator** the sign-in is refused (uniform `401`): administrators
//! sign in with their WeMailIt password, so whoever controls the mail server cannot
//! become an administrator. A person with both a WeMailIt password and a mailbox
//! can use either; the session records which (`mailbox_login`).
//!
//! # What a Mailbox Login session opens
//!
//! The session records the IMAP server that checked the password (its
//! [`wemailit_core::ServerEndpoint::fingerprint`]), and its mail access is
//! restricted to the person's accounts **at that server** (see `api::mail`):
//! the check proves control of a mailbox there and nothing else. If the server
//! that checks passwords changes between the check and the session being stored,
//! the sign-in fails (uncounted). When an administrator changes that server,
//! every Mailbox Login session ends (see `api::admin`).
//!
//! # What is stored, and when
//!
//! Nothing is stored for a failed attempt. After a successful check, if "add the
//! mailbox automatically" is on and the password was checked by the Mail Server
//! (not a custom IMAP server, whose SMTP side is unknown), the mailbox is added to
//! the person's mail (or its stored password replaced) and the password is stored
//! encrypted ([`crate::mail::MailSecrets`]). The engine logs in once more before it
//! stores a new account. This runs in the background, waited for at most
//! [`MailOptions::auto_add_wait`]; a failure is logged and does not undo the
//! sign-in.
//!
//! When two-step verification asks for a second step (see
//! [`super::two_step`]), none of this happens yet: the answer is a pending
//! sign-in, the mailbox and its password wait in memory only
//! ([`super::two_step::DeferredMailboxes`], bounded, expiring with the pending
//! sign-in, lost on restart), and the mailbox is added only once the second
//! step is done. A pending sign-in that is cancelled or expires stores nothing.
//! A Mailbox Login person may still be created by the first step (it records
//! only the email address); a person who never finishes has no mail.
//!
//! # Mailbox password changes
//!
//! A password change on the mail server does not end WeMailIt sessions by itself
//! (the server is not told). The next sync or message download that the mail
//! server refuses with the stored password deletes that stored password and ends
//! the person's Mailbox Login sessions from before it (see `api::mail`); signing
//! in with the new mailbox password stores it again. Sessions from a WeMailIt
//! password stay, and see `mail_authentication_failed` until then.

use std::net::IpAddr;

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use wemailit_core::{ErrorCode as MailCode, Secret, VerifyFailureKind};

use super::auth::{
    self, audit_anonymous, check_throttles, record_failure, release, rules, succeeded, Mode,
};
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::two_step::{DeferredMailbox, Opened};
use crate::mail::{self, MailOptions};
use crate::settings::{normalize_email, MailServer, MailboxServerChoice, SecretString};
use crate::store::{self, Role, SessionKind, User};
use crate::AppState;

/// Seconds a client is asked to wait when every check slot is busy.
const BUSY_RETRY_AFTER: i64 = 5;

/// Why a Mailbox Login attempt failed, for the log only.
#[derive(Debug, Clone, Copy)]
enum Refusal {
    DomainNotAllowed,
    NoPassword,
    NoServer,
    PasswordRejected,
    NoAnswer,
    ServerUnavailable,
    AccountNotUsable,
    PeopleLimit,
}

impl Refusal {
    fn as_str(self) -> &'static str {
        match self {
            Self::DomainNotAllowed => "address not valid or not in an allowed domain",
            Self::NoPassword => "no password given",
            Self::NoServer => "the server that checks mailbox passwords is not configured",
            Self::PasswordRejected => "the mail server did not accept the login",
            Self::NoAnswer => "the mail server did not answer after the password was sent",
            Self::ServerUnavailable => "the mail server could not check the password",
            Self::AccountNotUsable => "the person is an administrator or disabled",
            Self::PeopleLimit => "the limit on people created by Mailbox Login is reached",
        }
    }

    /// Whether this counts as a wrong password for the throttles.
    fn counts(self) -> bool {
        !matches!(self, Self::ServerUnavailable | Self::PeopleLimit)
    }
}

fn domain_allowed(email: &str, allowed: &[String]) -> bool {
    let domain = email.rsplit_once('@').map_or("", |(_, d)| d);
    allowed.is_empty() || allowed.iter().any(|d| d.eq_ignore_ascii_case(domain))
}

fn busy() -> AppError {
    AppError::Api {
        status: StatusCode::TOO_MANY_REQUESTS,
        body: ApiError {
            code: ErrorCode::RateLimited,
            message: "The server is busy. Wait a moment and try again.".to_owned(),
            fields: None,
            retry_after_seconds: Some(BUSY_RETRY_AFTER),
        },
    }
}

/// [`store::find_or_create_mailbox_user`] (which takes the write lock itself).
async fn find_or_create(
    state: &AppState,
    email: String,
    public_id: String,
    name: String,
    max_people: u32,
    now: i64,
) -> anyhow::Result<Option<(store::User, bool)>> {
    state
        .db()
        .call(move |c| {
            store::find_or_create_mailbox_user(c, &email, &public_id, &name, max_people, now)
        })
        .await
}

/// Signs in with a mailbox password. See the module docs for the rules.
pub(super) async fn sign_in(
    state: &AppState,
    ip: IpAddr,
    headers: &HeaderMap,
    typed_email: String,
    password: SecretString,
) -> ApiResult<Response> {
    let now = state.clock().now();
    let (completed, stored, server) = state
        .db()
        .call(|c| {
            Ok((
                store::setup_completed(c)?,
                store::sign_in(c)?,
                store::mail_server(c)?,
            ))
        })
        .await?;
    if !completed {
        return Err(AppError::setup_required());
    }
    let Some(settings) = stored.map(|s| s.mailbox).filter(|m| m.enabled) else {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::MethodDisabled,
            "Signing in with a mailbox password is turned off on this server.",
        ));
    };

    let mut r = rules(state, Mode::Standard);
    r.method = "mailbox";
    let mut attempt = check_throttles(state, Mode::Standard, &r, ip, &typed_email, now).await?;

    let checked = async {
        let email = normalize_email(&typed_email)
            .filter(|e| domain_allowed(e, &settings.allowed_domains))
            .ok_or(BusyOrRefusal::Refused(Refusal::DomainNotAllowed))?;
        if password.expose().is_empty() {
            return Err(BusyOrRefusal::Refused(Refusal::NoPassword));
        }
        let imap = mail::mailbox_imap(server.as_ref(), &settings)
            .ok_or(BusyOrRefusal::Refused(Refusal::NoServer))?;
        verify(state, ip, &imap, &email, &password).await?;
        Ok((email, imap.fingerprint()))
    }
    .await;
    if let Err(BusyOrRefusal::Refused(why)) = &checked {
        tracing::info!(reason = why.as_str(), "mailbox sign-in refused");
    }

    let (email, verified) = match checked {
        Ok(found) => found,
        Err(BusyOrRefusal::Busy) => {
            release(state, Mode::Standard, &r, &mut attempt, now);
            return Err(busy());
        }
        Err(BusyOrRefusal::Refused(why)) => {
            return fail(state, &r, &mut attempt, why, now).await;
        }
    };

    // The mail server accepted the password: find or create the person.
    let name = email.split('@').next().unwrap_or_default().to_owned();
    let public_id = super::admin::new_public_id()?;
    let lookup = email.clone();
    let max_people = state.mail_options().max_mailbox_people;
    let found = find_or_create(state, lookup, public_id, name, max_people, now).await?;
    let Some((user, created)) = found else {
        let why = Refusal::PeopleLimit;
        tracing::warn!(
            limit = max_people,
            "mailbox sign-in refused: the limit on people created by Mailbox Login is reached"
        );
        return fail(state, &r, &mut attempt, why, now).await;
    };
    // A person single sign-on created belongs to that identity: a mailbox with
    // the same address never takes it over.
    let uid = user.id;
    let sso_person = state
        .db()
        .call(move |c| store::user_has_sso_identity(c, uid))
        .await?;
    // A provisional person (an added person's first single sign-on waiting for
    // its second step) is created by single sign-on too: never signed in here.
    if user.role == Role::Administrator || user.disabled || user.provisional || sso_person {
        let why = Refusal::AccountNotUsable;
        tracing::info!(reason = why.as_str(), "mailbox sign-in refused");
        return fail(state, &r, &mut attempt, why, now).await;
    }

    let first = super::two_step::FirstStepDone::from_request(
        state,
        headers,
        SessionKind::Standard,
        store::SESSION_METHOD_MAILBOX,
        Some(verified.clone()),
        attempt.ip_text.clone(),
    );
    let Some(opened) = open_session(state, &user, first, created, &verified, now).await? else {
        // The server that checks passwords changed while this one was checked.
        let why = Refusal::ServerUnavailable;
        tracing::info!("mailbox sign-in refused: the password-checking server changed meanwhile");
        return fail(state, &r, &mut attempt, why, now).await;
    };
    succeeded(state, Mode::Standard, &r, &mut attempt, now);

    let auto_add = settings.auto_add_mailbox && settings.server == MailboxServerChoice::MailServer;
    if let (true, Some(server)) = (auto_add, server) {
        add_or_defer(state, &opened, &user, server, email, password, now).await;
    }
    Ok(super::two_step::opened_response(state, opened, Vec::new()))
}

/// "Add the mailbox automatically" after a Mailbox Login sign-in: now when the
/// session opened; when a second step is needed, nothing is stored yet and the
/// mailbox waits in memory until it is done.
async fn add_or_defer(
    state: &AppState,
    opened: &Opened,
    user: &User,
    server: MailServer,
    email: String,
    password: SecretString,
    now: i64,
) {
    match opened {
        Opened::Session { .. } => add_mailbox(state, user, &server, &email, &password).await,
        Opened::Pending { hash, body, .. } => {
            let waiting = DeferredMailbox {
                user_id: user.id,
                server,
                email,
                password,
                expires_at: body.expires_at,
            };
            if !state.deferred_mailboxes().put(*hash, waiting, now) {
                tracing::warn!(
                    "too many sign-ins waiting for their second step; the mailbox will not be \
                     added automatically this time"
                );
            }
        }
    }
}

/// Stores the Mailbox Login session, or the pending sign-in when a second step
/// is needed (see [`super::two_step::open_after_first_step`]), with `verified`
/// as the IMAP server that checked the password, and records it. `None`
/// (nothing stored) if the server that checks Mailbox Login passwords is no
/// longer `verified`.
async fn open_session(
    state: &AppState,
    user: &User,
    first: super::two_step::FirstStepDone,
    created: bool,
    verified: &str,
    now: i64,
) -> ApiResult<Option<Opened>> {
    let st = state.clone();
    let session_user = user.clone();
    let verified = verified.to_owned();
    Ok(state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let server = store::mail_server(&tx)?;
            let sign_in = store::sign_in(&tx)?;
            let current = mail::verifier_fingerprint(
                server.as_ref(),
                sign_in
                    .as_ref()
                    .filter(|s| s.mailbox.enabled)
                    .map(|s| &s.mailbox),
            );
            if current.as_deref() != Some(verified.as_str()) {
                return Ok(None);
            }
            let opened = super::two_step::open_after_first_step(
                &tx,
                st.keys(),
                &session_user,
                &first,
                serde_json::json!({ "method": "mailbox", "personCreated": created }),
                now,
            )?;
            tx.commit()?;
            Ok(Some(opened))
        })
        .await?)
}

/// The outcome of the checks before the person is looked up.
enum BusyOrRefusal {
    Busy,
    Refused(Refusal),
}

/// One of a client address's Mailbox Login checks running or waiting; frees
/// its place when dropped.
struct ClientSlot {
    state: AppState,
    key: String,
}

impl ClientSlot {
    /// Takes a place for the client address `ip`, or `None` if it already has
    /// [`MailOptions::verify_per_client`] checks running or waiting.
    fn take(state: &AppState, ip: IpAddr) -> Option<Self> {
        let key = crate::net::throttle_key(ip);
        let max = state.mail_options().verify_per_client.max(1);
        let mut map = state
            .mailbox_clients()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let n = map.entry(key.clone()).or_insert(0);
        if *n >= max {
            return None;
        }
        *n += 1;
        Some(Self {
            state: state.clone(),
            key,
        })
    }
}

impl Drop for ClientSlot {
    fn drop(&mut self) {
        let mut map = self
            .state
            .mailbox_clients()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(n) = map.get_mut(&self.key) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                map.remove(&self.key);
            }
        }
    }
}

/// Logs in to `imap` within the per-client cap, the check pool and the time
/// limit.
async fn verify(
    state: &AppState,
    ip: IpAddr,
    imap: &wemailit_core::ServerEndpoint,
    email: &str,
    password: &SecretString,
) -> Result<(), BusyOrRefusal> {
    let options: &MailOptions = state.mail_options();
    let Some(_slot) = ClientSlot::take(state, ip) else {
        tracing::info!("mailbox sign-in: too many checks running for one client address");
        return Err(BusyOrRefusal::Busy);
    };
    let Ok(Ok(_permit)) =
        tokio::time::timeout(options.verify_wait, state.mailbox_checks().acquire()).await
    else {
        return Err(BusyOrRefusal::Busy);
    };
    let secret = Secret::new(password.expose().to_owned());
    let outcome = state
        .engine()
        .verify_login_within(imap, email, &secret, Some(options.verify_timeout))
        .await;
    let Err(failure) = outcome else {
        return Ok(());
    };
    match failure.kind {
        VerifyFailureKind::Rejected => Err(BusyOrRefusal::Refused(Refusal::PasswordRejected)),
        VerifyFailureKind::NoAnswer => {
            tracing::warn!(
                code = failure.error.code.as_str(),
                "mailbox sign-in: no answer from the mail server after the password was sent; \
                 counted as a failed attempt"
            );
            Err(BusyOrRefusal::Refused(Refusal::NoAnswer))
        }
        VerifyFailureKind::BeforeCredentials if failure.error.code == MailCode::Busy => {
            Err(BusyOrRefusal::Busy)
        }
        _ => {
            tracing::warn!(
                code = failure.error.code.as_str(),
                stage = failure.kind.as_str(),
                "mailbox sign-in: the mail server could not check the password"
            );
            Err(BusyOrRefusal::Refused(Refusal::ServerUnavailable))
        }
    }
}

/// The uniform failure: counted (or, when the password was not checked, what
/// was counted in advance given back), recorded, `401 invalid_credentials`.
async fn fail(
    state: &AppState,
    r: &auth::ModeRules,
    attempt: &mut auth::Attempt,
    why: Refusal,
    now: i64,
) -> ApiResult<Response> {
    if why.counts() {
        record_failure(state, Mode::Standard, r, attempt, now).await?;
    } else {
        release(state, Mode::Standard, r, attempt, now);
        let action = match why {
            Refusal::PeopleLimit => "auth.mailbox_people_limit",
            _ => "auth.mailbox_check_unavailable",
        };
        audit_anonymous(
            state,
            action,
            &attempt.account,
            &attempt.ip_text,
            serde_json::json!({}),
            now,
        )
        .await?;
    }
    Err(AppError::invalid_credentials())
}

/// "Add the mailbox automatically": adds the mailbox to `user`'s mail, or replaces
/// the stored password of the account already there, in the background; waits for
/// it at most [`MailOptions::auto_add_wait`]. Failures are logged only.
#[allow(clippy::too_many_lines)] // a hidden kept account first, then the shown one, in order
pub(super) async fn add_mailbox(
    state: &AppState,
    user: &User,
    server: &MailServer,
    email: &str,
    password: &SecretString,
) {
    let owner = match mail::owner_of(&user.public_id) {
        Ok(o) => o,
        Err(err) => {
            tracing::error!(error = %err, "cannot add the mailbox: invalid owner");
            return;
        }
    };
    let checked = mail::account_config(server, email, &user.name);
    // Only the accounts at the server that just checked the password: an account
    // at an earlier Mail Server stays hidden (and untouched) rather than being
    // replaced by a sign-in that server never checked.
    let handle = state
        .engine()
        .for_owner(owner)
        .restricted_to_imap(&checked.imap.fingerprint());
    let handle = super::shared_mailboxes::make_room(state, user.id, handle).await;
    let secret = Secret::new(password.expose().to_owned());
    let task_state = state.clone();
    let public_id = user.public_id.clone();
    let (email, name) = (email.to_owned(), user.name.clone());
    let user_id = user.id;
    let now = state.clock().now();
    let task = tokio::spawn(async move {
        // The account is built from the Mail Server as stored now, not from
        // the copy taken when the password was checked: an administrator
        // may have changed it meanwhile (a new Sieve Host). If its IMAP or
        // SMTP side changed, this sign-in was checked by a server that is no
        // longer the one: nothing is stored.
        let Some(config) = current_account_config(&task_state, &checked, &email, &name).await
        else {
            tracing::info!("the mail server changed during the sign-in; the mailbox is not added");
            return Ok(());
        };
        // An account of this address the person unlinked (kept, hidden) is
        // brought up to the Mail Server's settings and shown again, never
        // removed: Unlink promised its mail is kept (code review M2).
        let hidden = match hidden_account_for(&task_state, handle.owner(), &config).await {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!(error = %e, "could not look for an unlinked account; the mailbox is not added");
                return Ok(());
            }
        };
        let stored = if let Some(a) = hidden {
            match restore_hidden_account(&task_state, handle.owner(), &a, &config, secret).await {
                Ok(id) => Ok(id),
                Err(RestoreFailure::Engine(e)) => Err(e),
                Err(RestoreFailure::CheckFailed) => {
                    tracing::info!(
                        "the unlinked account did not pass the Mail Server's check; it stays unlinked"
                    );
                    return Ok(());
                }
            }
        } else {
            // Only shown accounts from here on (every hidden one at this IMAP
            // host was found above).
            let existing = handle
                .accounts()
                .await?
                .into_iter()
                .find(|a| a.config.email.eq_ignore_ascii_case(&config.email));
            match existing {
                Some(a) if a.config.imap == config.imap && a.config.smtp == config.smtp => {
                    // The password first, then the filter host: at no moment does
                    // the account point at a newly set filter host (Sieve Host)
                    // while it still holds the previously stored password, so a
                    // filters read meanwhile never sends that password there.
                    handle.set_password(a.id, secret).await?;
                    if a.config.filters != config.filters {
                        handle
                            .set_filter_server(a.id, config.filters.clone())
                            .await?;
                    }
                    // Changed again while this ran: follow it once more.
                    if let Some(again) =
                        current_account_config(&task_state, &checked, &email, &name).await
                    {
                        if again.filters != config.filters {
                            handle.set_filter_server(a.id, again.filters).await?;
                        }
                    }
                    Ok(a.id)
                }
                Some(a) => {
                    // A shown account at the same IMAP server, other settings (for
                    // example the SMTP side changed): replace the account.
                    handle.remove_account(a.id).await?;
                    handle.add_account(config, secret).await.map(|a| a.id)
                }
                None => handle.add_account(config, secret).await.map(|a| a.id),
            }
        };
        if let Ok(account) = stored {
            // The mailbox's own password was given: it is linked (an account
            // the person unlinked is shown again, with its kept mail).
            let owner = handle.owner().as_str().to_owned();
            let uid = user_id;
            let linked = task_state
                .db()
                .call(move |c| {
                    let tx = store::write_tx(c)?;
                    let Some(user) = store::user_by_id(&tx, uid)? else {
                        return Ok(());
                    };
                    store::links::mark_linked(&tx, &owner, account.0, &user, &email, now)?;
                    tx.commit()?;
                    Ok(())
                })
                .await;
            if let Err(e) = linked {
                tracing::warn!(error = %e, "could not record the mailbox as linked");
                // Never the mailbox's own password under a link that says it
                // is something else (code review L3).
                forget_password(&handle, account).await;
            }
            // A background sync running now started with the old password:
            // ended (a Sync that joined it runs itself, with the new one).
            task_state.stop_background_sync_of(&public_id);
        }
        stored.map(drop)
    });
    let wait = state.mail_options().auto_add_wait;
    match tokio::time::timeout(wait, task).await {
        Ok(Ok(Ok(()))) => tracing::info!("mailbox added or its stored password updated"),
        Ok(Ok(Err(e))) => tracing::warn!(
            code = e.code.as_str(),
            "could not add the mailbox automatically"
        ),
        Ok(Err(e)) => tracing::error!(error = %e, "adding the mailbox failed"),
        Err(_) => tracing::info!(
            wait_seconds = wait.as_secs(),
            "adding the mailbox continues in the background"
        ),
    }
}

/// The person's unlinked (hidden, kept) account for `config.email` at the same
/// IMAP host as `config` (ignoring case), at any port or security: after the
/// administrator changed the Mail Server's ports or security, linking the
/// same address again must find it, not orphan it (code review M2).
pub(super) async fn hidden_account_for(
    state: &AppState,
    owner: &wemailit_core::OwnerId,
    config: &wemailit_core::AccountConfig,
) -> anyhow::Result<Option<wemailit_core::Account>> {
    let o = owner.as_str().to_owned();
    let hidden = state
        .db()
        .call(move |c| store::links::hidden_accounts(c, &o))
        .await?;
    if hidden.is_empty() {
        return Ok(None);
    }
    let accounts = state
        .engine()
        .for_owner(owner.clone())
        .accounts()
        .await
        .map_err(|e| anyhow::anyhow!("listing accounts: {}", e.code.as_str()))?;
    Ok(accounts.into_iter().find(|a| {
        hidden.contains(&a.id.0)
            && a.config.email.eq_ignore_ascii_case(&config.email)
            && a.config.imap.host.eq_ignore_ascii_case(&config.imap.host)
    }))
}

/// Why [`restore_hidden_account`] stored nothing usable.
pub(super) enum RestoreFailure {
    /// The engine failed (the new password may not be stored).
    Engine(wemailit_core::MailError),
    /// The Mail Server's new settings did not pass the engine's check: the
    /// password just stored was removed again; the account stays hidden and
    /// unchanged.
    CheckFailed,
}

/// Brings the hidden account `a` up to the Mail Server's settings `config`
/// with the mailbox password `secret`, keeping its id and its kept mail: the
/// password first, then the IMAP and SMTP servers when they changed (checked
/// with that password; the same IMAP host keeps the mail), then the filter
/// server. Never removes the account.
pub(super) async fn restore_hidden_account(
    state: &AppState,
    owner: &wemailit_core::OwnerId,
    a: &wemailit_core::Account,
    config: &wemailit_core::AccountConfig,
    secret: Secret,
) -> Result<wemailit_core::AccountId, RestoreFailure> {
    let handle = state.engine().for_owner(owner.clone());
    handle
        .set_password(a.id, secret)
        .await
        .map_err(RestoreFailure::Engine)?;
    let mut filters = a.config.filters.clone();
    if a.config.imap != config.imap || a.config.smtp != config.smtp {
        match handle
            .update_servers(
                a.id,
                config.imap.clone(),
                config.smtp.clone(),
                state.mail_options().verify_timeout,
            )
            .await
        {
            Ok(wemailit_core::ServerUpdate::Saved { account, .. }) => {
                filters = account.config.filters;
            }
            Ok(wemailit_core::ServerUpdate::CheckFailed(_)) => {
                forget_password(&handle, a.id).await;
                return Err(RestoreFailure::CheckFailed);
            }
            Err(e) => {
                forget_password(&handle, a.id).await;
                return Err(RestoreFailure::Engine(e));
            }
        }
    }
    if filters != config.filters {
        if let Err(e) = handle.set_filter_server(a.id, config.filters.clone()).await {
            // The account stays hidden: it must not keep the password
            // (security recheck L-D).
            forget_password(&handle, a.id).await;
            return Err(RestoreFailure::Engine(e));
        }
    }
    Ok(a.id)
}

/// Removes the stored passwords of `account` again (best effort, logged).
pub(super) async fn forget_password(
    handle: &wemailit_core::OwnerHandle,
    account: wemailit_core::AccountId,
) {
    for kind in [
        wemailit_core::SecretKind::ImapPassword,
        wemailit_core::SecretKind::SmtpPassword,
    ] {
        if let Err(e) = handle.remove_password(account, kind).await {
            tracing::warn!(
                code = e.code.as_str(),
                "could not remove a stored password again"
            );
        }
    }
}

/// The account settings for a mailbox whose password was checked against the
/// servers of `checked`, built from the Mail Server as stored now (its
/// current Sieve Host). `None` when no Mail Server is stored any more, its
/// IMAP or SMTP side is no longer the one in `checked` (that sign-in was not
/// checked by the server it would now be stored for), or the read failed.
pub(super) async fn current_account_config(
    state: &AppState,
    checked: &wemailit_core::AccountConfig,
    email: &str,
    name: &str,
) -> Option<wemailit_core::AccountConfig> {
    let server = match state.db().call(|c| store::mail_server(c)).await {
        Ok(server) => server?,
        Err(e) => {
            tracing::warn!(error = %e, "reading the mail server failed");
            return None;
        }
    };
    let config = mail::account_config(&server, email, name);
    (config.imap == checked.imap && config.smtp == checked.smtp).then_some(config)
}

/// The answer of the mail server to a signed-in person's own mailbox password
/// ("Confirm It Is You" for Mailbox Login people without two-step verification).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MailboxCheck {
    /// The mail server accepted it.
    Accepted,
    /// The mail server refused it (or did not answer after it was sent).
    Rejected,
    /// No check slot was free.
    Busy,
    /// The password could not be checked: the server that checks Mailbox Login
    /// passwords is not the one this session was signed in with, or it could not
    /// check passwords now.
    Unavailable,
}

/// Checks `password` for `email` against the IMAP server this session was signed
/// in with (`verified_endpoint`), under the same per-client cap, check pool and
/// time limit as Mailbox Login. The caller counts the attempt.
pub(super) async fn check_own_mailbox_password(
    state: &AppState,
    ip: IpAddr,
    email: &str,
    password: &SecretString,
    verified_endpoint: &str,
) -> ApiResult<MailboxCheck> {
    let (stored, server) = state
        .db()
        .call(|c| Ok((store::sign_in(c)?, store::mail_server(c)?)))
        .await?;
    let imap = stored
        .as_ref()
        .filter(|s| s.mailbox.enabled)
        .and_then(|s| mail::mailbox_imap(server.as_ref(), &s.mailbox))
        .filter(|imap| imap.fingerprint() == verified_endpoint);
    let Some(imap) = imap else {
        return Ok(MailboxCheck::Unavailable);
    };
    if password.expose().is_empty() {
        return Ok(MailboxCheck::Rejected);
    }
    Ok(match verify(state, ip, &imap, email, password).await {
        Ok(()) => MailboxCheck::Accepted,
        Err(BusyOrRefusal::Busy) => MailboxCheck::Busy,
        Err(BusyOrRefusal::Refused(why)) if why.counts() => MailboxCheck::Rejected,
        Err(BusyOrRefusal::Refused(_)) => MailboxCheck::Unavailable,
    })
}

/// Checks `password` for `email` against `imap` (the Mail Server's IMAP
/// server, for Link Mailbox), under the same per-client cap, check pool and
/// time limit as Mailbox Login. The caller counts the attempt.
pub(super) async fn check_mailbox_password_at(
    state: &AppState,
    ip: IpAddr,
    imap: &wemailit_core::ServerEndpoint,
    email: &str,
    password: &SecretString,
) -> MailboxCheck {
    if password.expose().is_empty() {
        return MailboxCheck::Rejected;
    }
    match verify(state, ip, imap, email, password).await {
        Ok(()) => MailboxCheck::Accepted,
        Err(BusyOrRefusal::Busy) => MailboxCheck::Busy,
        Err(BusyOrRefusal::Refused(why)) if why.counts() => MailboxCheck::Rejected,
        Err(BusyOrRefusal::Refused(_)) => MailboxCheck::Unavailable,
    }
}

/// `429` when every Mailbox Login check slot is busy.
pub(super) fn checks_busy() -> AppError {
    busy()
}
