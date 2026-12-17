//! People And Devices: the People page, Block Person, linked desktop apps and
//! their link requests (tables `person_states`, `devices`,
//! `device_link_requests`; see [`crate::store_pg_schema::PEOPLE_AND_DEVICES`]).
//!
//! Every function that reads, decides and writes is called inside the caller's
//! [`super::write_tx`]; the ones that only write one row are single statements.
//! Nothing here deletes a person or a device: Block sets `users.disabled` (the
//! existing trigger then removes the person's stored mail passwords, pending
//! sign-ins, trusted browsers and re-link permissions), Lock and Unlink are
//! states of the device row. Only expired link requests are deleted.

use anyhow::{anyhow, Result};
use wemailit_sql::{params, Conn, OptionalExt, Row, Value};

use super::{build_user, user_from_row, Role, User, USER_COLS, USER_COL_COUNT};

// ---------------------------------------------------------------------------
// People
// ---------------------------------------------------------------------------

/// What WeMailIt last did to a person's mailbox sign-in in Mailcow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailcowSignIn {
    /// Nothing (or allowed again).
    Unchanged,
    /// Sign-in to the mailbox is blocked in Mailcow (mail still arrives).
    Blocked,
    /// Blocking was asked and did not happen.
    BlockFailed,
    /// Allowing again was asked and did not happen: it may still be blocked.
    AllowFailed,
    /// Blocking was asked and whether Mailcow did it is not known: written
    /// before Mailcow is asked (so a request cut off half-way leaves this), and
    /// kept when Mailcow did not answer in time.
    BlockPending,
    /// Allowing again was asked and whether Mailcow did it is not known.
    AllowPending,
}

impl MailcowSignIn {
    /// Every state, in the order of the `CHECK` list of the migration.
    pub const ALL: [Self; 6] = [
        Self::Unchanged,
        Self::Blocked,
        Self::BlockFailed,
        Self::AllowFailed,
        Self::BlockPending,
        Self::AllowPending,
    ];

    /// The stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged",
            Self::Blocked => "blocked",
            Self::BlockFailed => "block_failed",
            Self::AllowFailed => "allow_failed",
            Self::BlockPending => "block_pending",
            Self::AllowPending => "allow_pending",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|v| v.as_str() == s)
            .ok_or_else(|| anyhow!("unknown Mailcow sign-in state {s:?} in database"))
    }

    /// Allow Sign-In In Mailcow Again makes sense: WeMailIt blocked (or tried
    /// to block, or to allow) the mailbox's sign-in. Not from `unchanged` or
    /// `block_failed`: then a block in force was made in Mailcow itself, and
    /// WeMailIt does not lift it.
    pub fn can_allow(self) -> bool {
        matches!(
            self,
            Self::Blocked | Self::BlockPending | Self::AllowFailed | Self::AllowPending
        )
    }
}

/// One person as the People page shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonRow {
    /// The person.
    pub user: User,
    /// They have a WeMailIt password.
    pub has_password: bool,
    /// How the account was created (`mailbox_login`, `single_sign_on`, none).
    pub origin: Option<String>,
    /// Names of the single sign-on providers they are linked to (public ids).
    pub sso_providers: Vec<String>,
    /// A mail password is stored for them (their mailbox is linked).
    pub mail_password_saved: bool,
    /// Linked desktop apps (not unlinked).
    pub devices: i64,
    /// Last sign-in or activity of a session (for someone with no record yet,
    /// as after the upgrade, the newest activity of a live session).
    pub last_active_at: Option<i64>,
    /// When WeMailIt sign-in was blocked, if it is (none for a person blocked
    /// before this record existed, such as one imported as disabled).
    pub blocked_at: Option<i64>,
    /// Who blocked it (their address).
    pub blocked_by: Option<String>,
    /// What WeMailIt last did in Mailcow.
    pub mailcow_sign_in: MailcowSignIn,
    /// Why the last Mailcow change failed (a class, never Mailcow's text).
    pub mailcow_failure: Option<String>,
    /// When it was last changed.
    pub mailcow_changed_at: Option<i64>,
    /// They have a passkey that signs in (not removed; design/mockups/passkeys.html
    /// view 6: the People table's "Passkey" tag). Second-step-only keys do not
    /// count (D27).
    pub passkey_sign_in: bool,
}

