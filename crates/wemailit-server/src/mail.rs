//! The mail engine inside the server.
//!
//! - **Store**: the engine keeps its store in a PostgreSQL schema of its own
//!   (`mail` by default, `WEMAILIT_DATABASE_MAIL_SCHEMA`), in the same database,
//!   as the same role and with the same TLS and password settings as the server's
//!   own schema, over connections of its own. The two schemas are never the same
//!   ([`check_mail_schema`]). It holds accounts, folders, message metadata and
//!   cached bodies, never passwords. The old SQLite file `<data dir>/mail.db`
//!   ([`MAIL_DB_FILE_NAME`]) is imported into an empty mail schema at start
//!   ([`crate::import::mail`], from a copy: the file itself is only read, then
//!   renamed); beside a mail schema in use it is only noted.
//! - **Passwords**: [`MailSecrets`], the engine's [`SecretStore`], keeps them in the
//!   `mail_secrets` table of the server's schema, sealed with the master key
//!   (AES-256-GCM).
//!   The associated data is [`secret_name`], which names the owner, account and
//!   kind, so a ciphertext moved to another row does not open. Rows carry the key
//!   id and are re-encrypted at start like every other stored secret.
//! - **Owners**: every server user is the engine owner `user:<public id>`
//!   ([`owner_of`]). The engine trusts the owner id, so it is only ever built from
//!   the authenticated session (see `api::mail`).
//! - **Connect policy**: [`ConnectPolicy::server`] plus an allow-list derived from
//!   the administrator's settings ([`connect_policy`]): the Mail Server's IMAP and
//!   SMTP hosts and ports and Mailbox Login's custom IMAP server, and nothing else.
//!   It is rebuilt at start and whenever those settings change.
//! - **Limits**: [`EngineLimits`] defaults, with the `WEMAILIT_MAIL_*` variables
//!   (see [`crate::config`]) for the ones an operator may need.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use wemailit_core::{
    AccountConfig, AccountId, ConnectPolicy, EngineLimits, FilterServer, HtmlWorker, OwnerId,
    Secret, SecretKey, SecretStore, ServerEndpoint, TestHooks, TransportSecurity as CoreSecurity,
};

use crate::clock::Clock;
use crate::crypto::Keyring;
use crate::settings::{
    Endpoint, MailServer, MailboxLoginSettings, MailboxServerChoice, TransportSecurity,
};
use crate::store::{self, Db, MailSecretRow};

/// File name of the engine's old SQLite mail store inside the data directory
/// (before the mail store moved to PostgreSQL). Never opened by SQLite here:
/// the import ([`crate::import::mail`]) reads a byte-for-byte copy.
pub const MAIL_DB_FILE_NAME: &str = "mail.db";

/// Checks the mail store's schema name (`WEMAILIT_DATABASE_MAIL_SCHEMA`): the
/// rules of the server's schema ([`store::check_schema_name`]), and never the
/// server's own schema `server_schema`. Each store keeps a `schema_version`
/// table, so one schema for both would make each read the other's version (the
/// stores also refuse each other's tables when they open).
///
/// # Errors
///
/// When the name cannot be the mail store's schema.
pub fn check_mail_schema(mail_schema: &str, server_schema: &str) -> Result<()> {
    wemailit_sql::validate_schema_name(mail_schema)
        .map_err(anyhow::Error::from)
        .and_then(|()| {
            anyhow::ensure!(
                !matches!(mail_schema, "public" | "information_schema"),
                "the mail store cannot go into the shared schema \"{mail_schema}\""
            );
            Ok(())
        })
        .with_context(|| {
            format!(
                "{} must be a plain lower-case name such as {}, not public, \
                 information_schema or pg_...",
                crate::config::MAIL_SCHEMA_VAR,
                wemailit_core::DEFAULT_MAIL_SCHEMA
            )
        })?;
    anyhow::ensure!(
        mail_schema != server_schema,
        "the mail store and the server's own data are both set to the database schema \
         \"{mail_schema}\"; they must be different schemas (WEMAILIT_DATABASE_SCHEMA, default \
         {}, and {}, default {})",
        store::DEFAULT_SCHEMA,
        crate::config::MAIL_SCHEMA_VAR,
        wemailit_core::DEFAULT_MAIL_SCHEMA
    );
    Ok(())
}

