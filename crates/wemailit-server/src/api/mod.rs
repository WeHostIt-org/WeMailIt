//! JSON API, version 1, mounted under `/api/v1`.
//!
//! The `OpenAPI` document is generated from this module with `utoipa` and committed to
//! `api/openapi.json`. Regenerate it with `scripts/gen-openapi.sh` after changing the API.
//!
//! # Access control
//!
//! Routes can only be added through [`Routes::add`], which requires an [`Access`]
//! class and wraps the handler in [`guard`]. `tests/routes.rs` checks the full table:
//! which routes are public, that every non-public route refuses requests without a
//! session, and that every administrator route refuses other people.
//!
//! Every response produced by the table (including its 404 and 405 answers and the
//! cross-site refusal) carries a [`Classified`] marker. [`require_classified`], applied
//! by [`crate::app`] around the whole application, replaces any `/api/v1` response
//! without it by a `500`, so a route attached to the router anywhere else (for
//! example directly in `app`) cannot answer.
//!
//! # CSRF
//!
//! Three layers, all on by default:
//!
//! 1. **Cross-site check** ([`same_origin`]) on every unsafe request (anything but
//!    `GET`/`HEAD`/`OPTIONS`): refused if `Sec-Fetch-Site` is present and not
//!    `same-origin`/`none`, or if `Origin` is present and does not match the public
//!    origin (`WEMAILIT_PUBLIC_URL`) or, without one, the `Host` header and the
//!    expected scheme (`https`; `http` only for `localhost`/loopback hosts, which
//!    browsers treat as secure, or with `WEMAILIT_INSECURE_DEV_COOKIES`). This also
//!    covers the sign-in and setup-code endpoints, which have no session yet (login
//!    CSRF).
//! 2. **Synchronizer token** for every unsafe request on a session, setup session or
//!    pending sign-in:
//!    the `X-CSRF-Token` header must equal HMAC-SHA256(CSRF subkey, purpose ‖ session
//!    token), returned by the sign-in, `GET /auth/session`, `POST /setup/session`,
//!    `GET /setup/session` and `GET /auth/two-step` responses (purposes `session`,
//!    `setup`, `pending`, so one never validates as another). It is derived rather than stored, changes with
//!    every session, and cannot be computed without both the `HttpOnly` cookie and the
//!    server key. Unlike `SameSite=Lax` alone, it also stops requests from sibling
//!    subdomains (same site, different origin), e.g. another web app on the mail
//!    domain.
//! 3. **JSON only**: bodies must be `application/json`, which a cross-origin page
//!    cannot send without a CORS preflight, and the server never answers preflights.

pub mod account;
pub mod admin;
pub mod auth;
pub mod calendar;
pub mod calendar_export;
pub mod calendar_freebusy;
pub mod calendar_meeting;
pub mod calendar_subscribe;
pub mod calendar_write;
pub mod contacts;
pub mod contacts_lists;
pub mod contacts_merge;
pub mod contacts_write;
pub mod devices;
pub mod download;
pub mod drafts;
pub mod error;
pub mod extract;
pub mod filters;
pub mod later;
pub mod link_to_me;
pub mod links;
pub mod mail;
pub mod mail_actions;
pub mod mail_html;
pub mod mail_images;
pub mod mail_pictures;
pub mod mail_search;
pub mod mail_tags;
pub mod mailbox_login;
pub mod mailcow;
pub mod oidc;
pub mod passkeys;
pub mod password_links;
pub mod people;
pub mod send;
pub mod setup;
pub mod shared_mailboxes;
pub mod signatures;
pub mod sso_admin;
pub mod sso_mail;
pub mod sync_settings;
pub mod two_step;
pub mod vacation;

use std::collections::BTreeMap;

use axum::{
    extract::{DefaultBodyLimit, Request, State},
    handler::Handler,
    http::{header, Method},
    middleware::{from_fn_with_state, Next},
    response::{IntoResponse, Response},
    routing::{on, MethodFilter, MethodRouter},
    Json, Router,
};
use serde::Serialize;
use utoipa::{
    openapi::security::{ApiKey, ApiKeyValue, SecurityScheme},
    Modify, OpenApi, ToSchema,
};

use self::error::{ApiError, AppError, ErrorCode};
use self::extract::MAX_BODY_BYTES;
use crate::AppState;

/// Who may call a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Access {
    /// Anyone. Keep this list short; `tests/routes.rs` pins it.
    Public,
    /// A setup session (`POST /setup/session`), only while setup is incomplete.
    SetupSession,
    /// A pending sign-in: the password was accepted and a second step is
    /// needed (see [`two_step`]). Not authenticated: only the `/auth/two-step`
    /// routes accept it, and every other class answers it like no cookie.
    PendingSignIn,
    /// Any signed-in user.
    SignedIn,
    /// A signed-in administrator.
    Administrator,
    /// The signed-in person's own mail: a signed-in session that is not a
    /// recovery session. The handler gets only an owner-scoped engine handle for
    /// that person (see [`mail`]); administrators have no extra access.
    Mail,
    /// A linked desktop app: its device token in `Authorization: Bearer`.
    /// Only the `/device/` routes (see [`devices`]); no cookie, no CSRF token.
    Device,
}

/// One registered route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteInfo {
    /// HTTP method.
    pub method: Method,
    /// Path below `/api/v1` (or below [`SSO_PREFIX`] for [`sso_routes`]).
    pub path: &'static str,
    /// Access class.
    pub access: Access,
    /// A passive request: it does not refresh the session's `last_seen_at`, so
    /// it neither keeps the session from idling out nor counts as the person
    /// being active (background sync). Only `GET /mail/sync-status`, which an
    /// open mail window asks about by itself; `tests/routes.rs` pins it.
    pub passive: bool,
    /// Passive when asked: a `GET` mail read that the mail window also makes by
    /// itself (loading the lists again after a sync by itself), or the one
    /// `POST` lookup that changes nothing (`POST /mail/contacts/senders`). A
    /// request of the route's method that carries [`extract::PASSIVE_HEADER`]
    /// is checked as a [`passive`] one; without the header, and on every other
    /// method, it is ordinary. The
    /// passive check enforces everything the ordinary one does and differs only
    /// in not refreshing the idle time. `tests/routes.rs` pins the list.
    ///
    /// [`passive`]: RouteInfo::passive
    pub passive_when_asked: bool,
}

/// How a route's session check treats the idle time (see [`RouteInfo::passive`]
/// and [`RouteInfo::passive_when_asked`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Idle {
    /// The check refreshes `last_seen_at`.
    Ordinary,
    /// The check never refreshes it.
    Passive,
    /// Passive for a `GET` that carries [`extract::PASSIVE_HEADER`]; ordinary
    /// otherwise.
    PassiveWhenAsked,
    /// Passive for a `POST` lookup that changes nothing (its words travel in
    /// the body, not the URL) and carries [`extract::PASSIVE_HEADER`];
    /// ordinary otherwise. The CSRF check is the same as on every `POST`.
    LookupWhenAsked,
}

impl Idle {
    /// Whether this request is checked passively. The header counts only on a
    /// `GET` to a route marked passive when asked; everywhere else it is
    /// ignored.
    fn passive_for(self, req: &Request) -> bool {
        match self {
            Self::Ordinary => false,
            Self::Passive => true,
            Self::PassiveWhenAsked => {
                *req.method() == Method::GET && extract::asks_passive(req.headers())
            }
            Self::LookupWhenAsked => {
                *req.method() == Method::POST && extract::asks_passive(req.headers())
            }
        }
    }
}

/// Builds the route table. Every route goes through [`Routes::add`].
pub struct Routes {
    state: AppState,
    paths: BTreeMap<&'static str, MethodRouter<AppState>>,
    info: Vec<RouteInfo>,
}

impl Routes {
    fn new(state: AppState) -> Self {
        Self {
            state,
            paths: BTreeMap::new(),
            info: Vec::new(),
        }
    }