fn person_select(filter: &str) -> String {
    format!(
        "SELECT {USER_COLS},
                EXISTS (SELECT 1 FROM password_credentials p WHERE p.user_id = u.id),
                u.origin,
                COALESCE((SELECT string_agg(i.provider_id, ' ' ORDER BY i.provider_id)
                            FROM sso_identities i WHERE i.user_id = u.id), ''),
                EXISTS (SELECT 1 FROM mail_secrets m WHERE m.user_id = u.id
                          AND m.kind IN ('imap-password', 'smtp-password')),
                (SELECT COUNT(*) FROM devices d WHERE d.user_id = u.id AND d.unlinked_at IS NULL),
                COALESCE(s.last_active_at,
                         (SELECT MAX(x.last_seen_at) FROM sessions x WHERE x.user_id = u.id)),
                s.blocked_at, s.blocked_by,
                COALESCE(s.mailcow_sign_in, 'unchanged'), s.mailcow_failure, s.mailcow_changed_at,
                EXISTS (SELECT 1 FROM passkeys k WHERE k.user_id = u.id
                          AND k.key_use = 'sign_in' AND k.removed_at IS NULL)
           FROM users u LEFT JOIN person_states s ON s.user_id = u.id
          WHERE NOT u.provisional {filter}
          ORDER BY u.role = 'administrator' DESC, {NAME_ORDER}, u.email COLLATE \"C\", u.id"
    )
}

/// Names sorted without regard to case, as everywhere else in the store (the
/// Single Sign-On page): ASCII letters folded, then byte order.
const NAME_ORDER: &str =
    "translate(u.name, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz') COLLATE \"C\"";

fn person_from_row(r: &Row<'_>) -> wemailit_sql::Result<(super::UserRow, PersonTail)> {
    let n = USER_COL_COUNT;
    Ok((
        user_from_row(r)?,
        PersonTail {
            has_password: r.get(n)?,
            origin: r.get(n + 1)?,
            sso: r.get(n + 2)?,
            mail: r.get(n + 3)?,
            devices: r.get(n + 4)?,
            last_active_at: r.get(n + 5)?,
            blocked_at: r.get(n + 6)?,
            blocked_by: r.get(n + 7)?,
            mailcow: r.get(n + 8)?,
            mailcow_failure: r.get(n + 9)?,
            mailcow_changed_at: r.get(n + 10)?,
            passkey: r.get(n + 11)?,
        },
    ))
}

struct PersonTail {
    has_password: bool,
    origin: Option<String>,
    sso: String,
    mail: bool,
    devices: i64,
    last_active_at: Option<i64>,
    blocked_at: Option<i64>,
    blocked_by: Option<String>,
    mailcow: String,
    mailcow_failure: Option<String>,
    mailcow_changed_at: Option<i64>,
    passkey: bool,
}

fn build_person((u, t): (super::UserRow, PersonTail)) -> Result<PersonRow> {
    Ok(PersonRow {
        user: build_user(u)?,
        has_password: t.has_password,
        origin: t.origin,
        sso_providers: t.sso.split_whitespace().map(str::to_owned).collect(),
        mail_password_saved: t.mail,
        devices: t.devices,
        last_active_at: t.last_active_at,
        blocked_at: t.blocked_at,
        blocked_by: t.blocked_by,
        mailcow_sign_in: MailcowSignIn::parse(&t.mailcow)?,
        mailcow_failure: t.mailcow_failure,
        mailcow_changed_at: t.mailcow_changed_at,
        passkey_sign_in: t.passkey,
    })
}

/// Everyone (not provisional), administrators first, then by name.
///
/// # Errors
///
/// Database errors.
pub fn people(conn: &Conn) -> Result<Vec<PersonRow>> {
    let rows = conn
        .prepare(&person_select(""))?
        .query_map([], person_from_row)?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    rows.into_iter().map(build_person).collect()
}

/// One person (not provisional) by public id.
///
/// # Errors
///
/// Database errors.
pub fn person(conn: &Conn, public_id: &str) -> Result<Option<PersonRow>> {
    conn.query_row(
        &person_select("AND u.public_id = ?1"),
        params![public_id],
        person_from_row,
    )
    .optional()?
    .map(build_person)
    .transpose()
}

/// Records that a session of `user_id` was active at `now` (sign-in, and at
/// most once a minute while it is used).
///
/// # Errors
///
/// Database errors.
pub fn touch_last_active(conn: &Conn, user_id: i64, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO person_states (user_id, last_active_at) VALUES (?1, ?2)
         ON CONFLICT (user_id) DO UPDATE SET last_active_at = excluded.last_active_at",
        params![user_id, now],
    )?;
    Ok(())
}

/// What blocking WeMailIt sign-in did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlockCounts {
    /// The person was already blocked; nothing changed.
    pub already: bool,
    /// Sessions ended (web, Mailbox Login and single sign-on).
    pub sessions_ended: i64,
    /// Linked desktop apps that lock at their next check-in.
    pub devices_locked: i64,
    /// Stored mail passwords removed (by the `users_disabled` trigger).
    pub mail_passwords_deleted: i64,
}