/// Attachment downloads one person may have running at once.
pub const DOWNLOADS_PER_PERSON: usize = 2;

/// The slowest rate an attachment download's body is sent at before its deadline
/// ends it (see [`MailOptions::download_send_time`]): 64 KiB per second.
pub const DOWNLOAD_MIN_BYTES_PER_SECOND: u64 = 64 * 1024;

/// Picture lists (`GET /mail/messages/{id}/pictures`) one person may have
/// being worked out at once: each holds the whole message and decodes its
/// pictures.
pub const PICTURE_LISTS_PER_PERSON: usize = 2;

/// Picture lists that may be worked out at once on the whole server.
pub const PICTURE_LISTS_SERVER_WIDE: usize = 4;

/// Mail searches one person may have running at once.
pub const SEARCHES_PER_PERSON: usize = 2;

/// Mail searches that may run at once on the whole server. Below the engine's
/// four read-only store connections, so searches never take all of them and
/// everyone's mail reads keep a connection.
pub const SEARCHES_SERVER_WIDE: usize = 2;

/// Mail actions (flags, moves) one person may have running at once. Each holds
/// one IMAP connection while it runs; the engine's per-owner connection limit
/// leaves room for a sync and a download beside them.
pub const ACTIONS_PER_PERSON: usize = 2;

/// Mail actions that may run at once on the whole server: 24, so it takes
/// twelve people (each at [`ACTIONS_PER_PERSON`]) on a slow mail server to fill
/// it, and they hold a slot at most 20 s per flag change and 2 min per move
/// (the engine's `flag_action_timeout` and `action_timeout`). Well below the
/// engine's 64 connections, so syncs, downloads and sends keep theirs.
pub const ACTIONS_SERVER_WIDE: usize = 24;

/// Prefix of a mail secret's associated data.
const SECRET_NAME_PREFIX: &str = "mail_account_secret/";

/// Mail engine and Mailbox Login settings of the server.
#[derive(Debug, Clone)]
pub struct MailOptions {
    /// Engine limits (defaults, with the `WEMAILIT_MAIL_*` overrides).
    pub limits: EngineLimits,
    /// Mailbox Login password checks that may run at once (server-wide).
    pub verify_concurrency: usize,
    /// How long a Mailbox Login waits for a free check slot before `429`.
    pub verify_wait: Duration,
    /// Time limit of one Mailbox Login password check (connect, TLS, login).
    pub verify_timeout: Duration,
    /// How long a Mailbox Login waits for "add the mailbox automatically" before
    /// answering (the addition then continues in the background).
    pub auto_add_wait: Duration,
    /// Send requests whose bodies may be read and sent at once (server-wide); one
    /// per person on top of that. Each holds up to `maxRequestBytes` in memory.
    pub send_concurrency: usize,
    /// Attachment downloads that may run at once (server-wide); at most
    /// [`DOWNLOADS_PER_PERSON`] per person on top of that. Each holds the message
    /// (at most the engine's `max_body_size`) and the attachment (at most
    /// `max_attachment_download_size`) in memory until it is sent.
    pub download_concurrency: usize,
    /// The fixed part of the time a client gets to take an attachment download's
    /// body: this plus one second per [`download_min_rate`](Self::download_min_rate)
    /// bytes. Past it,
    /// the body, its download slot and the connection are dropped.
    pub download_send_time: Duration,
    /// The slowest rate (bytes per second) a download body is given time for:
    /// [`DOWNLOAD_MIN_BYTES_PER_SECOND`] (64 KiB). Not configurable by the
    /// operator; tests raise it to keep large downloads short.
    pub download_min_rate: u64,
    /// How long a send request waits for the Sent copy before answering
    /// `pending` (the save continues; ask again with `GET
    /// /mail/accounts/{accountId}/sent-copies/{idempotencyKey}`).
    pub sent_copy_wait: Duration,
    /// Mailbox Login checks one client address (its throttle key) may have running
    /// or waiting at once; more are refused with `429` at once, so one client
    /// cannot fill the server-wide pool.
    pub verify_per_client: usize,
    /// Most people Mailbox Login creates. When reached, sign-ins of mailboxes
    /// without a WeMailIt person fail with the uniform `401` (recorded in the
    /// audit log); people who exist are unaffected.
    pub max_mailbox_people: u32,
    /// How HTML mail is sanitised. Default (tests and library use):
    /// [`HtmlWorker::InProcess`]; the `wemailit-server` binary sets
    /// [`HtmlWorker::Process`] with its own executable unless
    /// `WEMAILIT_HTML_WORKER` is `in-process` (see `wemailit_core::html_worker`).
    pub html_worker: HtmlWorker,
    /// Addresses Load Images never fetches pictures from, on top of the
    /// built-in refusals (`WEMAILIT_IMAGES_DENY`). Default: none.
    pub picture_deny: wemailit_core::PictureDenyList,
    /// Test hooks; empty (and inert) in every production build.
    pub test_hooks: TestHooks,
}

