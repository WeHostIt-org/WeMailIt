//! Tags on mail (IMAP keywords, design/mockups/tags.html): reading which
//! stored messages carry which keywords. Nothing here writes: the keywords
//! come from the server by sync and by the tag action (`engine::tags`).
//!
//! Keywords compare without case (RFC 3501). `keywords_json` is a JSON array
//! of strings: SQLite reads it with `json_each`, PostgreSQL as `jsonb`.

use std::collections::HashMap;

use wemailit_sql::params;

use super::sql::pick;
use super::{from_json, to_json, u32_col, SqlResult, Store, FOLDER_SCOPE_SQL};
use crate::error::Result;
use crate::model::{
    AccountId, ConversationId, FolderId, MessageId, Paging, SearchPage, SearchResult,
};
use crate::owner::OwnerId;
use crate::tags::{
    is_system_keyword, KeywordCount, KeywordFolder, KeywordPlaces, MAX_KEYWORD_PLACES,
};

/// The most keywords listed for one conversation.
const MAX_KEYWORDS_PER_ROW: usize = 100;

/// The most different keywords [`Store::keyword_counts`] answers.
const MAX_COUNTED_KEYWORDS: u32 = 500;

/// SQL: the stored message aliased `m` has the keyword `?3` (without case).
fn has_keyword(conn: &wemailit_sql::Conn) -> &'static str {
    pick(
        conn,
        "EXISTS (SELECT 1 FROM json_each(m.keywords_json) \
           WHERE lower(json_each.value) = lower(?3))",
        "EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.keywords_json::jsonb) AS k(value) \
           WHERE lower(k.value) = lower(CAST(?3 AS TEXT)))",
    )
}

/// SQL: `m.account_id` is in the integer list `?2`.
fn in_accounts(conn: &wemailit_sql::Conn) -> &'static str {
    pick(
        conn,
        "m.account_id IN (SELECT value FROM json_each(?2))",
        "m.account_id = ANY(?2)",
    )
}

/// Adds `keywords` (one message's) to `into`, without system flags and
/// marks, each once (without case).
fn merge_keywords(into: &mut Vec<String>, keywords: Vec<String>) {
    for k in keywords {
        if into.len() >= MAX_KEYWORDS_PER_ROW {
            return;
        }
        if !is_system_keyword(&k) && !into.iter().any(|x| x.eq_ignore_ascii_case(&k)) {
            into.push(k);
        }
    }
}

impl Store {
    /// The keywords of the messages of each conversation of `ids` **in
    /// `folder`** ([`crate::model::ConversationSummary::keywords`]).
    pub(crate) fn folder_keywords(
        &self,
        folder: FolderId,
        ids: &[ConversationId],
    ) -> Result<HashMap<ConversationId, Vec<String>>> {
        let mut out: HashMap<ConversationId, Vec<String>> = HashMap::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let list: Vec<i64> = ids.iter().map(|c| c.0).collect();
        let sql = pick(
            &self.conn,
            "SELECT conversation_id, keywords_json FROM messages \
             WHERE folder_id = ?1 AND conversation_id IN (SELECT value FROM json_each(?2)) \
               AND keywords_json <> '[]'",
            "SELECT conversation_id, keywords_json FROM messages \
             WHERE folder_id = ?1 AND conversation_id = ANY(?2) AND keywords_json <> '[]'",
        );
        let mut stmt = self.conn.prepare_cached(sql)?;
        let rows = stmt.query_map(params![folder.0, list], |r| {
            Ok((
                ConversationId(r.get(0)?),
                from_json::<Vec<String>>(&r.get::<String>(1)?)?,
            ))
        })?;
        for row in rows {
            let (id, keywords) = row?;
            merge_keywords(out.entry(id).or_default(), keywords);
        }
        for keywords in out.values_mut() {
            keywords.sort_by_key(|k| k.to_lowercase());
        }
        out.retain(|_, k| !k.is_empty());
        Ok(out)
    }

