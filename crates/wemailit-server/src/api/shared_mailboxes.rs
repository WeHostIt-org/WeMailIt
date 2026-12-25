//! Shared mailboxes (design/mockups/add-another-mailbox.html): an
//! administrator picks who may open a mailbox such as support@, and those
//! people add it to their own mail with one press, without its password.
//!
//! # Administrators: `/admin/shared-mailboxes`
//!
//! - Giving people a mailbox needs a fresh Confirm It Is You; taking it away
//!   does not. Every change is refused from the recovery
//!   sign-in, and is written with its audit entry in one transaction, only
//!   while the actor is still an administrator.
//! - Only a mailbox that is **nobody's own** is shared (D4): not a person's
//!   WeMailIt address, not a mailbox somebody linked with its password. It must
//!   be a mailbox of the connected Mailcow, and changes must be allowed there:
//!   WeMailIt makes an app password for each person who adds it.
//! - A change names who is added and who is taken off, never the whole list, so
//!   two administrators at once cannot bring back somebody the other took off.
//! - Taking somebody off, and Stop Sharing, end access at once: the mailbox is
//!   hidden and its stored app password erased in the same transaction, also
//!   while Mailcow does not answer; the app password is turned off in Mailcow
//!   afterwards (`link_to_me::tidy`).
//!
//! # The person: `/account/shared-mailboxes`
//!
//! The list says which mailboxes were given to them, who else added each (D5),
//! and who can open the person's own mailbox because it was shared before it
//! was theirs (D11). Nobody learns of a mailbox they were not picked for: it
//! answers `404`.
#![allow(clippy::missing_errors_doc)]

use std::collections::HashSet;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use wemailit_sql::Conn;

use super::admin::refuse_from_recovery;
use super::auth::CurrentSession;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{ApiJson, ClientIp};
use super::link_to_me::{self, Failure, Job, Kind, LinkToMeResult};
use super::links::{conflict, throttle_hit, OwnerGuard};
use super::mailbox_login::forget_password;
use super::mailcow::{
    actor, api_error, audit_detail, current_mailbox, field, mailbox_param, require_change,
};
use crate::mail;
use crate::mailcow;
use crate::mailcow::client;
use crate::settings::MailServer;
use crate::store::shared_mailboxes as shared;
use crate::store::{self, SessionKind};
use crate::throttle::Scope;
use crate::AppState;

const SHARED: &str = "mailcow.shared_mailbox.shared";
const PEOPLE_CHANGED: &str = "mailcow.shared_mailbox.people_changed";
const STOPPED: &str = "mailcow.shared_mailbox.stopped";
/// A person added one, or could not.
pub(super) const ADDED: &str = "mailcow.shared_mailbox.added";
pub(super) const UNLINKED: &str = "mailcow.shared_mailbox.unlinked";

/// Most people one request may add or take off.
const MAX_PEOPLE: usize = 500;

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// Somebody who may open a shared mailbox.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PickedPersonView {
    /// The person's id.
    pub id: String,
    /// Their name.
    pub name: String,
    /// Their WeMailIt address.
    pub email: String,
    /// They added it to their mail.
    pub added: bool,
    /// They are blocked, so they cannot open it now.
    pub blocked: bool,
}

/// A shared mailbox.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SharedMailboxView {
    /// The mailbox.
    pub address: String,
    /// When it was shared.
    pub shared_at: i64,
    /// It was shared on another Mailcow than the connected one, so nobody can
    /// add it.
    pub other_mailcow: bool,
    /// Whose own mailbox it has become since (nobody new can add it), if so.
    pub now_belongs_to: Option<String>,
    /// Who may open it.
    pub people: Vec<PickedPersonView>,
}

/// Somebody who can be picked.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceView {
    /// The person's id.
    pub id: String,
    /// Their name.
    pub name: String,
    /// Their WeMailIt address.
    pub email: String,
}

/// Administration, Shared Mailboxes.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SharedMailboxesResponse {
    /// The shared mailboxes, by address.
    pub mailboxes: Vec<SharedMailboxView>,
    /// Everyone who can be picked (not blocked), by name.
    pub choices: Vec<ChoiceView>,
}