    /// Registers `handler` for `method path`, guarded by `access`.
    ///
    /// # Panics
    ///
    /// Panics at start-up on an unsupported method or a duplicate route, which are
    /// programming errors caught by every test run.
    #[allow(clippy::panic)]
    fn add<H, T>(self, method: Method, path: &'static str, access: Access, handler: H) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        assert!(
            access != Access::Mail,
            "mail routes are added with Routes::mail"
        );
        let Ok(filter) = MethodFilter::try_from(method.clone()) else {
            panic!("unsupported method {method}");
        };
        self.insert(method, path, access, Idle::Ordinary, on(filter, handler))
    }

    /// Registers a mail handler for `method path` under [`Access::Mail`]. The
    /// handler is stateless (`Handler<T, ()>`): it cannot extract the application
    /// state, so all it can reach is the [`mail::MailAccess`] the guard inserts.
    ///
    /// # Panics
    ///
    /// As [`Routes::add`].
    #[allow(clippy::panic)]
    fn mail<H, T>(self, method: Method, path: &'static str, handler: H) -> Self
    where
        H: Handler<T, ()>,
        T: 'static,
    {
        let Ok(filter) = MethodFilter::try_from(method.clone()) else {
            panic!("unsupported method {method}");
        };
        let mr: MethodRouter<AppState> = on(filter, handler).with_state(());
        self.insert(method, path, Access::Mail, Idle::Ordinary, mr)
    }

    /// [`Routes::mail`] for a passive `GET` that the mail window sends by
    /// itself, not because the person did something: it does not refresh the
    /// session's idle time (see [`RouteInfo::passive`]).
    ///
    /// # Panics
    ///
    /// As [`Routes::add`].
    fn mail_passive<H, T>(self, path: &'static str, handler: H) -> Self
    where
        H: Handler<T, ()>,
        T: 'static,
    {
        let mr: MethodRouter<AppState> = on(MethodFilter::GET, handler).with_state(());
        self.insert(Method::GET, path, Access::Mail, Idle::Passive, mr)
    }

    /// [`Routes::mail`] for a `GET` mail read that the mail window also makes by
    /// itself: passive when the request asks with [`extract::PASSIVE_HEADER`]
    /// (see [`RouteInfo::passive_when_asked`]), ordinary otherwise.
    fn mail_read<H, T>(self, path: &'static str, handler: H) -> Self
    where
        H: Handler<T, ()>,
        T: 'static,
    {
        let mr: MethodRouter<AppState> = on(MethodFilter::GET, handler).with_state(());
        self.insert(Method::GET, path, Access::Mail, Idle::PassiveWhenAsked, mr)
    }

    /// [`Routes::mail`] for a `POST` lookup that changes nothing and that the
    /// mail window also makes by itself (the sender check of a message list
    /// loaded again after a sync by itself): passive when the request asks
    /// with [`extract::PASSIVE_HEADER`], ordinary otherwise. A `POST` keeps
    /// the addresses looked up out of the URL.
    fn mail_lookup<H, T>(self, path: &'static str, handler: H) -> Self
    where
        H: Handler<T, ()>,
        T: 'static,
    {
        let mr: MethodRouter<AppState> = on(MethodFilter::POST, handler).with_state(());
        self.insert(Method::POST, path, Access::Mail, Idle::LookupWhenAsked, mr)
    }

    #[allow(clippy::panic)]
    fn insert(
        mut self,
        method: Method,
        path: &'static str,
        access: Access,
        idle: Idle,
        mr: MethodRouter<AppState>,
    ) -> Self {
        assert!(
            !self
                .info
                .iter()
                .any(|r| r.method == method && r.path == path),
            "duplicate route {method} {path}"
        );
        let mr = mr.route_layer(from_fn_with_state(
            self.state.clone(),
            move |state: State<AppState>, req: Request, next: Next| {
                guard(access, idle, state, req, next)
            },
        ));
        let merged = match self.paths.remove(path) {
            Some(existing) => existing.merge(mr),
            None => mr,
        };
        self.paths.insert(path, merged);
        self.info.push(RouteInfo {
            method,
            path,
            access,
            passive: idle == Idle::Passive,
            passive_when_asked: matches!(idle, Idle::PassiveWhenAsked | Idle::LookupWhenAsked),
        });
        self
    }

    fn finish(self) -> (Router, Vec<RouteInfo>) {
        let mut router = Router::new();
        for (path, mr) in self.paths {
            // `layer` (unlike `route_layer`) also covers the method router's 405
            // answer, so every response for a table path is marked.
            router = router.route(path, mr.layer(axum::middleware::from_fn(mark_classified)));
        }
        let router = router
            .fallback(not_found)
            .layer(from_fn_with_state(self.state.clone(), same_origin))
            .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
            .with_state(self.state);
        (router, self.info)
    }
}

/// The API router and its route table.
#[allow(clippy::too_many_lines)] // one entry per route, kept together
pub fn routes(state: &AppState) -> (Router, Vec<RouteInfo>) {
    use Access::{Administrator, Device, PendingSignIn, Public, SetupSession, SignedIn};
    Routes::new(state.clone())
        // System.
        .add(Method::GET, "/health", Public, health)
        .add(Method::GET, "/openapi.json", Public, openapi_json)
        // First-time setup.
        .add(Method::GET, "/setup/status", Public, setup::status)
        .add(
            Method::POST,
            "/setup/session",
            Public,
            setup::create_session,
        )
        .add(
            Method::GET,
            "/setup/session",
            SetupSession,
            setup::get_session,
        )
        .add(
            Method::POST,
            "/setup/mail-server/detect",
            SetupSession,
            setup::detect_mail_server,
        )
        .add(
            Method::POST,
            "/setup/mail-server/look-up",
            SetupSession,
            setup::look_up_mail_settings,
        )
        .add(
            Method::POST,
            "/setup/sso/test",
            SetupSession,
            setup::test_sso,
        )
        .add(
            Method::POST,
            "/setup/complete",
            SetupSession,
            setup::complete,
        )
        // Sign-in.
        .add(Method::GET, "/auth/methods", Public, auth::methods)
        .add(Method::POST, "/auth/login", Public, auth::login)
        .add(Method::POST, "/auth/recovery", Public, auth::recovery)
        .add(Method::GET, "/auth/session", SignedIn, auth::session)
        .add(Method::POST, "/auth/logout", SignedIn, auth::logout)
        .add(
            Method::POST,
            "/auth/password",
            SignedIn,
            auth::change_password,
        )
        // Two-step verification at sign-in (pending sign-in only).
        .add(
            Method::GET,
            "/auth/two-step",
            PendingSignIn,
            two_step::get_pending,
        )
        .add(
            Method::POST,
            "/auth/two-step/code",
            PendingSignIn,
            two_step::submit_code,
        )
        .add(
            Method::POST,
            "/auth/two-step/recovery-code",
            PendingSignIn,
            two_step::submit_recovery_code,
        )
        .add(
            Method::POST,
            "/auth/two-step/setup",
            PendingSignIn,
            two_step::start_setup,
        )
        .add(
            Method::POST,
            "/auth/two-step/setup/confirm",
            PendingSignIn,
            two_step::confirm_setup,
        )
        .add(
            Method::POST,
            "/auth/two-step/recovery-codes",
            PendingSignIn,
            two_step::new_recovery_codes,
        )
        .add(
            Method::POST,
            "/auth/two-step/finish",
            PendingSignIn,
            two_step::finish,
        )
        .add(
            Method::POST,
            "/auth/two-step/cancel",
            PendingSignIn,
            two_step::cancel,
        )
        // Passkeys and security keys (design/mockups/passkeys.html). Never a
        // device route (D25).
        .add(
            Method::POST,
            "/auth/passkey/begin",
            Public,
            passkeys::sign_in_begin,
        )
        .add(
            Method::POST,
            "/auth/passkey/finish",
            Public,
            passkeys::sign_in_finish,
        )
        .add(
            Method::POST,
            "/auth/two-step/security-key/begin",
            PendingSignIn,
            passkeys::second_step_begin,
        )
        .add(
            Method::POST,
            "/auth/two-step/security-key/finish",
            PendingSignIn,
            passkeys::second_step_finish,
        )
        .add(
            Method::POST,
            "/auth/two-step/setup/security-key/begin",
            PendingSignIn,
            passkeys::set_up_begin,
        )
        .add(
            Method::POST,
            "/auth/two-step/setup/security-key/finish",
            PendingSignIn,
            passkeys::set_up_finish,
        )
        .add(Method::GET, "/account/passkeys", SignedIn, passkeys::list)
        .add(
            Method::POST,
            "/account/passkeys/register/begin",
            SignedIn,
            passkeys::register_begin,
        )
        .add(
            Method::POST,
            "/account/passkeys/register/finish",
            SignedIn,
            passkeys::register_finish,
        )
        .add(
            Method::POST,
            "/account/passkeys/password-change-review",
            SignedIn,
            passkeys::password_change_review,
        )
        .add(
            Method::PUT,
            "/account/passkeys/{keyId}",
            SignedIn,
            passkeys::rename,
        )
        .add(
            Method::POST,
            "/account/passkeys/{keyId}/remove",
            SignedIn,
            passkeys::remove,
        )
        .add(
            Method::POST,
            "/account/confirm/passkey/begin",
            SignedIn,
            passkeys::confirm_begin,
        )
        .add(
            Method::POST,
            "/account/confirm/passkey/finish",
            SignedIn,
            passkeys::confirm_finish,
        )
        .add(
            Method::GET,
            "/admin/passkeys",
            Administrator,
            passkeys::admin_get,
        )
        .add(
            Method::PUT,
            "/admin/passkeys",
            Administrator,
            passkeys::admin_put,
        )
        .add(
            Method::GET,
            "/admin/people/{userId}/passkeys",
            Administrator,
            passkeys::admin_person_keys,
        )
        .add(
            Method::POST,
            "/admin/people/{userId}/passkeys/{keyId}/remove",
            Administrator,
            passkeys::admin_remove,
        )
        // Account Security (the signed-in person's own).
        .add(
            Method::GET,
            "/account/security",
            SignedIn,
            account::security,
        )
        .add(Method::POST, "/account/confirm", SignedIn, account::confirm)
        .add(
            Method::POST,
            "/account/confirm/provider",
            SignedIn,
            account::confirm_with_provider,
        )
        .add(
            Method::POST,
            "/account/two-step/setup",
            SignedIn,
            account::start_setup,
        )
        .add(
            Method::POST,
            "/account/two-step/setup/confirm",
            SignedIn,
            account::confirm_setup,
        )
        .add(
            Method::POST,
            "/account/two-step/recovery-codes",
            SignedIn,
            account::new_recovery_codes,
        )
        .add(
            Method::POST,
            "/account/two-step/disable",
            SignedIn,
            account::disable,
        )
        .add(
            Method::DELETE,
            "/account/trusted-browsers",
            SignedIn,
            account::forget_trusted_browsers,
        )
        .add(
            Method::DELETE,
            "/account/trusted-browsers/{browserId}",
            SignedIn,
            account::forget_trusted_browser,
        )
        .add(
            Method::DELETE,
            "/account/sessions",
            SignedIn,
            account::sign_out_other_sessions,
        )
        .add(
            Method::DELETE,
            "/account/sessions/{sessionId}",
            SignedIn,
            account::sign_out_session,
        )
        // Administration.
        .add(
            Method::GET,
            "/admin/settings/general",
            Administrator,
            admin::get_general,
        )
        .add(
            Method::PUT,
            "/admin/settings/general",
            Administrator,
            admin::put_general,
        )
        .add(
            Method::GET,
            "/admin/settings/sign-in",
            Administrator,
            admin::get_sign_in,
        )
        .add(
            Method::PUT,
            "/admin/settings/sign-in",
            Administrator,
            admin::put_sign_in,
        )
        .add(
            Method::GET,
            "/admin/settings/mail-server",
            Administrator,
            admin::get_mail_server,
        )
        .add(
            Method::PUT,
            "/admin/settings/mail-server",
            Administrator,
            admin::put_mail_server,
        )
        .add(
            Method::DELETE,
            "/admin/settings/mail-server",
            Administrator,
            admin::delete_mail_server,
        )
        .add(
            Method::GET,
            "/admin/two-step",
            Administrator,
            admin::get_two_step,
        )
        .add(
            Method::PUT,
            "/admin/two-step",
            Administrator,
            admin::put_two_step,
        )
        .add(
            Method::POST,
            "/admin/two-step/people/{userId}/reset",
            Administrator,
            admin::reset_two_step,
        )
        .add(
            Method::GET,
            "/admin/single-sign-on",
            Administrator,
            sso_admin::get_single_sign_on,
        )
        .add(
            Method::POST,
            "/admin/single-sign-on/providers/{providerId}/people/{userId}/allow-relink",
            Administrator,
            sso_admin::allow_relink,
        )
        .add(
            Method::POST,
            "/admin/single-sign-on/providers/{providerId}/people/{userId}/cancel-relink",
            Administrator,
            sso_admin::cancel_relink,
        )
        .add(
            Method::POST,
            "/admin/single-sign-on/providers/{providerId}/allow-relink-all",
            Administrator,
            sso_admin::allow_relink_all,
        )
        .add(
            Method::PUT,
            "/admin/single-sign-on/providers/{providerId}",
            Administrator,
            sso_admin::change_provider,
        )
        .add(
            Method::POST,
            "/admin/single-sign-on/providers/{providerId}/check",
            Administrator,
            sso_admin::check_provider,
        )
        .add(
            Method::POST,
            "/admin/single-sign-on/providers/{providerId}/test",
            Administrator,
            sso_admin::test_provider,
        )
        .add(
            Method::POST,
            "/admin/single-sign-on/providers/{providerId}/remove",
            Administrator,
            sso_admin::remove_provider,
        )
        .add(
            Method::POST,
            "/admin/single-sign-on/providers/{providerId}/people/{userId}/remove-link",
            Administrator,
            sso_admin::remove_link,
        )
        .add(
            Method::POST,
            "/admin/single-sign-on/providers/{providerId}/people/{userId}/mailbox/connect",
            Administrator,
            sso_mail::connect_person,
        )
        .add(
            Method::POST,
            "/admin/single-sign-on/providers/{providerId}/people/{userId}/mailbox/disconnect",
            Administrator,
            sso_mail::disconnect_person,
        )
        .add(
            Method::POST,
            "/admin/single-sign-on/providers/{providerId}/invitations",
            Administrator,
            sso_admin::add_person,
        )
        .add(
            Method::POST,
            "/admin/single-sign-on/providers/{providerId}/invitations/{invitationId}/cancel",
            Administrator,
            sso_admin::cancel_person,
        )
        .add(
            Method::GET,
            "/admin/audit-log",
            Administrator,
            admin::audit_log,
        )
        // Administration · Mailcow (see `mailcow`): every route is for
        // administrators; changes are also gated by the switch, a read-write
        // key and Confirm It Is You inside the handlers. No route deletes
        // anything in Mailcow.
        .add(
            Method::GET,
            "/admin/mailcow",
            Administrator,
            mailcow::get_status,
        )
        .add(
            Method::POST,
            "/admin/mailcow/test",
            Administrator,
            mailcow::test_connection,
        )
        .add(
            Method::PUT,
            "/admin/mailcow/connection",
            Administrator,
            mailcow::put_connection,
        )
        .add(
            Method::PUT,
            "/admin/mailcow/changes-allowed",
            Administrator,
            mailcow::put_changes_allowed,
        )
        .add(
            Method::POST,
            "/admin/mailcow/connection/remove",
            Administrator,
            mailcow::remove_connection,
        )
        .add(
            Method::GET,
            "/admin/mailcow/overview",
            Administrator,
            mailcow::get_overview,
        )
        .add(
            Method::GET,
            "/admin/mailcow/mailboxes",
            Administrator,
            mailcow::get_mailboxes,
        )
        .add(
            Method::POST,
            "/admin/mailcow/mailboxes",
            Administrator,
            mailcow::add_mailbox,
        )
        .add(
            Method::PUT,
            "/admin/mailcow/mailboxes/{address}",
            Administrator,
            mailcow::edit_mailbox,
        )
        .add(
            Method::POST,
            "/admin/mailcow/mailboxes/{address}/state",
            Administrator,
            mailcow::set_mailbox_state,
        )
        .add(
            Method::PUT,
            "/admin/mailcow/mailboxes/{address}/protocols",
            Administrator,
            mailcow::set_protocols,
        )
        .add(
            Method::POST,
            "/admin/mailcow/mailboxes/{address}/password-link",
            Administrator,
            mailcow::password_link,
        )
        .add(
            Method::POST,
            "/admin/mailcow/mailboxes/{address}/password-link/withdraw",
            Administrator,
            mailcow::withdraw_password_link,
        )
        .add(
            Method::GET,
            "/admin/mailcow/mailboxes/{address}/app-passwords",
            Administrator,
            mailcow::get_app_passwords,
        )
        .add(
            Method::POST,
            "/admin/mailcow/mailboxes/{address}/app-passwords",
            Administrator,
            mailcow::create_app_password,
        )
        .add(
            Method::POST,
            "/admin/mailcow/mailboxes/{address}/app-passwords/{id}/state",
            Administrator,
            mailcow::set_app_password_state,
        )
        .add(
            Method::POST,
            "/admin/mailcow/mailboxes/{address}/link-to-me",
            Administrator,
            link_to_me::link_to_me,
        )
        .add(
            Method::POST,
            "/admin/mailcow/mailboxes/{address}/unlink-from-me",
            Administrator,
            link_to_me::unlink_from_me,
        )
        // Shared mailboxes (see `shared_mailboxes`).
        .add(
            Method::GET,
            "/admin/shared-mailboxes",
            Administrator,
            shared_mailboxes::get_shared_mailboxes,
        )
        .add(
            Method::POST,
            "/admin/shared-mailboxes",
            Administrator,
            shared_mailboxes::share_mailbox,
        )
        .add(
            Method::POST,
            "/admin/shared-mailboxes/{address}/people",
            Administrator,
            shared_mailboxes::change_people,
        )
        .add(
            Method::POST,
            "/admin/shared-mailboxes/{address}/stop",
            Administrator,
            shared_mailboxes::stop_sharing,
        )
        .add(
            Method::GET,
            "/admin/mailcow/aliases",
            Administrator,
            mailcow::get_aliases,
        )
        .add(
            Method::POST,
            "/admin/mailcow/aliases",
            Administrator,
            mailcow::add_alias,
        )
        .add(
            Method::PUT,
            "/admin/mailcow/aliases/{id}",
            Administrator,
            mailcow::edit_alias,
        )
        .add(
            Method::POST,
            "/admin/mailcow/aliases/{id}/state",
            Administrator,
            mailcow::set_alias_state,
        )
        .add(
            Method::GET,
            "/admin/mailcow/domains",
            Administrator,
            mailcow::get_domains,
        )
        .add(
            Method::GET,
            "/admin/mailcow/quarantine",
            Administrator,
            mailcow::get_quarantine,
        )
        .add(
            Method::POST,
            "/admin/mailcow/quarantine/{id}/release",
            Administrator,
            mailcow::release_quarantine,
        )
        .add(
            Method::GET,
            "/admin/mailcow/queue",
            Administrator,
            mailcow::get_queue,
        )
        .add(
            Method::POST,
            "/admin/mailcow/queue/retry",
            Administrator,
            mailcow::retry_queue,
        )
        .add(
            Method::GET,
            "/admin/mailcow/logs/{kind}",
            Administrator,
            mailcow::get_log,
        )
        .add(
            Method::GET,
            "/admin/mailcow/changes",
            Administrator,
            mailcow::get_changes,
        )
        // The Reset Password page of a Mailcow mailbox (a one-time link;
        // throttled per client address).
        .add(
            Method::POST,
            "/mailbox-password/check",
            Public,
            mailcow::check_link,
        )
        .add(
            Method::POST,
            "/mailbox-password/set",
            Public,
            mailcow::set_password,
        )
        // Reset WeMailIt Password (see `password_links`): the administrator's
        // routes, the person's page (a one-time link; the sign-in limits per
        // client address) and the notice at their next sign-in.
        .add(
            Method::GET,
            "/admin/people/{userId}/password-link",
            Administrator,
            password_links::status,
        )
        .add(
            Method::POST,
            "/admin/people/{userId}/password-link",
            Administrator,
            password_links::make,
        )
        .add(
            Method::POST,
            "/admin/people/{userId}/password-link/withdraw",
            Administrator,
            password_links::withdraw,
        )
        .add(
            Method::POST,
            "/set-password/check",
            Public,
            password_links::check,
        )
        .add(
            Method::POST,
            "/set-password/set",
            Public,
            password_links::set,
        )
        .add(
            Method::GET,
            "/account/password-link-notice",
            SignedIn,
            password_links::notice,
        )
        .add(
            Method::POST,
            "/account/password-link-notice/dismiss",
            SignedIn,
            password_links::dismiss_notice,
        )
        // People and devices (see `people` and `devices`).
        .add(Method::GET, "/admin/people", Administrator, people::people)
        .add(
            Method::POST,
            "/admin/people",
            Administrator,
            people::add_person,
        )
        .add(
            Method::GET,
            "/admin/people/{userId}",
            Administrator,
            people::person,
        )
        .add(
            Method::POST,
            "/admin/people/{userId}/block",
            Administrator,
            people::block,
        )
        .add(
            Method::POST,
            "/admin/people/{userId}/unblock",
            Administrator,
            people::unblock,
        )
        .add(
            Method::POST,
            "/admin/people/{userId}/mailcow/block",
            Administrator,
            people::mailcow_block,
        )
        .add(
            Method::POST,
            "/admin/people/{userId}/mailcow/allow",
            Administrator,
            people::mailcow_allow,
        )
        .add(
            Method::GET,
            "/admin/devices",
            Administrator,
            people::devices,
        )
        .add(
            Method::POST,
            "/admin/devices/{deviceId}/lock",
            Administrator,
            people::lock_device,
        )
        .add(
            Method::POST,
            "/admin/devices/{deviceId}/unlock",
            Administrator,
            people::unlock_device,
        )
        .add(
            Method::POST,
            "/admin/devices/{deviceId}/unlink",
            Administrator,
            people::unlink_device,
        )
        .add(
            Method::GET,
            "/account/devices",
            SignedIn,
            devices::own_devices,
        )
        // The mailbox connected through single sign-on (see `sso_mail`).
        .add(
            Method::GET,
            "/account/single-sign-on-mailbox",
            SignedIn,
            sso_mail::get_own,
        )
        .add(
            Method::POST,
            "/account/single-sign-on-mailbox/check",
            SignedIn,
            sso_mail::check_own,
        )
        .add(
            Method::POST,
            "/account/single-sign-on-mailbox/connect",
            SignedIn,
            sso_mail::connect_own,
        )
        .add(
            Method::POST,
            "/account/single-sign-on-mailbox/disconnect",
            SignedIn,
            sso_mail::disconnect_own,
        )
        // The person's own links (see `links`).
        .add(
            Method::GET,
            "/account/mailbox",
            SignedIn,
            links::get_mailbox,
        )
        .add(
            Method::POST,
            "/account/mailbox",
            SignedIn,
            links::link_mailbox,
        )
        .add(
            Method::PUT,
            "/account/mailbox/{accountId}/password",
            SignedIn,
            links::replace_password,
        )
        .add(
            Method::POST,
            "/account/mailbox/{accountId}/unlink",
            SignedIn,
            links::unlink_mailbox,
        )
        .add(
            Method::GET,
            "/account/shared-mailboxes",
            SignedIn,
            shared_mailboxes::own_shared_mailboxes,
        )
        .add(
            Method::POST,
            "/account/shared-mailboxes/{address}/add",
            SignedIn,
            shared_mailboxes::add_shared_mailbox,
        )
        .add(
            Method::POST,
            "/account/shared-mailboxes/{address}/unlink",
            SignedIn,
            shared_mailboxes::unlink_shared_mailbox,
        )
        .add(
            Method::GET,
            "/account/sign-in-methods",
            SignedIn,
            links::sign_in_methods,
        )
        .add(
            Method::POST,
            "/account/sso/{providerId}/link",
            SignedIn,
            links::sso_link,
        )
        .add(
            Method::POST,
            "/account/sso/{providerId}/unlink",
            SignedIn,
            links::sso_unlink,
        )
        .add(Method::POST, "/device-links", Public, devices::create)
        .add(
            Method::POST,
            "/device-links/{requestId}/poll",
            Public,
            devices::poll,
        )
        .add(
            Method::GET,
            "/device-links/{requestId}",
            SignedIn,
            devices::get_request,
        )
        .add(
            Method::POST,
            "/device-links/{requestId}/approve",
            SignedIn,
            devices::approve,
        )
        .add(
            Method::POST,
            "/device-links/{requestId}/deny",
            SignedIn,
            devices::deny,
        )
        .add(Method::POST, "/device/check-in", Device, devices::check_in)
        .add(
            Method::POST,
            "/device/sign-in-requests",
            Device,
            devices::sign_in_request,
        )
        // Mail (the signed-in person's own; see `mail`). `mail_read`: the reads
        // the mail window also makes by itself after a sync by itself; passive
        // when a GET asks with `X-Passive-Request: 1` (see `RouteInfo`).
        .mail_read("/mail/accounts", mail::accounts)
        .mail_read("/mail/accounts/{accountId}/folders", mail::folders)
        .mail(
            Method::POST,
            "/mail/accounts/{accountId}/sync",
            mail::sync_account,
        )
        .mail_read(
            "/mail/folders/{folderId}/conversations",
            mail::conversations,
        )
        .mail(
            Method::POST,
            "/mail/folders/{folderId}/sync",
            mail::sync_folder,
        )
        .mail_read("/mail/conversations/{conversationId}", mail::conversation)
        .mail(Method::GET, "/mail/messages/{messageId}/body", mail::body)
        .mail(
            Method::GET,
            "/mail/messages/{messageId}/html",
            mail_html::message_document,
        )
        .mail(
            Method::GET,
            "/mail/messages/{messageId}/html/with-images",
            mail_html::message_document_with_images,
        )
        .mail(
            Method::POST,
            "/mail/messages/{messageId}/images",
            mail_images::load_images,
        )
        // Pictures in mail (see `mail_pictures`).
        .mail(
            Method::GET,
            "/mail/messages/{messageId}/pictures",
            mail_pictures::pictures,
        )
        .mail(
            Method::GET,
            "/mail/messages/{messageId}/pictures/{index}",
            mail_pictures::picture,
        )
        .mail(
            Method::GET,
            "/mail/messages/{messageId}/picture-archive",
            mail_pictures::picture_archive,
        )
        .mail(
            Method::POST,
            "/mail/messages/{messageId}/trusted-sender",
            mail_pictures::trust_sender,
        )
        .mail(
            Method::GET,
            "/mail/trusted-senders",
            mail_pictures::trusted_senders,
        )
        .mail(
            Method::DELETE,
            "/mail/trusted-senders/{senderId}",
            mail_pictures::remove_trusted_sender,
        )
        .mail(Method::POST, "/mail/search", mail::search)
        .mail(
            Method::POST,
            "/mail/search/server",
            mail_search::search_server,
        )
        .mail(
            Method::POST,
            "/mail/search/server/open",
            mail_search::open_server_hit,
        )
        .mail(
            Method::GET,
            "/mail/saved-searches",
            mail_search::list_saved_searches,
        )
        .mail(
            Method::POST,
            "/mail/saved-searches",
            mail_search::create_saved_search,
        )
        .mail(
            Method::PUT,
            "/mail/saved-searches/{savedSearchId}",
            mail_search::change_saved_search,
        )
        .mail(
            Method::POST,
            "/mail/saved-searches/{savedSearchId}/remove",
            mail_search::remove_saved_search,
        )
        .mail(
            Method::POST,
            "/mail/saved-searches/{savedSearchId}/restore",
            mail_search::restore_saved_search,
        )
        .mail(
            Method::GET,
            "/mail/messages/{messageId}/attachments/{index}",
            download::attachment,
        )
        .mail(
            Method::GET,
            "/mail/messages/{messageId}/attachment-archive",
            download::attachment_archive,
        )
        .mail(Method::GET, "/mail/limits", send::limits)
        // Background sync: the person's choice and its status (see `sync_settings`).
        .mail(
            Method::GET,
            "/mail/sync-settings",
            sync_settings::get_sync_settings,
        )
        .mail(
            Method::PUT,
            "/mail/sync-settings",
            sync_settings::put_sync_settings,
        )
        // Passive: an open window asks about it by itself, so it must not keep
        // the session alive or count as the person being active.
        .mail_passive("/mail/sync-status", sync_settings::sync_status)
        // Filters (see `filters`): the rules kept on the account's mail server.
        .mail(
            Method::GET,
            "/mail/accounts/{accountId}/filters",
            filters::get_filters,
        )
        .mail(
            Method::PUT,
            "/mail/accounts/{accountId}/filters",
            filters::put_filters,
        )
        .mail(
            Method::POST,
            "/mail/accounts/{accountId}/filters/apply",
            filters::apply_filter,
        )
        // Vacation Reply (see `vacation`): kept in the same filter script.
        .mail(
            Method::GET,
            "/mail/accounts/{accountId}/vacation",
            vacation::get_vacation,
        )
        .mail(
            Method::PUT,
            "/mail/accounts/{accountId}/vacation",
            vacation::put_vacation,
        )
        // Contacts (see `contacts`): read-only address books found and synced
        // through the DAV base, completion and the sender check.
        .mail_read("/mail/address-books", contacts::address_books)
        .mail(
            Method::POST,
            "/mail/accounts/{accountId}/contacts/sync",
            contacts::start_sync,
        )
        .mail_read(
            "/mail/accounts/{accountId}/contacts/sync",
            contacts::sync_status,
        )
        .mail(Method::POST, "/mail/contacts/query", contacts::query)
        .mail_read("/mail/contacts/{contactId}", contacts::contact)
        .mail(Method::POST, "/mail/contacts/complete", contacts::complete)
        // Contacts round three: lists (and people) as recipients.
        .mail(
            Method::POST,
            "/mail/contacts/recipients",
            contacts::recipients,
        )
        .mail_lookup("/mail/contacts/senders", contacts::senders)
        .mail(
            Method::POST,
            "/mail/contacts/recent/forget",
            contacts::forget_recent,
        )
        // Contacts changes (see `contacts_write`): written to the address
        // books on the mail server, only the writable ones.
        .mail(
            Method::POST,
            "/mail/address-books/{bookId}/contacts",
            contacts_write::create_contact,
        )
        .mail(
            Method::PUT,
            "/mail/contacts/{contactId}",
            contacts_write::update_contact,
        )
        .mail(
            Method::POST,
            "/mail/contacts/{contactId}/copy",
            contacts_write::copy_contact,
        )
        .mail(
            Method::POST,
            "/mail/contacts/delete",
            contacts_write::delete_contacts,
        )
        .mail_read("/mail/contacts/deleted", contacts_write::deleted_contacts)
        .mail(
            Method::POST,
            "/mail/contacts/deleted/restore",
            contacts_write::restore_contacts,
        )
        .mail(
            Method::POST,
            "/mail/contacts/export",
            contacts_write::export_contacts,
        )
        // Contact lists (see `contacts_lists`): made and changed in the
        // writable address books on the mail server.
        .mail(
            Method::POST,
            "/mail/address-books/{bookId}/lists",
            contacts_lists::create_list,
        )
        .mail(
            Method::PUT,
            "/mail/lists/{listId}",
            contacts_lists::update_list,
        )
        .mail(
            Method::POST,
            "/mail/lists/{listId}/copy",
            contacts_lists::copy_list,
        )
        .mail(
            Method::POST,
            "/mail/list-changes/{changeId}/undo",
            contacts_lists::undo_list_change,
        )
        .mail_read(
            "/mail/contacts/{contactId}/lists",
            contacts_lists::contact_lists,
        )
        // Duplicate contacts and merging (see `contacts_merge`): found from
        // the stored cards, merged on the mail server with copies kept.
        .mail_read(
            "/mail/accounts/{accountId}/contact-duplicates",
            contacts_merge::contact_duplicates,
        )
        .mail(
            Method::POST,
            "/mail/contact-duplicates/hidden",
            contacts_merge::hide_duplicates,
        )
        .mail(
            Method::POST,
            "/mail/contact-merges/preview",
            contacts_merge::merge_preview,
        )
        .mail(
            Method::POST,
            "/mail/contact-merges",
            contacts_merge::merge_contacts,
        )
        .mail(
            Method::POST,
            "/mail/contact-merges/{mergeId}/finish",
            contacts_merge::finish_merge,
        )
        .mail(
            Method::POST,
            "/mail/contact-merges/{mergeId}/undo",
            contacts_merge::undo_merge,
        )
        // Calendars, round one (see `calendar`): read-only calendars found
        // and synced through the DAV base, answered from the range index.
        .mail_read("/mail/calendars", calendar::calendars)
        .mail(
            Method::POST,
            "/mail/accounts/{accountId}/calendars/sync",
            calendar::start_sync,
        )
        .mail_read(
            "/mail/accounts/{accountId}/calendars/sync",
            calendar::sync_status,
        )
        .mail(
            Method::POST,
            "/mail/calendars/{calendarId}/shown",
            calendar::set_shown,
        )
        .mail_read("/mail/calendars/events", calendar::events)
        .mail_read("/mail/calendars/events/{eventId}", calendar::event)
        // Searching events: a POST only so its words travel in the body;
        // passive when the panel searches again by itself (after a sync).
        .mail_lookup("/mail/calendars/search", calendar::search)
        // The Scheduling Assistant's busy times (see `calendar_freebusy`):
        // asked of the person's own mail server, busy times only.
        .mail(
            Method::POST,
            "/mail/calendars/{calendarId}/free-busy",
            calendar_freebusy::free_busy,
        )
        // Calendars, round two (see `calendar_write`): events written to the
        // calendars on the mail server, only the writable ones.
        .mail_read(
            "/mail/calendars/events/{eventId}/editor",
            calendar_write::event_editor,
        )
        .mail(
            Method::POST,
            "/mail/calendars/{calendarId}/events",
            calendar_write::create_event,
        )
        .mail(
            Method::PUT,
            "/mail/calendars/events/{eventId}",
            calendar_write::update_event,
        )
        .mail(
            Method::POST,
            "/mail/calendars/events/{eventId}/delete",
            calendar_write::delete_event,
        )
        .mail(
            Method::POST,
            "/mail/calendars/events/{eventId}/transfer",
            calendar_write::transfer_event,
        )
        .mail(
            Method::POST,
            "/mail/calendars/events/{eventId}/split",
            calendar_write::split_series,
        )
        .mail_read("/mail/calendars/transfers", calendar_write::open_transfers)
        .mail(
            Method::POST,
            "/mail/calendars/transfers/{transferId}",
            calendar_write::resolve_transfer,
        )
        .mail_read("/mail/calendars/deleted", calendar_write::deleted_events)
        .mail(
            Method::POST,
            "/mail/calendars/deleted/restore",
            calendar_write::restore_events,
        )
        .mail_read("/mail/calendar-settings", calendar_write::calendar_settings)
        .mail(
            Method::PUT,
            "/mail/calendar-settings",
            calendar_write::set_calendar_settings,
        )
        .mail_passive("/mail/calendars/reminders", calendar_write::reminders)
        .mail(
            Method::POST,
            "/mail/calendars/reminders/state",
            calendar_write::set_reminder_state,
        )
        // Calendars subscribed by address and calendar files imported (see
        // `calendar_subscribe`): read by this server, never the mail server.
        .mail(
            Method::POST,
            "/mail/accounts/{accountId}/calendars/subscriptions",
            calendar_subscribe::subscribe,
        )
        .mail(
            Method::POST,
            "/mail/calendars/{calendarId}/subscription/refresh",
            calendar_subscribe::refresh,
        )
        .mail(
            Method::PUT,
            "/mail/calendars/{calendarId}/subscription",
            calendar_subscribe::update,
        )
        .mail(
            Method::DELETE,
            "/mail/calendars/{calendarId}/subscription",
            calendar_subscribe::remove,
        )
        .mail(
            Method::POST,
            "/mail/calendars/{calendarId}/subscription/restore",
            calendar_subscribe::restore,
        )
        .mail_read(
            "/mail/calendars/subscriptions/removed",
            calendar_subscribe::removed,
        )
        .mail(
            Method::POST,
            "/mail/calendars/{calendarId}/import",
            calendar_subscribe::read_file,
        )
        .mail(
            Method::POST,
            "/mail/calendars/imports/{token}/preview",
            calendar_subscribe::preview,
        )
        .mail(
            Method::POST,
            "/mail/calendars/imports/{token}/events",
            calendar_subscribe::import_events,
        )
        .mail(
            Method::DELETE,
            "/mail/calendars/imports/{token}",
            calendar_subscribe::forget_import,
        )
        // Export As Calendar File (see `calendar_export`): a download made
        // from the stored copy.
        .mail(
            Method::POST,
            "/mail/calendars/{calendarId}/export",
            calendar_export::export_calendar,
        )
        // Calendars, round three (see `calendar_meeting`): answers to
        // meetings, invitations in mail.
        .mail(
            Method::POST,
            "/mail/calendars/events/{eventId}/answer",
            calendar_meeting::event_answer,
        )
        // Opened with its message (like its body): never passive.
        .mail(
            Method::GET,
            "/mail/messages/{messageId}/invitation",
            calendar_meeting::message_invitation,
        )
        .mail(
            Method::POST,
            "/mail/messages/{messageId}/invitation/answer",
            calendar_meeting::invitation_answer,
        )
        .mail(
            Method::POST,
            "/mail/messages/{messageId}/invitation/update",
            calendar_meeting::invitation_update,
        )
        .mail(
            Method::POST,
            "/mail/messages/{messageId}/invitation/remove",
            calendar_meeting::invitation_remove,
        )
        .mail(
            Method::POST,
            "/mail/messages/{messageId}/invitation/add",
            calendar_meeting::invitation_add,
        )
        .mail(Method::POST, "/mail/accounts/{accountId}/send", send::send)
        // Drafts saved on the server (see `drafts`).
        .mail(
            Method::GET,
            "/mail/accounts/{accountId}/drafts-folder",
            drafts::drafts_folder,
        )
        .mail(
            Method::POST,
            "/mail/accounts/{accountId}/drafts-folder",
            drafts::set_drafts_folder,
        )
        .mail(
            Method::POST,
            "/mail/accounts/{accountId}/drafts",
            drafts::save_draft,
        )
        .mail(
            Method::GET,
            "/mail/messages/{messageId}/draft",
            drafts::open_draft,
        )
        .mail(
            Method::POST,
            "/mail/messages/{messageId}/draft/choose",
            drafts::choose_draft_copy,
        )
        .mail(
            Method::POST,
            "/mail/messages/{messageId}/draft/save-to-sent",
            drafts::save_draft_to_sent,
        )
        .mail(
            Method::GET,
            "/mail/accounts/{accountId}/sent-copies/{idempotencyKey}",
            send::sent_copy,
        )
        // Signatures and templates (see `signatures`).
        .mail(Method::GET, "/mail/signatures", signatures::list_signatures)
        .mail(
            Method::POST,
            "/mail/signatures",
            signatures::create_signature,
        )
        .mail(
            Method::GET,
            "/mail/signatures/{signatureId}",
            signatures::get_signature,
        )
        .mail(
            Method::PUT,
            "/mail/signatures/{signatureId}",
            signatures::save_signature,
        )
        .mail(
            Method::POST,
            "/mail/signatures/{signatureId}/remove",
            signatures::remove_signature,
        )
        .mail(
            Method::POST,
            "/mail/signatures/{signatureId}/restore",
            signatures::restore_signature,
        )
        .mail(
            Method::PUT,
            "/mail/signature-defaults",
            signatures::set_signature_defaults,
        )
        .mail(
            Method::PUT,
            "/mail/signature-settings",
            signatures::set_signature_settings,
        )
        .mail(Method::GET, "/mail/templates", signatures::list_templates)
        .mail(Method::POST, "/mail/templates", signatures::create_template)
        .mail(
            Method::GET,
            "/mail/templates/{templateId}",
            signatures::get_template,
        )
        .mail(
            Method::PUT,
            "/mail/templates/{templateId}",
            signatures::save_template,
        )
        .mail(
            Method::GET,
            "/mail/templates/{templateId}/files/{fileId}",
            signatures::template_file,
        )
        .mail(
            Method::POST,
            "/mail/templates/{templateId}/remove",
            signatures::remove_template,
        )
        .mail(
            Method::POST,
            "/mail/templates/{templateId}/restore",
            signatures::restore_template,
        )
        // Send Later and Snooze (see `later`). Before the flag and move
        // routes: the route sweep in `tests/mail.rs` snoozes a message of
        // its own before the folder's messages are moved.
        .mail(Method::GET, "/mail/scheduled", later::list_scheduled)
        .mail(
            Method::POST,
            "/mail/accounts/{accountId}/scheduled",
            later::schedule_send,
        )
        .mail(
            Method::POST,
            "/mail/scheduled/{scheduledId}/pause",
            later::pause_scheduled,
        )
        .mail(
            Method::PUT,
            "/mail/scheduled/{scheduledId}/time",
            later::reschedule_send,
        )
        .mail(
            Method::POST,
            "/mail/scheduled/{scheduledId}/send-now",
            later::send_now,
        )
        .mail(
            Method::POST,
            "/mail/scheduled/{scheduledId}/keep-as-draft",
            later::keep_as_draft,
        )
        .mail(
            Method::POST,
            "/mail/scheduled/resume-held",
            later::resume_held,
        )
        .mail(Method::GET, "/mail/snoozed", later::list_snoozed)
        .mail(
            Method::POST,
            "/mail/folders/{folderId}/snooze",
            later::snooze,
        )
        .mail(
            Method::PUT,
            "/mail/snoozed/{snoozeId}/time",
            later::snooze_time,
        )
        .mail(Method::POST, "/mail/snoozed/{snoozeId}/wake", later::wake)
        .mail(
            Method::GET,
            "/mail/accounts/{accountId}/snoozed-folder",
            later::get_snoozed_folder,
        )
        .mail(
            Method::PUT,
            "/mail/accounts/{accountId}/snoozed-folder",
            later::set_snoozed_folder,
        )
        // Tags on mail (see `mail_tags`). Before the flag and move routes: the
        // route sweep in `tests/mail.rs` tags a message before it is moved, and
        // removes a tag from the list before restoring it.
        .mail(Method::GET, "/mail/tags", mail_tags::list_tags)
        .mail(Method::POST, "/mail/tags", mail_tags::create_tag)
        .mail(Method::POST, "/mail/tags/adopt", mail_tags::adopt_tag)
        .mail(
            Method::POST,
            "/mail/tags/common",
            mail_tags::add_common_tags,
        )
        .mail(Method::PUT, "/mail/tags/{tagId}", mail_tags::change_tag)
        .mail(
            Method::GET,
            "/mail/tags/{tagId}/conversations",
            mail_tags::tag_conversations,
        )
        .mail(
            Method::GET,
            "/mail/tags/{tagId}/places",
            mail_tags::tag_places,
        )
        .mail(
            Method::POST,
            "/mail/tags/{tagId}/remove",
            mail_tags::remove_tag,
        )
        .mail(
            Method::POST,
            "/mail/tags/{tagId}/restore",
            mail_tags::restore_tag,
        )
        .mail(
            Method::GET,
            "/mail/folders/{folderId}/tag-rules",
            mail_tags::folder_tag_rules,
        )
        .mail(
            Method::POST,
            "/mail/folders/{folderId}/tags",
            mail_tags::tag_mail,
        )
        // Changing mail (see `mail_actions`). Last in the table: the route sweep in
        // `tests/mail.rs` moves a message with the move route.
        .mail(
            Method::POST,
            "/mail/folders/{folderId}/flags",
            mail_actions::set_flags,
        )
        .mail(
            Method::POST,
            "/mail/folders/{folderId}/move",
            mail_actions::move_messages,
        )
        .finish()
}

/// Routes mounted under `/api/v1`.
pub fn router(state: &AppState) -> Router {
    routes(state).0
}

/// Where the single sign-on routes are mounted: outside `/api/v1`, because the
/// callback is the redirect URL registered at identity providers
/// (`/auth/oidc/<slug>/callback`, as the setup page shows it).
pub const SSO_PREFIX: &str = "/auth/oidc";

/// The single sign-on route table, mounted at [`SSO_PREFIX`] (paths are below
/// it). Built with [`Routes::add`] like the API, so every response is classified
/// and [`require_classified`] covers [`SSO_PREFIX`] too. Both routes are public
/// browser navigations with their own per-address throttle (see [`oidc`]).
pub fn sso_routes(state: &AppState) -> (Router, Vec<RouteInfo>) {
    use Access::Public;
    Routes::new(state.clone())
        .add(Method::GET, "/{slug}/start", Public, oidc::start)
        .add(Method::GET, "/{slug}/callback", Public, oidc::callback)
        .finish()
}

fn is_unsafe(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// Marks a response as produced by the classified route table (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Classified;

fn marked(mut res: Response) -> Response {
    res.extensions_mut().insert(Classified);
    res
}

async fn mark_classified(req: Request, next: Next) -> Response {
    marked(next.run(req).await)
}

/// Refuses (with `500 internal`) any response under `/api/v1` that did not come from
/// the classified route table. Applied by [`crate::app`] to the whole application.
pub async fn require_classified(req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let api = path == "/api/v1"
        || path.starts_with("/api/v1/")
        || path.starts_with(&format!("{SSO_PREFIX}/"));
    let method = req.method().clone();
    let shown_path = path.chars().take(200).collect::<String>();
    let res = next.run(req).await;
    if !api || res.extensions().get::<Classified>().is_some() {
        return res;
    }
    tracing::error!(
        %method,
        path = %shown_path,
        "refused a response from an API route that is not in the classified route table"
    );
    AppError::Internal(anyhow::anyhow!("unclassified API route")).into_response()
}

/// Enforces a route's [`Access`] class, including the CSRF token for unsafe methods.
async fn guard(
    access: Access,
    idle: Idle,
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let result = match access {
        Access::Public => Ok(()),
        Access::SetupSession => setup::authorize(&state, &mut req).await,
        Access::PendingSignIn => two_step::authorize(&state, &mut req).await,
        Access::SignedIn => auth::authorize(&state, &mut req, false).await,
        Access::Administrator => auth::authorize(&state, &mut req, true).await,
        Access::Device => devices::authorize(&state, &mut req).await,
        Access::Mail => {
            let passive = idle.passive_for(&req);
            mail::authorize(&state, &mut req, passive).await
        }
    };
    match result {
        Ok(()) => next.run(req).await,
        Err(res) => *res,
    }
}

/// Refuses cross-site unsafe requests (see the module docs).
async fn same_origin(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if is_unsafe(req.method()) && !is_same_origin(&state, &req) {
        return marked(AppError::csrf().into_response());
    }
    next.run(req).await
}

/// Whether `host` is `localhost` (or below it) or a loopback address: origins that
/// browsers treat as secure even over `http://`.
fn is_loopback_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(d) => {
            let d = d.to_ascii_lowercase();
            d == "localhost" || d.ends_with(".localhost")
        }
        url::Host::Ipv4(a) => a.is_loopback(),
        url::Host::Ipv6(a) => a.is_loopback(),
    }
}

fn is_same_origin(state: &AppState, req: &Request) -> bool {
    let headers = req.headers();
    if let Some(site) = headers.get("sec-fetch-site") {
        if !matches!(site.to_str(), Ok("same-origin" | "none")) {
            return false;
        }
    }
    let Some(origin) = headers.get(header::ORIGIN) else {
        // Browsers send Origin on every cross-origin POST/PUT/DELETE; a request
        // without it is same-origin or not from a browser.
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    if let Some(public) = state.public_origin() {
        return origin.eq_ignore_ascii_case(public);
    }
    let Ok(url) = url::Url::parse(origin) else {
        return false; // includes the opaque origin "null"
    };
    let Some(host) = url.host() else {
        return false;
    };
    // Without a configured public URL the request's own scheme is unknown (TLS ends
    // at the proxy), so require the scheme the deployment must use.
    let scheme_ok = match url.scheme() {
        "https" => true,
        "http" => !state.secure_cookies() || is_loopback_host(&host),
        _ => false,
    };
    if !scheme_ok {
        return false;
    }
    let Some(origin_port) = url.port_or_known_default() else {
        return false;
    };
    let request_authority = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::to_owned)
        .or_else(|| req.uri().authority().map(ToString::to_string));
    let Some(request_authority) = request_authority else {
        return false;
    };
    // Parse the Host header the same way, with the origin's scheme for its default
    // port, and compare host and port.
    let Ok(request) = url::Url::parse(&format!("{}://{request_authority}", url.scheme())) else {
        return false;
    };
    let same_host = match (request.host_str(), url.host_str()) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    };
    same_host
        && request.port_or_known_default() == Some(origin_port)
        && request.path() == "/"
        && request.username().is_empty()
}

// ---------------------------------------------------------------------------
// System endpoints
// ---------------------------------------------------------------------------

/// Overall health of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    /// The server is up and able to answer requests.
    Ok,
}