/// Blocks WeMailIt sign-in for `user_id` (inside the caller's write
/// transaction): sets `disabled` (the trigger removes stored mail passwords,
/// pending sign-ins, trusted browsers and re-link permissions), ends every
/// session, marks every linked desktop app as needing a new sign-in, refuses
/// link requests the person approved but no app collected yet, and records who
/// blocked. Already blocked: changes nothing and says so.
///
/// # Errors
///
/// Database errors.
pub fn block_sign_in(conn: &Conn, user_id: i64, by: &str, now: i64) -> Result<BlockCounts> {
    let disabled: bool = conn.query_row(
        "SELECT disabled FROM users WHERE id = ?1",
        params![user_id],
        |r| r.get(0),
    )?;
    if disabled {
        return Ok(BlockCounts {
            already: true,
            ..BlockCounts::default()
        });
    }
    let mail_passwords_deleted: i64 = conn.query_row(
        "SELECT COUNT(*) FROM mail_secrets WHERE user_id = ?1 \
           AND kind IN ('imap-password', 'smtp-password')",
        params![user_id],
        |r| r.get(0),
    )?;
    conn.execute(
        "UPDATE users SET disabled = TRUE, updated_at = ?2 WHERE id = ?1",
        params![user_id, now],
    )?;
    let sessions_ended =
        i64::try_from(conn.execute("DELETE FROM sessions WHERE user_id = ?1", params![user_id])?)?;
    let devices_locked = i64::try_from(conn.execute(
        "UPDATE devices SET sign_in_required = TRUE
          WHERE user_id = ?1 AND unlinked_at IS NULL",
        params![user_id],
    )?)?;
    conn.execute(
        "UPDATE device_link_requests SET state = 'denied'
          WHERE decided_by = ?1 AND state = 'approved'",
        params![user_id],
    )?;
    conn.execute(
        "INSERT INTO person_states (user_id, blocked_at, blocked_by) VALUES (?1, ?2, ?3)
         ON CONFLICT (user_id) DO UPDATE SET blocked_at = excluded.blocked_at,
                                             blocked_by = excluded.blocked_by",
        params![user_id, now, by],
    )?;
    Ok(BlockCounts {
        already: false,
        sessions_ended,
        devices_locked,
        mail_passwords_deleted,
    })
}

/// Allows WeMailIt sign-in again. Returns `false` when the person was not
/// blocked. Their desktop apps stay locked until the person signs in again in
/// the app; the stored mail password is not restored.
///
/// # Errors
///
/// Database errors.
pub fn unblock_sign_in(conn: &Conn, user_id: i64, now: i64) -> Result<bool> {
    let n = conn.execute(
        "UPDATE users SET disabled = FALSE, updated_at = ?2 WHERE id = ?1 AND disabled",
        params![user_id, now],
    )?;
    conn.execute(
        "UPDATE person_states SET blocked_at = NULL, blocked_by = NULL WHERE user_id = ?1",
        params![user_id],
    )?;
    Ok(n == 1)
}

/// Records what WeMailIt did to the person's mailbox sign-in in Mailcow.
///
/// # Errors
///
/// Database errors.
pub fn set_mailcow_sign_in(
    conn: &Conn,
    user_id: i64,
    state: MailcowSignIn,
    failure: Option<&str>,
    now: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO person_states (user_id, mailcow_sign_in, mailcow_failure, mailcow_changed_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (user_id) DO UPDATE SET mailcow_sign_in = excluded.mailcow_sign_in,
                                             mailcow_failure = excluded.mailcow_failure,
                                             mailcow_changed_at = excluded.mailcow_changed_at",
        params![user_id, state.as_str(), failure, now],
    )?;
    Ok(())
}

/// One web session of a person, for their panel (no token, no address).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSession {
    /// Browser label.
    pub label: String,
    /// Sign-in method.
    pub method: String,
    /// Last activity.
    pub last_seen_at: i64,
}