    /// Every keyword on `owner`'s messages in `accounts`, in folders other
    /// than Junk and Trash (D9), with how many conversations and messages
    /// carry it; most used first, at most 500. System flags and marks are
    /// left out.
    pub(crate) fn keyword_counts(
        &self,
        owner: &OwnerId,
        accounts: &[AccountId],
    ) -> Result<Vec<KeywordCount>> {
        if accounts.is_empty() {
            return Ok(Vec::new());
        }
        let list: Vec<i64> = accounts.iter().map(|a| a.0).collect();
        let sql = format!(
            "SELECT MIN(k.value), COUNT(DISTINCT m.conversation_id), COUNT(DISTINCT m.id) \
             FROM messages m JOIN folders f ON f.id = m.folder_id \
               JOIN accounts a ON a.id = m.account_id {each} \
             WHERE a.owner = ?1 AND {accounts} AND m.keywords_json <> '[]' \
               AND {FOLDER_SCOPE_SQL} = 0 \
             GROUP BY lower(k.value) \
             ORDER BY COUNT(DISTINCT m.id) DESC, lower(k.value) \
             LIMIT ?3",
            each = pick(
                &self.conn,
                ", json_each(m.keywords_json) AS k",
                "CROSS JOIN LATERAL jsonb_array_elements_text(m.keywords_json::jsonb) AS k(value)",
            ),
            accounts = in_accounts(&self.conn),
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![owner.as_str(), list, MAX_COUNTED_KEYWORDS], |r| {
            Ok(KeywordCount {
                keyword: r.get(0)?,
                conversations: u32_col(r, 1)?,
                messages: u32_col(r, 2)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            let row = row?;
            if !is_system_keyword(&row.keyword) {
                out.push(row);
            }
        }
        Ok(out)
    }

    /// The counts of `keywords` (lower case; the listed tags, at most a few
    /// dozen) on `owner`'s messages in `accounts`, in folders other than
    /// Junk and Trash (D9): counted by name, not limited to the most used
    /// keywords (security review L5). Keywords on no message are left out.
    pub(crate) fn keyword_counts_of(
        &self,
        owner: &OwnerId,
        accounts: &[AccountId],
        keywords: &[String],
    ) -> Result<Vec<KeywordCount>> {
        if accounts.is_empty() || keywords.is_empty() {
            return Ok(Vec::new());
        }
        let list: Vec<i64> = accounts.iter().map(|a| a.0).collect();
        // The names go in as one JSON array of strings (lists of integers
        // are the only list parameters the SQL layer has).
        let names = to_json(keywords)?;
        let sql = format!(
            "SELECT MIN(k.value), COUNT(DISTINCT m.conversation_id), COUNT(DISTINCT m.id) \
             FROM messages m JOIN folders f ON f.id = m.folder_id \
               JOIN accounts a ON a.id = m.account_id {each} \
             WHERE a.owner = ?1 AND {accounts} AND m.keywords_json <> '[]' \
               AND {FOLDER_SCOPE_SQL} = 0 AND lower(k.value) IN ({names}) \
             GROUP BY lower(k.value)",
            each = pick(
                &self.conn,
                ", json_each(m.keywords_json) AS k",
                "CROSS JOIN LATERAL jsonb_array_elements_text(m.keywords_json::jsonb) AS k(value)",
            ),
            accounts = in_accounts(&self.conn),
            names = pick(
                &self.conn,
                "SELECT value FROM json_each(?3)",
                "SELECT jsonb_array_elements_text(CAST(?3 AS TEXT)::jsonb)",
            ),
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![owner.as_str(), list, names], |r| {
            Ok(KeywordCount {
                keyword: r.get(0)?,
                conversations: u32_col(r, 1)?,
                messages: u32_col(r, 2)?,
            })
        })?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// The conversations of `owner` in `accounts` with a message carrying
    /// `keyword`, in folders other than Junk and Trash (a tag's own list,
    /// D9): each once, with the account and folder of its newest such
    /// message, newest first.
    pub(crate) fn keyword_conversations(
        &self,
        owner: &OwnerId,
        accounts: &[AccountId],
        keyword: &str,
        paging: Paging,
    ) -> Result<SearchPage> {
        if accounts.is_empty() {
            return Ok(SearchPage {
                items: Vec::new(),
                total: 0,
                paging,
                accounts: Vec::new(),
            });
        }
        let list: Vec<i64> = accounts.iter().map(|a| a.0).collect();
        let hits = format!(
            "FROM messages m JOIN folders f ON f.id = m.folder_id \
               JOIN accounts a ON a.id = m.account_id \
             WHERE a.owner = ?1 AND {accounts} AND m.keywords_json <> '[]' \
               AND {FOLDER_SCOPE_SQL} = 0 AND {has}",
            accounts = in_accounts(&self.conn),
            has = has_keyword(&self.conn),
        );
        let total: i64 = self
            .conn
            .prepare_cached(&format!("SELECT COUNT(DISTINCT m.conversation_id) {hits}"))?
            .query_row(params![owner.as_str(), list, keyword], |r| r.get(0))?;
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT conversation_id, account_id, folder_id FROM ( \
               SELECT m.conversation_id, m.account_id, m.folder_id, \
                 ROW_NUMBER() OVER (PARTITION BY m.conversation_id \
                   ORDER BY COALESCE(m.date, m.internal_date) DESC NULLS LAST, m.id DESC) AS n, \
                 MAX(COALESCE(m.date, m.internal_date)) \
                   OVER (PARTITION BY m.conversation_id) AS latest \
               {hits}) hit \
             WHERE n = 1 \
             ORDER BY latest DESC NULLS LAST, conversation_id DESC \
             LIMIT ?4 OFFSET ?5"
        ))?;
        let rows = stmt.query_map(
            params![owner.as_str(), list, keyword, paging.limit, paging.offset],
            |r| {
                Ok((
                    ConversationId(r.get(0)?),
                    AccountId(r.get(1)?),
                    FolderId(r.get(2)?),
                ))
            },
        )?;
        let rows: Vec<_> = rows.collect::<SqlResult<_>>()?;
        let mut items = Vec::with_capacity(rows.len());
        for (id, account_id, folder_id) in rows {
            let mut conversation = self.conversation_summary(id, 0)?;
            conversation.keywords = self
                .folder_keywords(folder_id, &[id])?
                .remove(&id)
                .unwrap_or_default();
            let matched = conversation.message_count;
            items.push(SearchResult {
                account_id,
                folder_id,
                conversation,
                matched_messages: matched,
                folder_count: 1,
            });
        }
        Ok(SearchPage {
            items,
            total: u32::try_from(total).unwrap_or(u32::MAX),
            paging,
            accounts: Vec::new(),
        })
    }

    /// Where `keyword` is on `owner`'s messages in `accounts`, in every
    /// folder except Trash, folder by folder (at most
    /// [`MAX_KEYWORD_PLACES`] messages).
    pub(crate) fn keyword_places(
        &self,
        owner: &OwnerId,
        accounts: &[AccountId],
        keyword: &str,
    ) -> Result<KeywordPlaces> {
        let mut places = KeywordPlaces {
            folders: Vec::new(),
            conversations: 0,
            messages: 0,
            more: false,
        };
        if accounts.is_empty() {
            return Ok(places);
        }
        let list: Vec<i64> = accounts.iter().map(|a| a.0).collect();
        let sql = format!(
            "SELECT m.folder_id, m.account_id, m.id, m.conversation_id \
             FROM messages m JOIN folders f ON f.id = m.folder_id \
               JOIN accounts a ON a.id = m.account_id \
             WHERE a.owner = ?1 AND {accounts} AND m.keywords_json <> '[]' \
               AND {FOLDER_SCOPE_SQL} <> 2 AND {has} \
             ORDER BY m.folder_id, m.id \
             LIMIT ?4",
            accounts = in_accounts(&self.conn),
            has = has_keyword(&self.conn),
        );
        let cap = i64::try_from(MAX_KEYWORD_PLACES).unwrap_or(i64::MAX) + 1;
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![owner.as_str(), list, keyword, cap], |r| {
            Ok((
                FolderId(r.get(0)?),
                AccountId(r.get(1)?),
                MessageId(r.get(2)?),
                ConversationId(r.get::<i64>(3)?),
            ))
        })?;
        let mut conversations = std::collections::HashSet::new();
        for row in rows {
            let (folder, account, message, conversation) = row?;
            if places.messages as usize >= MAX_KEYWORD_PLACES {
                places.more = true;
                break;
            }
            places.messages += 1;
            conversations.insert(conversation);
            match places.folders.last_mut() {
                Some(f) if f.folder == folder => f.messages.push(message),
                _ => places.folders.push(KeywordFolder {
                    folder,
                    account,
                    messages: vec![message],
                }),
            }
        }
        places.conversations = u32::try_from(conversations.len()).unwrap_or(u32::MAX);
        Ok(places)
    }
}