/// `POST /admin/shared-mailboxes`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShareMailboxInput {
    /// The mailbox.
    pub address: String,
    /// Ids of the people who may open it.
    #[serde(default)]
    pub people: Vec<String>,
}

/// `POST /admin/shared-mailboxes/{address}/people`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedMailboxPeopleInput {
    /// Ids of the people who may open it from now on.
    #[serde(default)]
    pub add: Vec<String>,
    /// Ids of the people who may not open it any more.
    #[serde(default)]
    pub remove: Vec<String>,
}

/// A shared mailbox the person can add.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GivenMailboxView {
    /// The mailbox.
    pub address: String,
    /// Names of the others who added it.
    pub others: Vec<String>,
}

/// A shared mailbox the person added.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddedMailboxView {
    /// The mail account id (as in `/mail/accounts`).
    pub account_id: String,
    /// The mailbox.
    pub address: String,
    /// When it was added.
    pub added_at: i64,
    /// `false`: the mail server no longer accepts its app password. Add it
    /// again.
    pub connected: bool,
    /// Names of the others who added it.
    pub others: Vec<String>,
}

/// Somebody who can open the person's own mailbox.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SharedWithView {
    /// Their name.
    pub name: String,
    /// Since when.
    pub added_at: i64,
}

/// The shared mailboxes of Settings, Mail Accounts.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OwnSharedMailboxesResponse {
    /// Given to the person by an administrator, not added yet.
    pub available: Vec<GivenMailboxView>,
    /// Added.
    pub added: Vec<AddedMailboxView>,
    /// Who else can open the person's own mailbox, because it was a shared one
    /// before it was theirs.
    pub own_shared_with: Vec<SharedWithView>,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// The address as it is stored: lower case.
fn shared_param(address: &str) -> ApiResult<String> {
    Ok(mailbox_param(address)?.to_ascii_lowercase())
}

fn not_shared() -> AppError {
    AppError::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        "This mailbox is not shared.",
    )
}

/// Turns the app passwords that were just given up off in Mailcow, in the
/// background; what fails is tried again by the housekeeping.
fn tidy_soon(state: &AppState) {
    let st = state.clone();
    state.mailcow_change_tasks().spawn(async move {
        if let Err(e) = super::link_to_me::tidy(&st).await {
            tracing::warn!(error = %e, "cannot tidy up shared mailbox links");
        }
    });
}

/// What a change does in its transaction, for after the commit.
#[derive(Default)]
struct Ended {
    /// Public ids of the people whose mail changed.
    people: Vec<String>,
    /// Engine accounts whose password is erased.
    accounts: Vec<(String, i64)>,
}

impl Ended {
    /// Ends the link of `user` to `mailbox` in `tx`: hidden, password erased.
    fn end(
        &mut self,
        tx: &Conn,
        user_id: i64,
        public_id: &str,
        mailbox: &str,
        now: i64,
    ) -> anyhow::Result<()> {
        for (owner, account) in shared::end_link(tx, user_id, mailbox, now)? {
            store::delete_mail_account_secrets(tx, &owner, account)?;
            self.accounts.push((public_id.to_owned(), account));
        }
        self.people.push(public_id.to_owned());
        Ok(())
    }

    /// After the commit: running syncs end, the engine forgets its copies, and
    /// the app passwords are turned off in Mailcow.
    async fn finish(self, state: &AppState) {
        for p in &self.people {
            state.stop_background_sync_of(p);
        }
        for (public_id, account) in &self.accounts {
            if let Ok(owner) = mail::owner_of(public_id) {
                let handle = state.engine().for_owner(owner);
                forget_password(&handle, wemailit_core::AccountId(*account)).await;
            }
        }
        if !self.accounts.is_empty() {
            tidy_soon(state);
        }
    }
}