/// A person's live sessions, newest activity first.
///
/// # Errors
///
/// Database errors.
pub fn web_sessions(conn: &Conn, user_id: i64, now: i64) -> Result<Vec<WebSession>> {
    Ok(conn
        .prepare(
            "SELECT label, method, last_seen_at FROM sessions
              WHERE user_id = ?1 AND expires_at > ?2 AND last_seen_at + idle_timeout > ?2
              ORDER BY last_seen_at DESC, seq DESC LIMIT 20",
        )?
        .query_map(params![user_id, now], |r| {
            Ok(WebSession {
                label: r.get(0)?,
                method: r.get(1)?,
                last_seen_at: r.get(2)?,
            })
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?)
}

/// One audit entry about a person, for their panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    /// When.
    pub at: i64,
    /// Who did it (an address, `system`, `anonymous`).
    pub actor: String,
    /// What.
    pub action: String,
    /// To whom (`details.target`), when the entry names someone.
    pub target: Option<String>,
}

/// The newest audit entries done by or to the person with address `email`, of
/// the panel's actions only ([`crate::store_pg_schema::PANEL_ACTIONS_SQL`]; the
/// web has a readable line for each). Everything else in the audit log (mail,
/// contacts, failed sign-ins) is left out of the panel.
///
/// Two halves, each served by an index: what they did (`audit_log_actor`) and
/// what was done to them by someone else (`audit_log_panel_target`). Entries
/// are matched by address, as the audit log records people.
///
/// # Errors
///
/// Database errors.
pub fn activity(conn: &Conn, email: &str, limit: u32) -> Result<Vec<Activity>> {
    // A fixed list of literals (no input), spelt as the partial index spells it.
    let actions = crate::store_pg_schema::PANEL_ACTIONS_SQL;
    Ok(conn
        .prepare(&format!(
            "SELECT at, actor, action, target FROM (
                (SELECT id, at, actor, action, details::jsonb ->> 'target' AS target
                   FROM audit_log
                  WHERE actor = ?1 AND action IN ({actions})
                  ORDER BY id DESC LIMIT ?2)
                UNION ALL
                (SELECT id, at, actor, action, details::jsonb ->> 'target'
                   FROM audit_log
                  WHERE action IN ({actions}) AND details::jsonb ->> 'target' = ?1
                    AND actor <> ?1
                  ORDER BY id DESC LIMIT ?2)
             ) entries
             ORDER BY id DESC LIMIT ?2"
        ))?
        .query_map(params![email, limit], |r| {
            Ok(Activity {
                at: r.get(0)?,
                actor: r.get(1)?,
                action: r.get(2)?,
                target: r.get(3)?,
            })
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?)
}

// ---------------------------------------------------------------------------
// Devices
// ---------------------------------------------------------------------------

/// A linked desktop app and its person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    /// Internal id.
    pub id: i64,
    /// Id shown in the API.
    pub public_id: String,
    /// The person's internal id.
    pub user_id: i64,
    /// The person's public id.
    pub person_id: String,
    /// The person's name.
    pub person_name: String,
    /// The person's address.
    pub person_email: String,
    /// The person's WeMailIt sign-in is blocked.
    pub person_blocked: bool,
    /// Computer name the app sent.
    pub name: String,
    /// Operating system the app sent.
    pub platform: String,
    /// App version.
    pub app_version: String,
    /// How many mail accounts the app has (never which).
    pub mail_accounts: i64,
    /// When it was linked.
    pub linked_at: i64,
    /// Last check-in.
    pub last_check_in_at: Option<i64>,
    /// Locked by an administrator at.
    pub locked_at: Option<i64>,
    /// When the app first checked in after the lock.
    pub lock_seen_at: Option<i64>,
    /// The person was blocked since the app last signed in.
    pub sign_in_required: bool,
    /// Unlink asked at.
    pub unlink_requested_at: Option<i64>,
    /// The app checked in after the unlink and was told.
    pub unlinked_at: Option<i64>,
}

const DEVICE_COLS: &str = "d.id, d.public_id, d.user_id, u.public_id, u.name, u.email, u.disabled,
     d.name, d.platform, d.app_version, d.mail_accounts, d.linked_at, d.last_check_in_at,
     d.locked_at, d.lock_seen_at, d.sign_in_required, d.unlink_requested_at, d.unlinked_at";

fn device_from_row(r: &Row<'_>) -> wemailit_sql::Result<DeviceRow> {
    Ok(DeviceRow {
        id: r.get(0)?,
        public_id: r.get(1)?,
        user_id: r.get(2)?,
        person_id: r.get(3)?,
        person_name: r.get(4)?,
        person_email: r.get(5)?,
        person_blocked: r.get(6)?,
        name: r.get(7)?,
        platform: r.get(8)?,
        app_version: r.get(9)?,
        mail_accounts: r.get(10)?,
        linked_at: r.get(11)?,
        last_check_in_at: r.get(12)?,
        locked_at: r.get(13)?,
        lock_seen_at: r.get(14)?,
        sign_in_required: r.get(15)?,
        unlink_requested_at: r.get(16)?,
        unlinked_at: r.get(17)?,
    })
}

fn device_query(conn: &Conn, filter: &str, p: Vec<Value>) -> Result<Vec<DeviceRow>> {
    Ok(conn.query_map(
        &format!(
            "SELECT {DEVICE_COLS} FROM devices d JOIN users u ON u.id = d.user_id
              WHERE {filter}
              ORDER BY {NAME_ORDER}, u.id,
                       translate(d.name, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz')
                           COLLATE \"C\", d.id"
        ),
        p,
        device_from_row,
    )?)
}

/// Every linked desktop app (not unlinked), by person and name.
///
/// # Errors
///
/// Database errors.
pub fn devices(conn: &Conn) -> Result<Vec<DeviceRow>> {
    device_query(conn, "d.unlinked_at IS NULL", Vec::new())
}

/// One person's linked desktop apps (not unlinked).
///
/// # Errors
///
/// Database errors.
pub fn person_devices(conn: &Conn, user_id: i64) -> Result<Vec<DeviceRow>> {
    device_query(
        conn,
        "d.unlinked_at IS NULL AND d.user_id = ?1",
        vec![Value::Integer(user_id)],
    )
}

/// A linked desktop app (not unlinked) by public id.
///
/// # Errors
///
/// Database errors.
pub fn device(conn: &Conn, public_id: &str) -> Result<Option<DeviceRow>> {
    Ok(device_query(
        conn,
        "d.unlinked_at IS NULL AND d.public_id = ?1",
        vec![Value::Text(public_id.to_owned())],
    )?
    .pop())
}

/// The device a token hash belongs to, including an unlinked one (so it is
/// told again that it was unlinked).
///
/// # Errors
///
/// Database errors.
pub fn device_by_token(conn: &Conn, token_hash: &[u8]) -> Result<Option<DeviceRow>> {
    Ok(device_query(
        conn,
        "d.token_hash = ?1",
        vec![Value::Blob(token_hash.to_vec())],
    )?
    .pop())
}

/// Locks a device at its next check-in. `false` when it was already locked,
/// or unlinks at its next check-in (the unlink wins there).
///
/// # Errors
///
/// Database errors.
pub fn lock_device(conn: &Conn, device_id: i64, by: &str, now: i64) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE devices SET locked_at = ?2, locked_by = ?3, lock_seen_at = NULL
          WHERE id = ?1 AND locked_at IS NULL AND unlinked_at IS NULL
            AND unlink_requested_at IS NULL",
        params![device_id, now, by],
    )? == 1)
}