impl Default for MailOptions {
    fn default() -> Self {
        Self {
            limits: EngineLimits::default(),
            verify_concurrency: 4,
            verify_wait: Duration::from_secs(5),
            verify_timeout: Duration::from_secs(15),
            auto_add_wait: Duration::from_secs(8),
            send_concurrency: 4,
            download_concurrency: 4,
            download_send_time: Duration::from_secs(60),
            download_min_rate: DOWNLOAD_MIN_BYTES_PER_SECOND,
            sent_copy_wait: Duration::from_secs(5),
            verify_per_client: 2,
            max_mailbox_people: 1000,
            html_worker: HtmlWorker::InProcess,
            picture_deny: wemailit_core::PictureDenyList::default(),
            test_hooks: TestHooks::default(),
        }
    }
}

/// The engine owner of the server user with this public id: `user:<public id>`.
///
/// # Errors
///
/// If the public id contains characters an owner id cannot (never for ids this
/// server generates).
pub fn owner_of(public_id: &str) -> Result<OwnerId> {
    OwnerId::new(format!("user:{public_id}")).context("invalid user id for the mail engine")
}

/// The associated data a mail secret is sealed with. Names the owner, account and
/// kind, exactly as [`SecretKey::storage_name`] does, behind a fixed prefix that
/// keeps it apart from every other secret name.
pub fn secret_name(owner: &str, account: i64, kind: &str) -> String {
    format!("{SECRET_NAME_PREFIX}owner/{owner}/account/{account}/{kind}")
}

fn row_of(key: &SecretKey) -> MailSecretRow {
    MailSecretRow {
        owner: key.owner().as_str().to_owned(),
        account: key.account().0,
        kind: key.kind().as_str().to_owned(),
    }
}

/// Opaque error for the engine: never contains a value, only what failed.
fn store_error(what: &str) -> impl FnOnce(anyhow::Error) -> wemailit_core::Error + '_ {
    move |err| {
        tracing::error!(error = %err, "mail secret store: {what} failed");
        wemailit_core::Error::SecretStore(format!("{what} failed"))
    }
}

/// The engine's [`SecretStore`]: mail account passwords sealed with the master key
/// in the server's database schema (see the module docs).
///
/// A password can only be stored for an owner that is an enabled user of this
/// server; for anyone else `set` fails and nothing is written.
pub struct MailSecrets {
    db: Db,
    keys: Arc<Keyring>,
    clock: Clock,
}

impl std::fmt::Debug for MailSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MailSecrets")
    }
}

impl MailSecrets {
    /// A store on `db`, sealing with `keys`.
    pub fn new(db: Db, keys: Arc<Keyring>, clock: Clock) -> Self {
        Self { db, keys, clock }
    }
}

