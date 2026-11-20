//! Mailbox Login: `POST /auth/login` with `method: mailbox_login`.
//!
//! # Order of checks
//!
//! 1. Setup complete (`409 setup_required`) and Mailbox Login on (`403
//!    method_disabled`): both are public facts (`GET /auth/methods`).
//! 2. The **same throttles as a WeMailIt password sign-in**, in the same order and
//!    with the same keys (per address, per (address, account) pair, the account's
//!    budget, the server-wide ceiling on anonymous checks). Nothing has been
//!    contacted yet.
//! 3. The address must be valid and in the allowed domains, a password must be
//!    given, and the server that checks passwords must be configured. Otherwise:
//!    the uniform `401`, counted as a failure, **without contacting any server**.
//! 4. A permit from the server-wide pool of Mailbox Login checks
//!    ([`MailOptions::verify_concurrency`], waiting at most
//!    [`MailOptions::verify_wait`]; else `429`).
//! 5. The IMAP login itself ([`wemailit_core::Engine::verify_login`]) against the
//!    IMAP server **the administrator configured** (the Mail Server's, or Mailbox
//!    Login's custom one), never a host derived from the address or the request,
//!    under the engine's connect policy and within [`MailOptions::verify_timeout`].
//!
//! # Uniform failure
//!
//! Every failure after step 2 is the same `401 invalid_credentials` with the same
//! body: unknown mailbox, wrong password, mail server unreachable or too slow,
//! disallowed domain, malformed address, and a mailbox whose WeMailIt person is an
//! administrator or disabled. The cause is logged (without the address or
//! password). No local account is looked up before the mail server has accepted
//! the password, so the time taken does not depend on whether a local account
//! exists. A rejected password counts against the throttles like a wrong WeMailIt
//! password; an unreachable server does not (and gives the budget token back).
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
//! # Mailbox password changes
//!
//! A password change on the mail server does not end WeMailIt sessions by itself
//! (the server is not told). The next sync or message download that the mail
//! server refuses with the stored password deletes that stored password and ends
//! every Mailbox Login session of the person (see `api::mail`); signing in with
//! the new mailbox password stores it again. Sessions from a WeMailIt password
//! stay, and see `mail_authentication_failed` until then.

use std::net::IpAddr;

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use wemailit_core::{ErrorCode as MailCode, Secret};

use super::auth::{
    self, audit_anonymous, check_throttles, record_failure, rules, signed_in_response,
    start_session, Mode,
};
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::cookie;
use crate::crypto::hash_token;
use crate::mail::{self, MailOptions};
use crate::settings::{normalize_email, MailServer, MailboxServerChoice, SecretString};
use crate::store::{self, NewAudit, Role, SessionKind, User};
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
    ServerUnavailable,
    AccountNotUsable,
}

impl Refusal {
    fn as_str(self) -> &'static str {
        match self {
            Self::DomainNotAllowed => "address not valid or not in an allowed domain",
            Self::NoPassword => "no password given",
            Self::NoServer => "the server that checks mailbox passwords is not configured",
            Self::PasswordRejected => "the mail server did not accept the login",
            Self::ServerUnavailable => "the mail server could not check the password",
            Self::AccountNotUsable => "the person is an administrator or disabled",
        }
    }

    /// Whether this counts as a wrong password for the throttles.
    fn counts(self) -> bool {
        !matches!(self, Self::ServerUnavailable)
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
        verify(state, &imap, &email, &password).await?;
        Ok(email)
    }
    .await;
    if let Err(BusyOrRefusal::Refused(why)) = &checked {
        tracing::info!(reason = why.as_str(), "mailbox sign-in refused");
    }

    let email = match checked {
        Ok(email) => email,
        Err(BusyOrRefusal::Busy) => {
            refund(state, &r, &mut attempt, now);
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
    let (user, created) = state
        .db()
        .call(move |c| store::find_or_create_mailbox_user(c, &lookup, &public_id, &name, now))
        .await?;
    if user.role == Role::Administrator || user.disabled {
        let why = Refusal::AccountNotUsable;
        tracing::info!(reason = why.as_str(), "mailbox sign-in refused");
        return fail(state, &r, &mut attempt, why, now).await;
    }

    let throttle = state.throttle();
    throttle.success(r.pair_scope, &attempt.pair, now);
    throttle.mark_known(&attempt.pair, now);
    refund(state, &r, &mut attempt, now);

    let (token, body) =
        open_session(state, headers, &user, attempt.ip_text.clone(), created, now).await?;

    let auto_add = settings.auto_add_mailbox && settings.server == MailboxServerChoice::MailServer;
    if let (true, Some(server)) = (auto_add, server) {
        add_mailbox(state, &user, &server, &email, &password).await;
    }
    Ok(signed_in_response(state, &token, body, None))
}

/// Stores a Mailbox Login session (replacing the one the request came with) and
/// records the sign-in.
async fn open_session(
    state: &AppState,
    headers: &HeaderMap,
    user: &User,
    ip_text: String,
    created: bool,
    now: i64,
) -> ApiResult<(zeroize::Zeroizing<String>, auth::SessionResponse)> {
    let old = cookie(headers, auth::session_cookie(state).name).map(|t| hash_token(&t));
    let st = state.clone();
    let session_user = user.clone();
    Ok(state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let out = start_session(
                &tx,
                st.keys(),
                &session_user,
                SessionKind::Standard,
                store::SESSION_METHOD_MAILBOX,
                Some(ip_text.clone()),
                old,
                now,
            )?;
            store::audit(
                &tx,
                &NewAudit {
                    actor_user_id: Some(session_user.id),
                    actor: &session_user.email,
                    action: "auth.signed_in",
                    client_ip: Some(&ip_text),
                    details: serde_json::json!({ "method": "mailbox", "personCreated": created }),
                },
                now,
            )?;
            tx.commit()?;
            Ok(out)
        })
        .await?)
}