/// Unlocks a device. `false` when it was not locked, or unlinks at its next
/// check-in.
///
/// # Errors
///
/// Database errors.
pub fn unlock_device(conn: &Conn, device_id: i64) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE devices SET locked_at = NULL, locked_by = NULL, lock_seen_at = NULL
          WHERE id = ?1 AND locked_at IS NOT NULL AND unlinked_at IS NULL
            AND unlink_requested_at IS NULL",
        params![device_id],
    )? == 1)
}

/// Unlinks a device at its next check-in. `false` when that was already asked.
///
/// # Errors
///
/// Database errors.
pub fn request_unlink(conn: &Conn, device_id: i64, by: &str, now: i64) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE devices SET unlink_requested_at = ?2, unlink_requested_by = ?3
          WHERE id = ?1 AND unlink_requested_at IS NULL AND unlinked_at IS NULL",
        params![device_id, now, by],
    )? == 1)
}

/// What a check-in reports. A detail the app did not send usably is `None`:
/// the stored value is kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckIn {
    /// Computer name.
    pub name: Option<String>,
    /// Operating system.
    pub platform: Option<String>,
    /// App version.
    pub app_version: Option<String>,
    /// How many mail accounts the app has.
    pub mail_accounts: Option<i64>,
}

/// What the device is told, decided inside the check-in's transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceVerdict {
    /// Keep working.
    Active,
    /// Locked by an administrator.
    LockedByAdministrator,
    /// The person's WeMailIt sign-in is blocked.
    PersonBlocked,
    /// The person was blocked and allowed again: sign in again in the app.
    SignInRequired,
    /// Unlinked by the server: return to standalone use.
    Unlinked,
}

/// What the check-in changed, for the audit log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckInOutcome {
    /// What the app is told.
    pub verdict: DeviceVerdict,
    /// This check-in is the first since the device was locked.
    pub first_after_lock: bool,
    /// This check-in completed an unlink.
    pub unlink_completed: bool,
}

/// Records a check-in of `device` (inside the caller's write transaction) and
/// decides what the app is told. Unlink wins over everything, then a blocked
/// person, then an administrator's lock, then a sign-in needed again.
///
/// The time of the check-in is always recorded; what the app says about itself
/// (name, platform, version, mail accounts) only when it is told `Active`: a
/// locked, blocked or unlinking app cannot rename itself or change its details.
///
/// # Errors
///
/// Database errors.
pub fn check_in(conn: &Conn, device: &DeviceRow, c: &CheckIn, now: i64) -> Result<CheckInOutcome> {
    if device.unlinked_at.is_some() {
        return Ok(CheckInOutcome {
            verdict: DeviceVerdict::Unlinked,
            first_after_lock: false,
            unlink_completed: false,
        });
    }
    conn.execute(
        "UPDATE devices SET last_check_in_at = ?2 WHERE id = ?1",
        params![device.id, now],
    )?;
    if device.unlink_requested_at.is_some() {
        conn.execute(
            "UPDATE devices SET unlinked_at = ?2 WHERE id = ?1",
            params![device.id, now],
        )?;
        return Ok(CheckInOutcome {
            verdict: DeviceVerdict::Unlinked,
            first_after_lock: false,
            unlink_completed: true,
        });
    }
    let mut first_after_lock = false;
    if device.locked_at.is_some() && device.lock_seen_at.is_none() {
        conn.execute(
            "UPDATE devices SET lock_seen_at = ?2 WHERE id = ?1",
            params![device.id, now],
        )?;
        first_after_lock = true;
    }
    let verdict = if device.person_blocked {
        DeviceVerdict::PersonBlocked
    } else if device.locked_at.is_some() {
        DeviceVerdict::LockedByAdministrator
    } else if device.sign_in_required {
        DeviceVerdict::SignInRequired
    } else {
        DeviceVerdict::Active
    };
    if verdict == DeviceVerdict::Active {
        conn.execute(
            "UPDATE devices SET name = COALESCE(?2, name), platform = COALESCE(?3, platform),
                                app_version = COALESCE(?4, app_version),
                                mail_accounts = COALESCE(?5, mail_accounts)
              WHERE id = ?1",
            params![
                device.id,
                c.name,
                c.platform,
                c.app_version,
                c.mail_accounts
            ],
        )?;
    }
    Ok(CheckInOutcome {
        verdict,
        first_after_lock,
        unlink_completed: false,
    })
}