/// Response body of `GET /health`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct HealthResponse {
    /// Overall status.
    pub status: HealthStatus,
    /// Product name.
    #[schema(example = "WeMailIt")]
    pub name: String,
    /// Engine (`wemailit-core`) version.
    #[schema(example = "0.1.0")]
    pub version: String,
}

/// Report server health and engine version.
#[utoipa::path(
    get,
    path = "/health",
    tag = "system",
    responses((status = 200, description = "Server is healthy", body = HealthResponse))
)]
async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    let info = state.engine().info();
    Json(HealthResponse {
        status: HealthStatus::Ok,
        name: info.name.to_owned(),
        version: info.version.to_owned(),
    })
}

async fn openapi_json() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

async fn not_found() -> Response {
    marked(
        AppError::new(
            axum::http::StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "No such API endpoint",
        )
        .into_response(),
    )
}

// ---------------------------------------------------------------------------
// OpenAPI
// ---------------------------------------------------------------------------

struct SecuritySchemes;

impl Modify for SecuritySchemes {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let c = openapi.components.get_or_insert_with(Default::default);
        c.add_security_scheme(
            "session",
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::with_description(
                "__Host-wemailit_session",
                "Session cookie (HttpOnly, SameSite=Lax). Named `wemailit_session` when \
                 WEMAILIT_INSECURE_DEV_COOKIES is on.",
            ))),
        );
        c.add_security_scheme(
            "setupSession",
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::with_description(
                "__Host-wemailit_setup",
                "Setup session cookie (HttpOnly, SameSite=Strict). Named `wemailit_setup` \
                 when WEMAILIT_INSECURE_DEV_COOKIES is on.",
            ))),
        );
        c.add_security_scheme(
            "pendingSignIn",
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::with_description(
                "__Host-wemailit_pending",
                "Pending sign-in cookie (HttpOnly, SameSite=Strict), set by a sign-in that \
                 needs a second step; lasts 5 minutes (15 while setting up two-step \
                 verification). Not a session: only the `/auth/two-step` routes accept it. \
                 Named `wemailit_pending` when WEMAILIT_INSECURE_DEV_COOKIES is on.",
            ))),
        );
        c.add_security_scheme(
            "device",
            SecurityScheme::ApiKey(ApiKey::Header(ApiKeyValue::with_description(
                "Authorization",
                "`Bearer <deviceToken>`: the device token a linked desktop app got once from `POST /device-links/{requestId}/poll`. Only the `/device/` routes accept it.",
            ))),
        );
        c.add_security_scheme(
            "csrf",
            SecurityScheme::ApiKey(ApiKey::Header(ApiKeyValue::with_description(
                "X-CSRF-Token",
                "Required on POST/PUT/DELETE with a session, setup session or pending sign-in. The \
                 value comes from `csrfToken` in their responses.",
            ))),
        );
    }
}