/// The people named by `ids`: usable ones only, each once.
fn choose(tx: &Conn, ids: &[String]) -> anyhow::Result<Option<Vec<store::User>>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids {
        if !seen.insert(id.as_str()) {
            continue;
        }
        let Some(user) = store::user_by_public_id(tx, id)? else {
            return Ok(None);
        };
        if user.disabled || user.provisional {
            return Ok(None);
        }
        out.push(user);
    }
    Ok(Some(out))
}

fn unknown_person() -> AppError {
    field(
        "people",
        "invalid",
        "Somebody you picked is blocked or no longer in WeMailIt. Reload the page and pick again.",
    )
}

fn too_many() -> AppError {
    field("people", "too_many", "Pick at most 500 people at a time.")
}

/// Whose own mailbox `mailbox` is, if anybody's: their WeMailIt address, or a
/// mailbox they linked with its password.
fn owner_name(c: &Conn, mailbox: &str) -> anyhow::Result<Option<String>> {
    Ok(shared::own_mailboxes(c)?
        .into_iter()
        .find(|(a, _, _)| client::same_mailbox_any_form(a, mailbox))
        .map(|(_, _, name)| name))
}

fn somebodys_own(name: &str) -> AppError {
    conflict(&format!(
        "This is {name}'s own mailbox. Only mailboxes that are nobody's own can be shared. \
         Nothing was saved."
    ))
}

/// The address of the connected Mailcow.
fn connected_mailcow(c: &Conn) -> anyhow::Result<Option<String>> {
    Ok(mailcow::store::control(c)?.map(|m| m.address))
}

/// `mailbox` was shared on another Mailcow than the connected one (or none is
/// connected): what has the same address here may be somebody else's.
fn other_mailcow(c: &Conn, mailbox: &str) -> anyhow::Result<bool> {
    let connected = connected_mailcow(c)?;
    Ok(shared::shared_on(c, mailbox)?.is_some_and(|on| connected.is_none_or(|a| a != on)))
}

/// [`may_add`] once the app password was made on the Mailcow at `made_at`: that
/// one must still be the one the mailbox is shared on.
pub(super) fn may_record(
    c: &Conn,
    user_id: i64,
    mailbox: &str,
    made_at: &str,
) -> anyhow::Result<Option<Failure>> {
    if let Some(refused) = may_add(c, user_id, mailbox)? {
        return Ok(Some(refused));
    }
    let on = shared::shared_on(c, &mailbox.to_ascii_lowercase())?;
    Ok((on.as_deref() != Some(made_at)).then(|| {
        Failure::refused(
            "other_mailcow",
            conflict("The connected Mailcow changed meanwhile. Try again."),
        )
    }))
}

fn list(c: &Conn) -> anyhow::Result<SharedMailboxesResponse> {
    let own = shared::own_mailboxes(c)?;
    let connected = connected_mailcow(c)?;
    let mailboxes = shared::all(c)?
        .into_iter()
        .map(|m| SharedMailboxView {
            now_belongs_to: own
                .iter()
                .find(|(a, _, _)| client::same_mailbox_any_form(a, &m.mailbox))
                .map(|(_, _, name)| name.clone()),
            other_mailcow: connected.as_ref().is_some_and(|a| *a != m.mailcow),
            address: m.mailbox,
            shared_at: m.shared_at,
            people: m
                .people
                .into_iter()
                .map(|p| PickedPersonView {
                    id: p.public_id,
                    name: p.name,
                    email: p.email,
                    added: p.added && !p.blocked,
                    blocked: p.blocked,
                })
                .collect(),
        })
        .collect();
    let choices = shared::choices(c)?
        .into_iter()
        .map(|(id, name, email)| ChoiceView { id, name, email })
        .collect();
    Ok(SharedMailboxesResponse { mailboxes, choices })
}

/// The answer of a change made in one transaction.
enum Changed {
    Done(SharedMailboxesResponse, Ended),
    Refused(AppError),
}

async fn answer(state: &AppState, changed: Changed) -> ApiResult<Json<SharedMailboxesResponse>> {
    match changed {
        Changed::Refused(e) => Err(e),
        Changed::Done(view, ended) => {
            ended.finish(state).await;
            Ok(Json(view))
        }
    }
}