/// An address the locked screen can show, of an administrator who can still
/// sign in: for a blocked person, the administrator who blocked them; else
/// the one who locked the device; else the first administrator.
///
/// # Errors
///
/// Database errors.
pub fn administrator_contact(
    conn: &Conn,
    device: &DeviceRow,
    verdict: DeviceVerdict,
) -> Result<Option<String>> {
    if verdict == DeviceVerdict::PersonBlocked {
        let blocker: Option<String> = conn
            .query_row(
                "SELECT s.blocked_by FROM person_states s
                   JOIN users u ON u.email = s.blocked_by
                  WHERE s.user_id = ?1 AND u.role = 'administrator' AND NOT u.disabled
                    AND NOT u.provisional",
                params![device.user_id],
                |r| r.get(0),
            )
            .optional()?;
        if blocker.is_some() {
            return Ok(blocker);
        }
    }
    let device_id = device.id;
    let locker: Option<String> = conn
        .query_row(
            "SELECT d.locked_by FROM devices d
               JOIN users u ON u.email = d.locked_by
              WHERE d.id = ?1 AND u.role = 'administrator' AND NOT u.disabled",
            params![device_id],
            |r| r.get(0),
        )
        .optional()?;
    if locker.is_some() {
        return Ok(locker);
    }
    Ok(conn
        .query_row(
            "SELECT email FROM users
              WHERE role = 'administrator' AND NOT disabled AND NOT provisional
              ORDER BY id LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

// ---------------------------------------------------------------------------
// Link requests
// ---------------------------------------------------------------------------

/// How long a link request (and the code both screens show) lasts.
pub const LINK_REQUEST_SECONDS: i64 = 10 * 60;

/// What a link request is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// Link a standalone app.
    Link,
    /// Sign a linked app in again (after its person was blocked and allowed again).
    SignIn,
}

impl LinkKind {
    /// Every kind (a test stores each).
    pub const ALL: [Self; 2] = [Self::Link, Self::SignIn];

    /// The stored value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::SignIn => "sign_in",
        }
    }
}

/// Where a link request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// Nobody answered in the browser yet.
    Waiting,
    /// Approved; the app has not collected its token.
    Approved,
    /// Cancelled in the browser, or the approver was blocked.
    Denied,
    /// The app collected its token: the request can never be used again.
    Collected,
}

impl LinkState {
    /// Every state (a test stores each).
    pub const ALL: [Self; 4] = [Self::Waiting, Self::Approved, Self::Denied, Self::Collected];

    /// The stored value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Collected => "collected",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "waiting" => Self::Waiting,
            "approved" => Self::Approved,
            "denied" => Self::Denied,
            "collected" => Self::Collected,
            other => return Err(anyhow!("unknown link request state {other:?} in database")),
        })
    }
}

/// A link request. Debug leaves out the poll token's hash.
#[derive(Clone, PartialEq, Eq)]
pub struct LinkRequest {
    /// Internal id.
    pub id: i64,
    /// Id in the browser address and the API.
    pub public_id: String,
    /// SHA-256 of the app's poll token.
    pub poll_hash: Vec<u8>,
    /// Link or sign in again.
    pub kind: LinkKind,
    /// The device to sign in again (`SignIn` only).
    pub device_id: Option<i64>,
    /// The person that device belongs to (`SignIn` only).
    pub device_user_id: Option<i64>,
    /// Computer name.
    pub name: String,
    /// Operating system.
    pub platform: String,
    /// App version.
    pub app_version: String,
    /// When made.
    pub created_at: i64,
    /// When it stops working.
    pub expires_at: i64,
    /// Where it stands.
    pub state: LinkState,
    /// Who approved or cancelled it.
    pub decided_by: Option<i64>,
}

/// A new link request.
pub struct NewLinkRequest<'a> {
    /// Public id.
    pub public_id: &'a str,
    /// SHA-256 of the poll token.
    pub poll_hash: &'a [u8],
    /// Link or sign in again.
    pub kind: LinkKind,
    /// The device (`SignIn` only).
    pub device_id: Option<i64>,
    /// Computer name.
    pub name: &'a str,
    /// Operating system.
    pub platform: &'a str,
    /// App version.
    pub app_version: &'a str,
    /// Client address.
    pub client_ip: Option<&'a str>,
}