// `#[derive(OpenApi)]` copies the licence from Cargo.toml into the document, but reads
// it where cargo cannot see. Naming it here makes cargo rebuild this crate when only
// the licence changes; otherwise a kept target/ still has the old one.
const _: &str = env!("CARGO_PKG_LICENSE");

/// The `OpenAPI` description of the WeMailIt HTTP API.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "WeMailIt API",
        description = "HTTP API of the WeMailIt engine, used by the web client.\n\n\
Every error response has the `ApiError` body. Unsafe requests (POST, PUT, DELETE) are \
refused with `csrf_rejected` when they come from another site; with a session they also \
need the `X-CSRF-Token` header. The mail window sends `X-Passive-Request: 1` on the \
reads it makes by itself after a sync by itself (`GET /mail/accounts`, \
`/mail/accounts/{accountId}/folders`, `/mail/folders/{folderId}/conversations` and \
`/mail/conversations/{conversationId}`): the session is checked as usual but its idle \
time is not refreshed, as for `GET /mail/sync-status`; every other route ignores it. \
Request bodies must be `application/json`, at most 64 KiB \
(sending mail: `maxRequestBytes` from `GET /mail/limits`), \
and unknown fields are rejected. Secrets (passwords, client secrets, API keys) are \
write-only: responses only say whether one is set. Times are Unix seconds."
    ),
    servers((url = "/api/v1")),
    paths(
        health,
        setup::status,
        setup::create_session,
        setup::get_session,
        setup::detect_mail_server,
        setup::look_up_mail_settings,
        setup::test_sso,
        setup::complete,
        auth::methods,
        auth::login,
        auth::recovery,
        auth::session,
        auth::logout,
        auth::change_password,
        two_step::get_pending,
        two_step::submit_code,
        two_step::submit_recovery_code,
        two_step::start_setup,
        two_step::confirm_setup,
        two_step::new_recovery_codes,
        two_step::finish,
        two_step::cancel,
        passkeys::sign_in_begin,
        passkeys::sign_in_finish,
        passkeys::second_step_begin,
        passkeys::second_step_finish,
        passkeys::set_up_begin,
        passkeys::set_up_finish,
        passkeys::list,
        passkeys::register_begin,
        passkeys::register_finish,
        passkeys::rename,
        passkeys::remove,
        passkeys::password_change_review,
        passkeys::confirm_begin,
        passkeys::confirm_finish,
        passkeys::admin_get,
        passkeys::admin_put,
        passkeys::admin_person_keys,
        passkeys::admin_remove,
        account::security,
        account::confirm,
        account::confirm_with_provider,
        account::start_setup,
        account::confirm_setup,
        account::new_recovery_codes,
        account::disable,
        account::forget_trusted_browsers,
        account::forget_trusted_browser,
        account::sign_out_other_sessions,
        account::sign_out_session,
        admin::get_general,
        admin::put_general,
        admin::get_sign_in,
        admin::put_sign_in,
        admin::get_mail_server,
        admin::put_mail_server,
        admin::delete_mail_server,
        admin::get_two_step,
        admin::put_two_step,
        admin::reset_two_step,
        sso_admin::get_single_sign_on,
        sso_admin::allow_relink,
        sso_admin::cancel_relink,
        sso_admin::allow_relink_all,
        sso_admin::change_provider,
        sso_admin::check_provider,
        sso_admin::test_provider,
        sso_admin::remove_provider,
        sso_admin::remove_link,
        sso_mail::get_own,
        sso_mail::check_own,
        sso_mail::connect_own,
        sso_mail::disconnect_own,
        sso_mail::connect_person,
        sso_mail::disconnect_person,
        sso_admin::add_person,
        sso_admin::cancel_person,
        admin::audit_log,
        mailcow::get_status,
        mailcow::test_connection,
        mailcow::put_connection,
        mailcow::put_changes_allowed,
        mailcow::remove_connection,
        mailcow::get_overview,
        mailcow::get_mailboxes,
        mailcow::get_aliases,
        mailcow::get_domains,
        mailcow::get_app_passwords,
        mailcow::get_quarantine,
        mailcow::get_queue,
        mailcow::get_log,
        mailcow::get_changes,
        mailcow::add_mailbox,
        mailcow::set_mailbox_state,
        mailcow::edit_mailbox,
        mailcow::set_protocols,
        mailcow::password_link,
        mailcow::withdraw_password_link,
        mailcow::add_alias,
        mailcow::edit_alias,
        mailcow::set_alias_state,
        mailcow::create_app_password,
        mailcow::set_app_password_state,
        link_to_me::link_to_me,
        link_to_me::unlink_from_me,
        shared_mailboxes::get_shared_mailboxes,
        shared_mailboxes::share_mailbox,
        shared_mailboxes::change_people,
        shared_mailboxes::stop_sharing,
        shared_mailboxes::own_shared_mailboxes,
        shared_mailboxes::add_shared_mailbox,
        shared_mailboxes::unlink_shared_mailbox,
        mailcow::release_quarantine,
        mailcow::retry_queue,
        mailcow::check_link,
        mailcow::set_password,
        password_links::status,
        password_links::make,
        password_links::withdraw,
        password_links::check,
        password_links::set,
        password_links::notice,
        password_links::dismiss_notice,
        people::people,
        people::add_person,
        people::person,
        people::block,
        people::unblock,
        people::mailcow_block,
        people::mailcow_allow,
        people::devices,
        people::lock_device,
        people::unlock_device,
        people::unlink_device,
        devices::own_devices,
        links::get_mailbox,
        links::link_mailbox,
        links::replace_password,
        links::unlink_mailbox,
        links::sign_in_methods,
        links::sso_link,
        links::sso_unlink,
        devices::create,
        devices::poll,
        devices::get_request,
        devices::approve,
        devices::deny,
        devices::check_in,
        devices::sign_in_request,
        mail::accounts,
        mail::folders,
        mail::sync_account,
        mail::conversations,
        mail::sync_folder,
        mail::conversation,
        mail::body,
        mail_html::message_document,
        mail_html::message_document_with_images,
        mail_images::load_images,
        mail_pictures::pictures,
        mail_pictures::picture,
        mail_pictures::picture_archive,
        mail_pictures::trust_sender,
        mail_pictures::trusted_senders,
        mail_pictures::remove_trusted_sender,
        mail::search,
        mail_search::search_server,
        mail_search::open_server_hit,
        mail_search::list_saved_searches,
        mail_search::create_saved_search,
        mail_search::change_saved_search,
        mail_search::remove_saved_search,
        mail_search::restore_saved_search,
        mail_actions::set_flags,
        mail_actions::move_messages,
        signatures::list_signatures,
        signatures::create_signature,
        signatures::get_signature,
        signatures::save_signature,
        signatures::remove_signature,
        signatures::restore_signature,
        signatures::set_signature_defaults,
        signatures::set_signature_settings,
        signatures::list_templates,
        signatures::create_template,
        signatures::get_template,
        signatures::save_template,
        signatures::template_file,
        signatures::remove_template,
        signatures::restore_template,
        later::list_scheduled,
        later::schedule_send,
        later::pause_scheduled,
        later::reschedule_send,
        later::send_now,
        later::keep_as_draft,
        later::resume_held,
        later::list_snoozed,
        later::snooze,
        later::wake,
        later::snooze_time,
        later::get_snoozed_folder,
        later::set_snoozed_folder,
        mail_tags::list_tags,
        mail_tags::create_tag,
        mail_tags::adopt_tag,
        mail_tags::add_common_tags,
        mail_tags::change_tag,
        mail_tags::tag_conversations,
        mail_tags::tag_places,
        mail_tags::remove_tag,
        mail_tags::restore_tag,
        mail_tags::folder_tag_rules,
        mail_tags::tag_mail,
        download::attachment,
        download::attachment_archive,
        send::limits,
        send::send,
        send::sent_copy,
        drafts::drafts_folder,
        drafts::set_drafts_folder,
        drafts::save_draft,
        drafts::open_draft,
        drafts::choose_draft_copy,
        drafts::save_draft_to_sent,
        sync_settings::get_sync_settings,
        sync_settings::put_sync_settings,
        sync_settings::sync_status,
        filters::get_filters,
        filters::put_filters,
        filters::apply_filter,
        vacation::get_vacation,
        vacation::put_vacation,
        contacts::address_books,
        contacts::start_sync,
        contacts::sync_status,
        contacts::query,
        contacts::contact,
        contacts::complete,
        contacts::recipients,
        contacts::senders,
        contacts::forget_recent,
        contacts_write::create_contact,
        contacts_write::update_contact,
        contacts_write::copy_contact,
        contacts_write::delete_contacts,
        contacts_write::deleted_contacts,
        contacts_write::restore_contacts,
        contacts_write::export_contacts,
        contacts_lists::create_list,
        contacts_lists::update_list,
        contacts_lists::copy_list,
        contacts_lists::undo_list_change,
        contacts_lists::contact_lists,
        contacts_merge::contact_duplicates,
        contacts_merge::hide_duplicates,
        contacts_merge::merge_preview,
        contacts_merge::merge_contacts,
        contacts_merge::finish_merge,
        contacts_merge::undo_merge,
        calendar::calendars,
        calendar::start_sync,
        calendar::sync_status,
        calendar::set_shown,
        calendar::events,
        calendar::event,
        calendar::search,
        calendar_freebusy::free_busy,
        calendar_write::event_editor,
        calendar_write::create_event,
        calendar_write::update_event,
        calendar_write::delete_event,
        calendar_write::transfer_event,
        calendar_write::split_series,
        calendar_write::open_transfers,
        calendar_write::resolve_transfer,
        calendar_write::deleted_events,
        calendar_write::restore_events,
        calendar_write::calendar_settings,
        calendar_write::set_calendar_settings,
        calendar_write::reminders,
        calendar_write::set_reminder_state,
        calendar_subscribe::subscribe,
        calendar_subscribe::refresh,
        calendar_subscribe::update,
        calendar_subscribe::remove,
        calendar_subscribe::restore,
        calendar_subscribe::removed,
        calendar_subscribe::read_file,
        calendar_subscribe::preview,
        calendar_subscribe::import_events,
        calendar_subscribe::forget_import,
        calendar_export::export_calendar,
        calendar_meeting::event_answer,
        calendar_meeting::message_invitation,
        calendar_meeting::invitation_answer,
        calendar_meeting::invitation_update,
        calendar_meeting::invitation_remove,
        calendar_meeting::invitation_add,
    ),
    components(schemas(HealthResponse, HealthStatus, ApiError, ErrorCode)),
    modifiers(&SecuritySchemes),
    tags(
        (name = "system", description = "Server status"),
        (name = "setup", description = "First-time setup. Only usable until an administrator exists."),
        (name = "auth", description = "Signing in and out, including the second step of two-step verification"),
        (name = "account", description = "The signed-in person's own security: two-step verification, trusted browsers, sessions"),
        (name = "admin", description = "Administration (administrators only)"),
        (name = "devices", description = "Linking a desktop app to this server (decision 18 of People And Devices) and what a linked app asks: its check-in and signing in again. See docs/desktop-link.md."),
        (name = "mail", description = "The signed-in person's own mail (reading, searching, sync, changing flags, moving, sending and drafts; no message is deleted permanently, except WeMailIt's own replaced copy of a draft and a draft once its message was sent and saved in Sent), contacts and calendars (a deleted contact or event is kept 30 days under Recently Deleted). Not available to recovery sessions; administrators see only their own."),
    )
)]
pub struct ApiDoc;

/// The `OpenAPI` document as pretty-printed JSON with a trailing newline,
/// exactly as committed to `api/openapi.json`.
///
/// # Errors
///
/// Fails if the document cannot be serialized, which would be a bug in the schema
/// definitions.
pub fn openapi_pretty_json() -> Result<String, serde_json::Error> {
    let mut json = ApiDoc::openapi().to_pretty_json()?;
    json.push('\n');
    Ok(json)
}