// ---------------------------------------------------------------------------
// Administrators
// ---------------------------------------------------------------------------

/// Administration, Shared Mailboxes: every shared mailbox and who may open it.
#[utoipa::path(
    get,
    path = "/admin/shared-mailboxes",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "The shared mailboxes", body = SharedMailboxesResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
    )
)]
pub async fn get_shared_mailboxes(
    State(state): State<AppState>,
) -> ApiResult<Json<SharedMailboxesResponse>> {
    Ok(Json(state.db().call(|c| list(c)).await?))
}

/// Shares a mailbox that is nobody's own with the people picked. Contacts
/// Mailcow to see that the mailbox is there. See the module docs.
#[utoipa::path(
    post,
    path = "/admin/shared-mailboxes",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = ShareMailboxInput,
    responses(
        (status = 200, description = "Shared", body = SharedMailboxesResponse),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 409, description = "`conflict` (somebody's own mailbox, shared already, or the Mail Server is not this Mailcow), `mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`validation_failed` (`address`: `invalid`, `not_found`; `people`: `invalid`, `too_many`)", body = ApiError),
        (status = 429, description = "`mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn share_mailbox(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    ApiJson(input): ApiJson<ShareMailboxInput>,
) -> ApiResult<Json<SharedMailboxesResponse>> {
    let loaded = require_change(&state, &current).await?;
    super::account::require_proof(&current, state.clock().now())?;
    let Ok(mailbox) = shared_param(&input.address) else {
        return Err(field(
            "address",
            "invalid",
            "Enter the address of a mailbox on your Mailcow.",
        ));
    };
    if input.people.len() > MAX_PEOPLE {
        return Err(too_many());
    }
    let m = mailbox.clone();
    let (server, own) = state
        .db()
        .call(move |c| Ok((store::mail_server(c)?, owner_name(c, &m)?)))
        .await?;
    if let Some(name) = own {
        return Err(somebodys_own(&name));
    }
    if !matches!(&server, Some(MailServer::Mailcow { host })
        if mailcow::mail_server_host(host) == loaded.target.address().host())
    {
        return Err(conflict(
            "The Mail Server under Administration is not this Mailcow, so WeMailIt could not open \
             the mailbox.",
        ));
    }
    match current_mailbox(&state, &loaded, &mailbox).await {
        Ok(_) => {}
        Err(mailcow::MailcowError::NotFound) => {
            return Err(field(
                "address",
                "not_found",
                "Mailcow has no mailbox with this address. An alias cannot be shared.",
            ))
        }
        Err(e) => return Err(api_error(e)),
    }
    let who = actor(&current, ip);
    let now = state.clock().now();
    let on = loaded.target.address().origin();
    let changed = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !super::people::actor_still_administrator(&tx, &current)? {
                return Ok(Changed::Refused(super::people::no_longer_administrator()));
            }
            // Again, now that nothing else is written.
            if let Some(name) = owner_name(&tx, &mailbox)? {
                return Ok(Changed::Refused(somebodys_own(&name)));
            }
            let Some(people) = choose(&tx, &input.people)? else {
                return Ok(Changed::Refused(unknown_person()));
            };
            if !shared::share(&tx, &mailbox, &on, who.user_id, now)? {
                return Ok(Changed::Refused(conflict(
                    "This mailbox is shared already. Use People to change who can open it.",
                )));
            }
            for p in &people {
                shared::pick(&tx, &mailbox, p.id, now)?;
            }
            audit_detail(
                &tx,
                &who,
                SHARED,
                json!({
                    "target": mailbox,
                    "result": "done",
                    "added": people.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
                    "addedIds": people.iter().map(|p| p.public_id.as_str()).collect::<Vec<_>>(),
                }),
                now,
            )?;
            let view = list(&tx)?;
            tx.commit()?;
            Ok(Changed::Done(view, Ended::default()))
        })
        .await?;
    answer(&state, changed).await
}