impl SecretStore for MailSecrets {
    fn get(&self, key: &SecretKey) -> wemailit_core::Result<Option<Secret>> {
        let row = row_of(key);
        let sealed = self
            .db
            .call_sync(|c| store::get_mail_secret(c, &row))
            .map_err(store_error("reading a mail password"))?;
        let Some(sealed) = sealed else {
            return Ok(None);
        };
        let plain = self
            .keys
            .open(&key_name(key), &sealed)
            .map_err(store_error("opening a mail password"))?;
        let text = String::from_utf8(plain.to_vec()).map_err(|_| {
            wemailit_core::Error::SecretStore("a stored mail password is not text".into())
        })?;
        Ok(Some(Secret::new(text)))
    }

    fn set(&self, key: &SecretKey, secret: Secret) -> wemailit_core::Result<()> {
        let row = row_of(key);
        let sealed = self
            .keys
            .seal(&key_name(key), secret.expose().as_bytes())
            .map_err(store_error("sealing a mail password"))?;
        let now = self.clock.now();
        // The same password saved again (every Mailbox Login sign-in does)
        // keeps its version: only a password that changed gets a new one,
        // which holds the person's scheduled messages for a check (Send
        // Later M5, `crate::later`).
        let unchanged = self
            .db
            .call_sync(|c| {
                let Some(sealed) = store::get_mail_secret(c, &row)? else {
                    return Ok(None);
                };
                let same = self
                    .keys
                    .open(&key_name(key), &sealed)
                    .is_ok_and(|old| crate::crypto::ct_eq(&old, secret.expose().as_bytes()));
                if same {
                    store::mail_secret_version(c, &row)
                } else {
                    Ok(None)
                }
            })
            .map_err(store_error("reading a mail password"))?;
        let version = match unchanged {
            Some(v) => v,
            None => crate::crypto::random_bytes::<8>()
                .map(i64::from_le_bytes)
                .map_err(store_error("making a mail password version"))?,
        };
        let stored = self
            .db
            .call_sync(|c| {
                // Tagged with the Mail Server it can only have been checked against:
                // passwords are stored only for accounts at the Mail Server.
                let stamp = store::MailSecretStamp {
                    verified_endpoint: store::mail_server(c)?
                        .map(|s| mail_server_endpoints(&s).0.fingerprint()),
                    version,
                };
                store::put_mail_secret(c, &row, &sealed, &stamp, now)
            })
            .map_err(store_error("storing a mail password"))?;
        if stored {
            Ok(())
        } else {
            Err(wemailit_core::Error::SecretStore(
                "the owner is not an enabled user of this server".into(),
            ))
        }
    }

    fn delete(&self, key: &SecretKey) -> wemailit_core::Result<()> {
        let row = row_of(key);
        self.db
            .call_sync(|c| store::delete_mail_secret(c, &row))
            .map_err(store_error("deleting a mail password"))
    }

    fn delete_account(&self, owner: &OwnerId, account: AccountId) -> wemailit_core::Result<()> {
        let owner = owner.as_str().to_owned();
        self.db
            .call_sync(|c| store::delete_mail_account_secrets(c, &owner, account.0).map(drop))
            .map_err(store_error("deleting an account's mail passwords"))
    }
}

fn key_name(key: &SecretKey) -> String {
    secret_name(key.owner().as_str(), key.account().0, key.kind().as_str())
}