impl std::fmt::Debug for LinkRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkRequest")
            .field("public_id", &self.public_id)
            .field("kind", &self.kind)
            .field("state", &self.state)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for NewLinkRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewLinkRequest")
            .field("public_id", &self.public_id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for NewDevice<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewDevice")
            .field("public_id", &self.public_id)
            .finish_non_exhaustive()
    }
}

/// Stores a link request that expires [`LINK_REQUEST_SECONDS`] from `now`.
///
/// # Errors
///
/// Database errors.
pub fn insert_link_request(conn: &Conn, r: &NewLinkRequest<'_>, now: i64) -> Result<i64> {
    let expires_at = now + LINK_REQUEST_SECONDS;
    conn.execute(
        "INSERT INTO device_link_requests (public_id, poll_hash, kind, device_id, name, platform,
                                           app_version, client_ip, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            r.public_id,
            r.poll_hash,
            r.kind.as_str(),
            r.device_id,
            r.name,
            r.platform,
            r.app_version,
            r.client_ip,
            now,
            expires_at
        ],
    )?;
    Ok(expires_at)
}

/// A link request by public id (expired or not).
///
/// # Errors
///
/// Database errors.
pub fn link_request(conn: &Conn, public_id: &str) -> Result<Option<LinkRequest>> {
    let row = conn
        .query_row(
            "SELECT r.id, r.public_id, r.poll_hash, r.kind, r.device_id, d.user_id, r.name,
                    r.platform, r.app_version, r.created_at, r.expires_at, r.state, r.decided_by
               FROM device_link_requests r LEFT JOIN devices d ON d.id = r.device_id
              WHERE r.public_id = ?1",
            params![public_id],
            |r| {
                Ok((
                    (
                        r.get::<i64>(0)?,
                        r.get::<String>(1)?,
                        r.get::<Vec<u8>>(2)?,
                        r.get::<String>(3)?,
                        r.get::<Option<i64>>(4)?,
                        r.get::<Option<i64>>(5)?,
                    ),
                    (
                        r.get::<String>(6)?,
                        r.get::<String>(7)?,
                        r.get::<String>(8)?,
                        r.get::<i64>(9)?,
                        r.get::<i64>(10)?,
                        r.get::<String>(11)?,
                        r.get::<Option<i64>>(12)?,
                    ),
                ))
            },
        )
        .optional()?;
    let Some((a, b)) = row else {
        return Ok(None);
    };
    Ok(Some(LinkRequest {
        id: a.0,
        public_id: a.1,
        poll_hash: a.2,
        kind: if a.3 == "sign_in" {
            LinkKind::SignIn
        } else {
            LinkKind::Link
        },
        device_id: a.4,
        device_user_id: a.5,
        name: b.0,
        platform: b.1,
        app_version: b.2,
        created_at: b.3,
        expires_at: b.4,
        state: LinkState::parse(&b.5)?,
        decided_by: b.6,
    }))
}

/// Approves or cancels a waiting, unexpired request. `false` when it was no
/// longer waiting (another tab answered first) or expired.
///
/// # Errors
///
/// Database errors.
pub fn decide_link_request(conn: &Conn, id: i64, approve: bool, by: i64, now: i64) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE device_link_requests SET state = ?2, decided_by = ?3, decided_at = ?4
          WHERE id = ?1 AND state = 'waiting' AND expires_at > ?4",
        params![id, if approve { "approved" } else { "denied" }, by, now],
    )? == 1)
}

/// What a wrong code did to its request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrongCode {
    /// Wrong codes typed for the request so far, this one included.
    pub count: i64,
    /// This one cancelled the request.
    pub cancelled: bool,
}

/// Counts a wrong code typed for a waiting request; the `max`-th cancels it
/// (`denied`, so the app's poll says so). `None` when it was no longer waiting.
///
/// # Errors
///
/// Database errors.
pub fn record_wrong_code(conn: &Conn, id: i64, max: i64, now: i64) -> Result<Option<WrongCode>> {
    let row: Option<(String, i64)> = conn
        .query_row(
            "UPDATE device_link_requests
                SET wrong_codes = wrong_codes + 1,
                    state = CASE WHEN wrong_codes + 1 >= ?2 THEN 'denied' ELSE state END,
                    decided_at = CASE WHEN wrong_codes + 1 >= ?2 THEN ?3 ELSE decided_at END
              WHERE id = ?1 AND state = 'waiting'
          RETURNING state, wrong_codes",
            params![id, max, now],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.map(|(state, count)| WrongCode {
        count,
        cancelled: state == "denied",
    }))
}

/// Marks an approved request collected. `false` when it was not approved any
/// more (collected by a concurrent poll): the token is handed out once.
///
/// # Errors
///
/// Database errors.
pub fn collect_link_request(conn: &Conn, id: i64) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE device_link_requests SET state = 'collected'
          WHERE id = ?1 AND state = 'approved'",
        params![id],
    )? == 1)
}