/// The outcome of the checks before the person is looked up.
enum BusyOrRefusal {
    Busy,
    Refused(Refusal),
}

/// Logs in to `imap` within the check pool and the time limit.
async fn verify(
    state: &AppState,
    imap: &wemailit_core::ServerEndpoint,
    email: &str,
    password: &SecretString,
) -> Result<(), BusyOrRefusal> {
    let options: &MailOptions = state.mail_options();
    let Ok(Ok(_permit)) =
        tokio::time::timeout(options.verify_wait, state.mailbox_checks().acquire()).await
    else {
        return Err(BusyOrRefusal::Busy);
    };
    let secret = Secret::new(password.expose().to_owned());
    let outcome = tokio::time::timeout(
        options.verify_timeout,
        state.engine().verify_login(imap, email, &secret),
    )
    .await;
    match outcome {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) if e.code == MailCode::AuthenticationFailed => {
            Err(BusyOrRefusal::Refused(Refusal::PasswordRejected))
        }
        Ok(Err(e)) if e.code == MailCode::Busy => Err(BusyOrRefusal::Busy),
        Ok(Err(e)) => {
            tracing::warn!(
                code = e.code.as_str(),
                "mailbox sign-in: the mail server could not check the password"
            );
            Err(BusyOrRefusal::Refused(Refusal::ServerUnavailable))
        }
        Err(_) => {
            tracing::warn!(
                limit_seconds = options.verify_timeout.as_secs(),
                "mailbox sign-in: the mail server did not answer in time"
            );
            Err(BusyOrRefusal::Refused(Refusal::ServerUnavailable))
        }
    }
}

fn refund(state: &AppState, r: &auth::ModeRules, attempt: &mut auth::Attempt, now: i64) {
    if attempt.took_token {
        state
            .throttle()
            .refund(r.budget_scope, &attempt.account, now);
        attempt.took_token = false;
    }
}

/// The uniform failure: counted (or, for an unreachable server, the token given
/// back), recorded, `401 invalid_credentials`.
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
        refund(state, r, attempt, now);
        audit_anonymous(
            state,
            "auth.mailbox_check_unavailable",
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
async fn add_mailbox(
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
    let handle = state.engine().for_owner(owner);
    let config = mail::account_config(server, email, &user.name);
    let secret = Secret::new(password.expose().to_owned());
    let task = tokio::spawn(async move {
        let accounts = handle.accounts().await?;
        let existing = accounts
            .into_iter()
            .find(|a| a.config.email.eq_ignore_ascii_case(&config.email));
        match existing {
            Some(a) if a.config.imap == config.imap && a.config.smtp == config.smtp => {
                handle.set_password(a.id, secret).await
            }
            Some(a) => {
                // The Mail Server changed: the old account can no longer be reached
                // (the connect policy no longer allows it). Replace it.
                handle.remove_account(a.id).await?;
                handle.add_account(config, secret).await.map(drop)
            }
            None => handle.add_account(config, secret).await.map(drop),
        }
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