/// Refuses to start if a mail secret was sealed with an unknown key; re-seals
/// those sealed with a previous key under the current one. Runs inside the
/// caller's transaction. Returns how many were re-sealed.
///
/// # Errors
///
/// An unknown key id, or database and crypto failures.
pub fn rotate_mail_secrets(conn: &wemailit_sql::Conn, keys: &Keyring, now: i64) -> Result<usize> {
    let all = store::mail_secret_key_ids(conn)?;
    let unknown: Vec<&str> = all
        .iter()
        .filter(|(_, id)| !keys.knows(id))
        .map(|(_, id)| id.as_str())
        .collect();
    anyhow::ensure!(
        unknown.is_empty(),
        "stored mail passwords were encrypted with key id(s) {unknown:?}, which are not \
         configured. Set WEMAILIT_SECRET_KEY to the key used before, or list it in \
         WEMAILIT_SECRET_KEY_PREVIOUS."
    );
    let mut count = 0;
    for (row, id) in all {
        if id == keys.current_id() {
            continue;
        }
        if let Some(sealed) = store::get_mail_secret(conn, &row)? {
            let name = secret_name(&row.owner, row.account, &row.kind);
            let plain = keys.open(&name, &sealed)?;
            store::reseal_mail_secret(conn, &row, &keys.seal(&name, &plain)?, now)?;
            count += 1;
        }
    }
    Ok(count)
}

fn core_security(s: TransportSecurity) -> CoreSecurity {
    match s {
        TransportSecurity::Tls => CoreSecurity::Tls,
        TransportSecurity::Starttls => CoreSecurity::StartTls,
    }
}

fn core_endpoint(e: &Endpoint) -> ServerEndpoint {
    ServerEndpoint::new(e.host.clone(), e.port, core_security(e.security))
}

/// The IMAP and SMTP servers of the configured Mail Server (Mailcow: the host on
/// 993 with TLS and 587 with STARTTLS).
pub fn mail_server_endpoints(server: &MailServer) -> (ServerEndpoint, ServerEndpoint) {
    match server {
        MailServer::Mailcow { host } => {
            let c = AccountConfig::mailcow("-", "-@-", host.clone());
            (c.imap, c.smtp)
        }
        MailServer::Other { imap, smtp, .. } => (core_endpoint(imap), core_endpoint(smtp)),
    }
}

/// The filter service of the configured Mail Server when the administrator
/// named a separate host for it (Mail Server → Sieve Host, port 4190): `None`
/// when there is none, or when it is the IMAP host (the default).
pub fn mail_filter_server(server: &MailServer) -> Option<FilterServer> {
    match server {
        MailServer::Other {
            imap,
            sieve_host: Some(host),
            ..
        } => {
            let filters = FilterServer::new(host.trim(), wemailit_core::managesieve::DEFAULT_PORT);
            (!filters.host.is_empty() && !filters.is_default_for(&imap.host)).then_some(filters)
        }
        _ => None,
    }
}

/// The account settings for `email` on the configured Mail Server.
pub fn account_config(server: &MailServer, email: &str, display_name: &str) -> AccountConfig {
    let (imap, smtp) = mail_server_endpoints(server);
    AccountConfig {
        display_name: display_name.to_owned(),
        email: email.to_owned(),
        username: None,
        imap,
        smtp,
        filters: mail_filter_server(server),
        // The administrator set the Mail Server up as Mailcow: its receiving
        // server adds its own verdict on top of every message (Always Load).
        made_for_mailcow: matches!(server, MailServer::Mailcow { .. }),
    }
}

/// The IMAP server that checks Mailbox Login passwords: the Mail Server's, or the
/// custom one. `None` when the choice points at a server that is not configured.
/// Never derived from the address being signed in.
pub fn mailbox_imap(
    server: Option<&MailServer>,
    settings: &MailboxLoginSettings,
) -> Option<ServerEndpoint> {
    match settings.server {
        MailboxServerChoice::MailServer => server.map(|s| mail_server_endpoints(s).0),
        MailboxServerChoice::Custom => settings.custom_imap.as_ref().map(core_endpoint),
    }
}

/// The fingerprint ([`ServerEndpoint::fingerprint`]) of the IMAP server that
/// checks Mailbox Login passwords under these settings, whether or not Mailbox
/// Login is on. A Mailbox Login session opens only accounts at this server.
pub fn verifier_fingerprint(
    server: Option<&MailServer>,
    settings: Option<&MailboxLoginSettings>,
) -> Option<String> {
    settings
        .and_then(|s| mailbox_imap(server, s))
        .map(|e| e.fingerprint())
}