/// Refuses a request that was just collected but linked nothing (a sign-in
/// request whose device was unlinked meanwhile), so the browser page and the
/// app's poll both say `denied`, never "linked".
///
/// # Errors
///
/// Database errors.
pub fn refuse_collected_link_request(conn: &Conn, id: i64) -> Result<()> {
    conn.execute(
        "UPDATE device_link_requests SET state = 'denied' WHERE id = ?1 AND state = 'collected'",
        params![id],
    )?;
    Ok(())
}

/// A new linked device.
pub struct NewDevice<'a> {
    /// Public id.
    pub public_id: &'a str,
    /// Its person.
    pub user_id: i64,
    /// SHA-256 of the device token.
    pub token_hash: &'a [u8],
    /// Computer name.
    pub name: &'a str,
    /// Operating system.
    pub platform: &'a str,
    /// App version.
    pub app_version: &'a str,
}

/// Stores a newly linked device.
///
/// # Errors
///
/// Database errors.
pub fn insert_device(conn: &Conn, d: &NewDevice<'_>, now: i64) -> Result<i64> {
    Ok(conn.query_row(
        "INSERT INTO devices (public_id, user_id, token_hash, name, platform, app_version,
                              linked_at, last_check_in_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7) RETURNING id",
        params![
            d.public_id,
            d.user_id,
            d.token_hash,
            d.name,
            d.platform,
            d.app_version,
            now
        ],
        |r| r.get(0),
    )?)
}

/// Replaces a device's token (after it signed in again) and clears the sign-in
/// it needed. The old token stops working at once.
///
/// # Errors
///
/// Database errors.
pub fn renew_device_token(
    conn: &Conn,
    device_id: i64,
    token_hash: &[u8],
    now: i64,
) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE devices SET token_hash = ?2, sign_in_required = FALSE, last_check_in_at = ?3
          WHERE id = ?1 AND unlinked_at IS NULL AND unlink_requested_at IS NULL",
        params![device_id, token_hash, now],
    )? == 1)
}

/// Removes link requests that expired more than a day ago (kept that long so a
/// late poll is told "expired" rather than "unknown").
///
/// # Errors
///
/// Database errors.
pub fn delete_expired_link_requests(conn: &Conn, now: i64) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM device_link_requests WHERE expires_at <= ?1",
        params![now - 24 * 3600],
    )?)
}

/// The person `user_id` if they can sign in (not blocked, not provisional).
///
/// # Errors
///
/// Database errors.
pub fn usable_person(conn: &Conn, user_id: i64) -> Result<Option<User>> {
    Ok(super::user_by_id(conn, user_id)?.filter(|u| !u.disabled && !u.provisional))
}

/// Whether `user` is an administrator who can sign in.
pub fn is_active_administrator(user: &User) -> bool {
    user.role == Role::Administrator && !user.disabled && !user.provisional
}

/// Adds a person for a Mailcow mailbox (inside the caller's write
/// transaction): role User, no WeMailIt password, made as if by Mailbox Login
/// so their first Mail Account sign-in links the mailbox. `None` when someone
/// already has the address (including a single sign-on sign-in in progress).
///
/// # Errors
///
/// Database errors.
pub fn add_person_from_mailbox(
    conn: &Conn,
    public_id: &str,
    email: &str,
    name: &str,
    now: i64,
) -> Result<Option<i64>> {
    let taken: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM users WHERE email = ?1)",
        params![email],
        |r| r.get(0),
    )?;
    if taken {
        return Ok(None);
    }
    Ok(Some(conn.query_row(
        "INSERT INTO users (public_id, email, name, role, origin, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'user', ?4, ?5, ?5) RETURNING id",
        params![public_id, email, name, super::ORIGIN_MAILBOX_LOGIN, now],
        |r| r.get(0),
    )?))
}

/// Addresses of everyone (not provisional), for matching Mailcow mailboxes.
///
/// # Errors
///
/// Database errors.
pub fn all_addresses(conn: &Conn) -> Result<Vec<String>> {
    Ok(
        conn.query_map("SELECT email FROM users WHERE NOT provisional", [], |r| {
            r.get(0)
        })?,
    )
}

#[cfg(test)]
mod tests {
    use super::MailcowSignIn;

    /// Every state parses back and is allowed by the migration's `CHECK` list.
    #[test]
    fn mailcow_sign_in_states_match_the_schema() {
        let list: Vec<String> = MailcowSignIn::ALL
            .iter()
            .map(|s| format!("'{}'", s.as_str()))
            .collect();
        assert!(crate::store_pg_schema::PEOPLE_AND_DEVICES
            .contains(&format!("mailcow_sign_in IN ({})", list.join(", "))));
        for s in MailcowSignIn::ALL {
            assert_eq!(MailcowSignIn::parse(s.as_str()).unwrap(), s);
        }
    }
}
