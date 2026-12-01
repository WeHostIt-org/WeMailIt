//! The senders whose remote images a person chose to always load
//! (`image_senders`, migration 23; see [`crate::pictures`]).
//!
//! A row belongs to one account and the mail host the account pointed at
//! when it was added: a row of an earlier host is never read, and goes when
//! the next one is added. Every query names the owner through the accounts
//! table, so another person's rows are never seen or removed.

use wemailit_sql::{params, OptionalExt};

use super::Store;
use crate::contacts::address_key;
use crate::error::Result;
use crate::model::AccountId;
use crate::owner::OwnerId;
use crate::pictures::TrustedSender;

/// Most senders kept per account.
pub(crate) const MAX_IMAGE_SENDERS: usize = 1000;

impl Store {
    /// Adds `address` to the always-load senders of account `id` of `owner`
    /// (tied to its current mail host); the existing row when it is there
    /// already. `None` when the account is not the owner's. Past
    /// [`MAX_IMAGE_SENDERS`] the oldest go.
    pub(crate) fn add_image_sender(
        &mut self,
        owner: &OwnerId,
        id: AccountId,
        address: &str,
        at: i64,
    ) -> Result<Option<TrustedSender>> {
        let tx = self.conn.write()?;
        let Some(host) = super::dav::account_host(&tx, owner, id)? else {
            return Ok(None);
        };
        tx.execute(
            "DELETE FROM image_senders WHERE account_id = ?1 AND host <> ?2",
            params![id.0, host],
        )?;
        let key = address_key(address);
        let inserted = tx.execute(
            "INSERT INTO image_senders (account_id, host, address_key, address, added_at) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT (account_id, address_key) DO NOTHING",
            params![id.0, host, key, address, at],
        )?;
        let keep = i64::try_from(MAX_IMAGE_SENDERS).unwrap_or(i64::MAX);
        tx.execute(
            &format!(
                "DELETE FROM image_senders WHERE id IN ( \
                     SELECT id FROM image_senders WHERE account_id = ?1 \
                     ORDER BY added_at DESC, id DESC {} OFFSET ?2)",
                super::sql::no_limit(&tx)
            ),
            params![id.0, keep],
        )?;
        let row = tx
            .query_row(
                "SELECT id, address, added_at FROM image_senders \
                 WHERE account_id = ?1 AND address_key = ?2",
                params![id.0, key],
                |r| Ok((r.get::<i64>(0)?, r.get::<String>(1)?, r.get::<i64>(2)?)),
            )
            .optional()?;
        tx.commit()?;
        Ok(row.map(|(sender, address, added_at)| TrustedSender {
            id: sender,
            account_id: id,
            address,
            added_at,
            added_now: inserted > 0,
        }))
    }

    /// The always-load sender of account `id` of `owner` with exactly
    /// `address` (by [`address_key`]), while the account still points at the
    /// host it was added for.
    pub(crate) fn image_sender(
        &self,
        owner: &OwnerId,
        id: AccountId,
        address: &str,
    ) -> Result<Option<TrustedSender>> {
        let Some(host) = super::dav::account_host(&self.conn, owner, id)? else {
            return Ok(None);
        };
        Ok(self
            .conn
            .query_row(
                "SELECT s.id, s.address, s.added_at FROM image_senders s \
                 JOIN accounts a ON a.id = s.account_id \
                 WHERE s.account_id = ?1 AND a.owner = ?2 AND s.host = ?3 \
                   AND s.address_key = ?4",
                params![id.0, owner.as_str(), host, address_key(address)],
                |r| Ok((r.get::<i64>(0)?, r.get::<String>(1)?, r.get::<i64>(2)?)),
            )
            .optional()?
            .map(|(sender, address, added_at)| TrustedSender {
                id: sender,
                account_id: id,
                address,
                added_at,
                added_now: false,
            }))
    }

    /// Every always-load sender of the owner's accounts in `accounts` (each
    /// only for the host it points at now), newest first.
    pub(crate) fn image_senders(
        &self,
        owner: &OwnerId,
        accounts: &[AccountId],
    ) -> Result<Vec<TrustedSender>> {
        let mut out = Vec::new();
        for &id in accounts {
            let Some(host) = super::dav::account_host(&self.conn, owner, id)? else {
                continue;
            };
            let rows: Vec<(i64, String, i64)> = self.conn.query_map(
                "SELECT s.id, s.address, s.added_at FROM image_senders s \
                 JOIN accounts a ON a.id = s.account_id \
                 WHERE s.account_id = ?1 AND a.owner = ?2 AND s.host = ?3 \
                 ORDER BY s.added_at DESC, s.id DESC",
                params![id.0, owner.as_str(), host],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            out.extend(
                rows.into_iter()
                    .map(|(sender, address, added_at)| TrustedSender {
                        id: sender,
                        account_id: id,
                        address,
                        added_at,
                        added_now: false,
                    }),
            );
        }
        out.sort_by(|a, b| b.added_at.cmp(&a.added_at).then(b.id.cmp(&a.id)));
        Ok(out)
    }

    /// Removes always-load sender `sender` of one of the owner's accounts in
    /// `accounts`. Whether a row went (`false`: no such sender of the owner).
    pub(crate) fn remove_image_sender(
        &mut self,
        owner: &OwnerId,
        accounts: &[AccountId],
        sender: i64,
    ) -> Result<bool> {
        let tx = self.conn.write()?;
        let account: Option<i64> = tx
            .query_row(
                "SELECT s.account_id FROM image_senders s \
                 JOIN accounts a ON a.id = s.account_id \
                 WHERE s.id = ?1 AND a.owner = ?2",
                params![sender, owner.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        let Some(account) = account.filter(|a| accounts.contains(&AccountId(*a))) else {
            return Ok(false);
        };
        let n = tx.execute(
            "DELETE FROM image_senders WHERE id = ?1 AND account_id = ?2",
            params![sender, account],
        )?;
        tx.commit()?;
        Ok(n > 0)
    }
}