/// The connect policy for the current settings: [`ConnectPolicy::server`], plus
/// exactly each configured (host, port) pair ([`ConnectPolicy::allow_endpoint`]).
/// An IP address allows that address. A host name must resolve to public
/// addresses, unless `private_network` is set (the administrator stated that the
/// mail servers are on a private network): then it may also resolve to private
/// ones (never to cloud metadata addresses). The Mail Server's separate filter
/// host ([`mail_filter_server`]) is one such pair, on port 4190. Nothing else
/// is added.
///
/// # Errors
///
/// A configured host the policy cannot take (never for validated settings).
pub fn connect_policy(
    server: Option<&MailServer>,
    mailbox: Option<&MailboxLoginSettings>,
    private_network: bool,
) -> Result<ConnectPolicy> {
    let mut endpoints = Vec::new();
    if let Some(s) = server {
        let (imap, smtp) = mail_server_endpoints(s);
        endpoints.push(imap);
        endpoints.push(smtp);
        if let Some(f) = mail_filter_server(s) {
            endpoints.push(ServerEndpoint::new(f.host, f.port, CoreSecurity::StartTls));
        }
    }
    if let Some(m) = mailbox.filter(|m| m.server == MailboxServerChoice::Custom) {
        if let Some(e) = &m.custom_imap {
            endpoints.push(core_endpoint(e));
        }
    }
    let mut policy = ConnectPolicy::server();
    for e in endpoints {
        policy = policy
            .allow_endpoint(&e.host, e.port, private_network)
            .with_context(|| format!("mail server {:?} port {}", e.host, e.port))?;
    }
    Ok(policy)
}

/// [`connect_policy`] for what is stored in the database.
///
/// # Errors
///
/// Database errors, or see [`connect_policy`].
pub fn stored_connect_policy(conn: &wemailit_sql::Conn) -> Result<ConnectPolicy> {
    let server = store::mail_server(conn)?;
    let sign_in = store::sign_in(conn)?;
    let private_network = store::mail_server_private_network(conn)?;
    connect_policy(
        server.as_ref(),
        sign_in.as_ref().map(|s| &s.mailbox),
        private_network,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wemailit_core::SecretKind;

    #[test]
    fn secret_name_matches_the_engine_key_and_names_all_three_parts() {
        let key = SecretKey::new(
            OwnerId::new("user:abc").unwrap(),
            AccountId(7),
            SecretKind::ImapPassword,
        );
        assert_eq!(
            key_name(&key),
            format!("mail_account_secret/{}", key.storage_name())
        );
        assert_eq!(
            key_name(&key),
            "mail_account_secret/owner/user:abc/account/7/imap-password"
        );
    }

    #[test]
    fn policy_allows_only_the_configured_servers() {
        let other = MailServer::Other {
            imap: Endpoint {
                host: "10.0.0.5".into(),
                port: 1993,
                security: TransportSecurity::Tls,
            },
            smtp: Endpoint {
                host: "smtp.internal.example".into(),
                port: 587,
                security: TransportSecurity::Starttls,
            },
            sieve_host: None,
            dav_url: None,
        };
        let policy = connect_policy(Some(&other), None, false).unwrap();
        let expected = ConnectPolicy::server()
            .allow_endpoint("10.0.0.5", 1993, false)
            .unwrap()
            .allow_endpoint("smtp.internal.example", 587, false)
            .unwrap();
        assert_eq!(policy, expected);
        // The private-network statement is passed on, and only for these pairs.
        let private = connect_policy(Some(&other), None, true).unwrap();
        let expected = ConnectPolicy::server()
            .allow_endpoint("10.0.0.5", 1993, true)
            .unwrap()
            .allow_endpoint("smtp.internal.example", 587, true)
            .unwrap();
        assert_eq!(private, expected);
        assert_eq!(
            connect_policy(None, None, false).unwrap(),
            ConnectPolicy::server()
        );
        assert!(connect_policy(None, None, true).unwrap().is_server());
    }
}