/// Changes who may open a shared mailbox. Who is taken off loses it at once.
/// Contacts Mailcow only afterwards, to turn their app passwords off. See the
/// module docs.
#[utoipa::path(
    post,
    path = "/admin/shared-mailboxes/{address}/people",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("address" = String, Path, description = "The mailbox")),
    request_body = SharedMailboxPeopleInput,
    responses(
        (status = 200, description = "Changed", body = SharedMailboxesResponse),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`: the mailbox is not shared", body = ApiError),
        (status = 409, description = "`conflict`: it is somebody's own mailbox now, so nobody can be added", body = ApiError),
        (status = 422, description = "`validation_failed` (`people`: `invalid`, `too_many`)", body = ApiError),
    )
)]
pub async fn change_people(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(address): Path<String>,
    ApiJson(input): ApiJson<SharedMailboxPeopleInput>,
) -> ApiResult<Json<SharedMailboxesResponse>> {
    refuse_from_recovery(&current, "shared mailboxes")?;
    let mailbox = shared_param(&address)?;
    let now = state.clock().now();
    // Only opening the mailbox to somebody needs a proof, not taking it away.
    if !input.add.is_empty() {
        super::account::require_proof(&current, now)?;
    }
    if input.add.len() > MAX_PEOPLE || input.remove.len() > MAX_PEOPLE {
        return Err(too_many());
    }
    let who = actor(&current, ip);
    let changed = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !super::people::actor_still_administrator(&tx, &current)? {
                return Ok(Changed::Refused(super::people::no_longer_administrator()));
            }
            if shared::shared_on(&tx, &mailbox)?.is_none() {
                return Ok(Changed::Refused(not_shared()));
            }
            let mut ended = Ended::default();
            let (mut removed, mut removed_ids) = (Vec::new(), Vec::new());
            for id in &input.remove {
                // Somebody who left WeMailIt meanwhile is off the list already.
                let Some(user) = store::user_by_public_id(&tx, id)? else {
                    continue;
                };
                if shared::unpick(&tx, &mailbox, user.id)? {
                    ended.end(&tx, user.id, &user.public_id, &mailbox, now)?;
                    removed.push(user.name);
                    removed_ids.push(user.public_id);
                }
            }
            let (mut added, mut added_ids) = (Vec::new(), Vec::new());
            if !input.add.is_empty() {
                if other_mailcow(&tx, &mailbox)? {
                    return Ok(Changed::Refused(conflict(
                        "This mailbox was shared on another Mailcow, so nobody can be added. Stop \
                         Sharing it, then share it again. Nothing was changed.",
                    )));
                }
                if let Some(name) = owner_name(&tx, &mailbox)? {
                    return Ok(Changed::Refused(conflict(&format!(
                        "This is {name}'s own mailbox now, so nobody else can be added. Nothing \
                         was changed."
                    ))));
                }
                let Some(people) = choose(&tx, &input.add)? else {
                    return Ok(Changed::Refused(unknown_person()));
                };
                for p in people {
                    if shared::pick(&tx, &mailbox, p.id, now)? {
                        added.push(p.name);
                        added_ids.push(p.public_id);
                    }
                }
            }
            if !added.is_empty() || !removed.is_empty() {
                audit_detail(
                    &tx,
                    &who,
                    PEOPLE_CHANGED,
                    json!({
                        "target": mailbox,
                        "result": "done",
                        "added": added,
                        "addedIds": added_ids,
                        "removed": removed,
                        "removedIds": removed_ids,
                    }),
                    now,
                )?;
            }
            let view = list(&tx)?;
            tx.commit()?;
            Ok(Changed::Done(view, ended))
        })
        .await?;
    answer(&state, changed).await
}

/// Stops sharing a mailbox: everyone loses it at once. The mailbox and its mail
/// stay on the mail server.
#[utoipa::path(
    post,
    path = "/admin/shared-mailboxes/{address}/stop",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("address" = String, Path, description = "The mailbox")),
    responses(
        (status = 200, description = "No longer shared", body = SharedMailboxesResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also the recovery sign-in) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: the mailbox is not shared", body = ApiError),
    )
)]
pub async fn stop_sharing(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(address): Path<String>,
) -> ApiResult<Json<SharedMailboxesResponse>> {
    refuse_from_recovery(&current, "shared mailboxes")?;
    let mailbox = shared_param(&address)?;
    let now = state.clock().now();
    let who = actor(&current, ip);
    let changed = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !super::people::actor_still_administrator(&tx, &current)? {
                return Ok(Changed::Refused(super::people::no_longer_administrator()));
            }
            let people = shared::picked(&tx, &mailbox)?;
            if !shared::stop_sharing(&tx, &mailbox)? {
                return Ok(Changed::Refused(not_shared()));
            }
            let mut ended = Ended::default();
            let (mut removed, mut removed_ids) = (Vec::new(), Vec::new());
            for (user_id, name) in people {
                if let Some(user) = store::user_by_id(&tx, user_id)? {
                    ended.end(&tx, user_id, &user.public_id, &mailbox, now)?;
                    removed_ids.push(user.public_id);
                }
                removed.push(name);
            }
            audit_detail(
                &tx,
                &who,
                STOPPED,
                json!({
                    "target": mailbox,
                    "result": "done",
                    "removed": removed,
                    "removedIds": removed_ids,
                }),
                now,
            )?;
            let view = list(&tx)?;
            tx.commit()?;
            Ok(Changed::Done(view, ended))
        })
        .await?;
    answer(&state, changed).await
}

// ---------------------------------------------------------------------------
// The person
// ---------------------------------------------------------------------------

/// Settings, Mail Accounts: the shared mailboxes the person was given and
/// added, and who else can open their own mailbox.
#[utoipa::path(
    get,
    path = "/account/shared-mailboxes",
    tag = "account",
    security(("session" = [])),
    responses(
        (status = 200, description = "The person's shared mailboxes", body = OwnSharedMailboxesResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
    )
)]
pub async fn own_shared_mailboxes(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<Json<OwnSharedMailboxesResponse>> {
    let user = current.session.user.clone();
    let owner = mail::owner_of(&user.public_id)?.as_str().to_owned();
    let view = state
        .db()
        .call(move |c| {
            let links = shared::links(c)?;
            let own = shared::own_mailboxes(c)?;
            let otherwise = shared::linked_otherwise(c, user.id)?;
            let saved: HashSet<i64> = store::mail_secret_versions(c, &owner)?
                .into_iter()
                .map(|v| v.0)
                .collect();
            let others = |mailbox: &str| -> Vec<String> {
                links
                    .iter()
                    .filter(|l| l.user_id != user.id && l.mailbox == mailbox)
                    .map(|l| l.name.clone())
                    .collect()
            };
            let added: Vec<AddedMailboxView> = links
                .iter()
                .filter(|l| l.user_id == user.id)
                .map(|l| AddedMailboxView {
                    account_id: l.account_id.to_string(),
                    address: l.mailbox.clone(),
                    added_at: l.linked_at,
                    connected: saved.contains(&l.account_id),
                    others: others(&l.mailbox),
                })
                .collect();
            let connected = connected_mailcow(c)?;
            let elsewhere: HashSet<String> = shared::all(c)?
                .into_iter()
                .filter(|m| connected.as_ref().is_some_and(|a| *a != m.mailcow))
                .map(|m| m.mailbox)
                .collect();
            let available = shared::given_to(c, user.id)?
                .into_iter()
                .filter(|m| !elsewhere.contains(m))
                .filter(|m| !added.iter().any(|a| a.address == *m))
                .filter(|m| {
                    !otherwise
                        .iter()
                        .any(|a| client::same_mailbox_any_form(a, m))
                })
                // Somebody's own by now: it can no longer be added (D11).
                .filter(|m| {
                    !own.iter()
                        .any(|(a, _, _)| client::same_mailbox_any_form(a, m))
                })
                .map(|address| GivenMailboxView {
                    others: others(&address),
                    address,
                })
                .collect();
            let own_shared_with = links
                .iter()
                .filter(|l| {
                    l.user_id != user.id
                        && own.iter().any(|(a, id, _)| {
                            *id == user.id && client::same_mailbox_any_form(a, &l.mailbox)
                        })
                })
                .map(|l| SharedWithView {
                    name: l.name.clone(),
                    added_at: l.linked_at,
                })
                .collect();
            Ok(OwnSharedMailboxesResponse {
                available,
                added,
                own_shared_with,
            })
        })
        .await?;
    Ok(Json(view))
}

/// Unlinks a shared mailbox from the person alone: hidden at once, its app
/// password erased here and then turned off in Mailcow. They stay picked, so
/// they can add it again.
#[utoipa::path(
    post,
    path = "/account/shared-mailboxes/{address}/unlink",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    params(("address" = String, Path, description = "The mailbox")),
    responses(
        (status = 204, description = "Unlinked"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (the recovery sign-in) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: the person has not added this mailbox", body = ApiError),
        (status = 409, description = "`conflict`: another window is changing the person's mailboxes", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn unlink_shared_mailbox(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(address): Path<String>,
) -> ApiResult<StatusCode> {
    require_standard(&current)?;
    let mailbox = shared_param(&address)?;
    let user = current.session.user.clone();
    throttle_hit(&state, Scope::MailboxLinkRequests, &user)?;
    let owner = mail::owner_of(&user.public_id)?;
    let _guard = OwnerGuard::take(&state, owner.as_str())?;
    let who = actor(&current, ip);
    let now = state.clock().now();
    let ended = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            let mut ended = Ended::default();
            ended.end(&tx, user.id, &user.public_id, &mailbox, now)?;
            if !ended.accounts.is_empty() {
                audit_detail(
                    &tx,
                    &who,
                    UNLINKED,
                    json!({
                        "target": mailbox,
                        "result": "done",
                        "person": user.name,
                        "personId": user.public_id,
                    }),
                    now,
                )?;
            }
            tx.commit()?;
            Ok(ended)
        })
        .await?;
    if ended.accounts.is_empty() {
        return Err(AppError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "You have not added this mailbox.",
        ));
    }
    ended.finish(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

fn require_standard(current: &CurrentSession) -> ApiResult<()> {
    if current.session.kind == SessionKind::Standard {
        Ok(())
    } else {
        Err(AppError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "This sign-in cannot change your mailboxes. Sign in normally.",
        ))
    }
}

/// `handle` for adding another account to `user_id`'s mail. The shared mailboxes
/// an administrator gave them (as many as they like, D1) take up no room under
/// `WEMAILIT_MAIL_MAX_ACCOUNTS_PER_USER`. Only accounts that are really there
/// count, not what a failed Add left behind.
pub(super) async fn make_room(
    state: &AppState,
    user_id: i64,
    handle: wemailit_core::OwnerHandle,
) -> wemailit_core::OwnerHandle {
    let shared = match state.db().call(move |c| shared::accounts(c, user_id)).await {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!(error = %e, "could not look for shared mailboxes");
            return handle;
        }
    };
    if shared.is_empty() {
        return handle;
    }
    // All of the person's accounts, as the limit counts them.
    let all = state.engine().for_owner(handle.owner().clone());
    match all.accounts().await {
        Ok(there) => {
            let n = there.iter().filter(|a| shared.contains(&a.id.0)).count();
            handle.with_more_accounts(u32::try_from(n).unwrap_or(0))
        }
        Err(e) => {
            tracing::warn!(code = e.code.as_str(), "could not count shared mailboxes");
            handle
        }
    }
}

/// Whether `user_id` may add `mailbox` now; the refusal if not. Asked before
/// anything is made, and again in the transaction that records the link.
pub(super) fn may_add(c: &Conn, user_id: i64, mailbox: &str) -> anyhow::Result<Option<Failure>> {
    if !shared::may_open(c, user_id, &mailbox.to_ascii_lowercase())? {
        // The same for a mailbox that is not shared: nobody learns that it is.
        return Ok(Some(Failure::refused(
            "not_picked",
            AppError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "This mailbox has not been given to you.",
            ),
        )));
    }
    if other_mailcow(c, &mailbox.to_ascii_lowercase())? {
        return Ok(Some(Failure::refused(
            "other_mailcow",
            conflict(
                "This mailbox was shared on another Mailcow. Ask an administrator to share it \
                 again.",
            ),
        )));
    }
    if owner_name(c, mailbox)?.is_some() {
        return Ok(Some(Failure::refused(
            "somebodys_own",
            conflict("This is somebody's own mailbox now, so it can no longer be added."),
        )));
    }
    Ok(None)
}

/// The answer of adding a shared mailbox.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddSharedMailboxResponse {
    /// `linked`, or `running`: it is still being added.
    pub result: LinkToMeResult,
}

/// Adds a shared mailbox the person was given to their mail, or connects it
/// again: WeMailIt makes an app password for them alone in Mailcow, and shows it
/// to nobody. See the module docs.
#[utoipa::path(
    post,
    path = "/account/shared-mailboxes/{address}/add",
    tag = "account",
    security(("session" = [], "csrf" = [])),
    params(("address" = String, Path, description = "The mailbox")),
    responses(
        (status = 200, description = "Added, or still running", body = AddSharedMailboxResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (the recovery sign-in) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: not given to the person", body = ApiError),
        (status = 409, description = "`conflict` (added already, somebody's own mailbox now, sign-in blocked, IMAP off, the Mail Server is not this Mailcow, or another change runs), `mailcow_not_set_up`, `mailcow_changes_off`, `mailcow_read_only_key` or `mailcow_key_refused`", body = ApiError),
        (status = 422, description = "`mailcow_refused`, or `mail_authentication_failed`: the mail server did not accept the new app password, which was turned off again", body = ApiError),
        (status = 429, description = "`rate_limited` or `mailcow_paused`", body = ApiError),
        (status = 502, description = "`mailcow_unreachable`, `mailcow_outcome_unknown` or `mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mailcow_unreachable`", body = ApiError),
    )
)]
pub async fn add_shared_mailbox(
    State(state): State<AppState>,
    current: CurrentSession,
    ClientIp(ip): ClientIp,
    Path(address): Path<String>,
) -> ApiResult<Json<AddSharedMailboxResponse>> {
    let answer_by = tokio::time::Instant::now() + link_to_me::ANSWER_WAIT;
    require_standard(&current)?;
    let mailbox = shared_param(&address)?;
    let user = current.session.user.clone();
    throttle_hit(&state, Scope::MailboxLinkRequests, &user)?;
    let (user_id, m) = (user.id, mailbox.clone());
    if let Some(refused) = state.db().call(move |c| may_add(c, user_id, &m)).await? {
        return Err(refused.error);
    }
    let loaded = link_to_me::changeable(&state).await.map_err(api_error)?;
    let owner = mail::owner_of(&user.public_id)?;
    let guard = OwnerGuard::take(&state, owner.as_str())?;
    let who = actor(&current, ip);
    let kind = Kind::Shared {
        current: Box::new(current),
    };
    let (name, id) = (user.name.clone(), user.public_id.clone());
    let job = match Job::new(
        &state,
        loaded,
        (Some(who.clone()), ip),
        (user, owner, guard),
        mailbox.clone(),
        kind,
    )
    .await
    {
        Ok(job) => job,
        // Recorded too.
        Err(f) => {
            let d = json!({
                "target": mailbox,
                "person": name,
                "personId": id,
                "result": f.result,
                "reason": f.reason,
            });
            let now = state.clock().now();
            state
                .db()
                .call(move |c| audit_detail(c, &who, ADDED, d, now))
                .await?;
            return Err(f.error);
        }
    };
    let task = state.mailcow_change_tasks().spawn(job.run());
    let result = match tokio::time::timeout_at(answer_by, task).await {
        Ok(Ok(done)) => {
            done.map_err(|f| f.error)?;
            LinkToMeResult::Linked
        }
        Ok(Err(e)) => {
            return Err(AppError::Internal(anyhow::anyhow!(
                "the task adding a shared mailbox failed: {e}"
            )))
        }
        Err(_) => LinkToMeResult::Running,
    };
    Ok(Json(AddSharedMailboxResponse { result }))
}
