//! The desktop app's tag list (design/mockups/tags.html D5): the owner's
//! tags kept in the mail store (`store/tag_list.rs`). Nothing here connects
//! or touches mail: putting a tag on mail is [`Scope::set_keyword`], with a
//! keyword the host took from this list.
//!
//! The list is the **owner's**, one for all their accounts (D19), so it does
//! not depend on which accounts a scope sees. The server keeps its own list
//! in its own store and does not call these.

use super::{contacts::unix_now, Scope};
use crate::error::{Error, Result};
use crate::tags::{
    check_tag_name, name_for_keyword, Keyword, TagChange, TagColor, TagEntry, TagRefusal,
};

/// A name the caller should have checked with [`check_tag_name`] already.
fn checked(name: &str) -> Result<String> {
    check_tag_name(name).map_err(|_| Error::InvalidAction {
        field: "name",
        reason: "This name cannot be a tag name.".into(),
    })
}

impl Scope {
    /// The owner's listed tags by name, then those removed in the last 30
    /// days. A read: it never waits for the writer (a sync's writes).
    pub(crate) async fn tag_list(&self) -> Result<Vec<TagEntry>> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db().read(move |s| s.tag_list(&owner, now)).await
    }

    /// The owner's tag `id`, listed or removed in the last 30 days; `None`
    /// for any other id.
    pub(crate) async fn tag(&self, id: i64) -> Result<Option<TagEntry>> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db().read(move |s| s.tag_entry(&owner, id, now)).await
    }

    /// Creates a tag (its keyword made from the name), or brings back a
    /// removed one of the same name.
    pub(crate) async fn create_tag(
        &self,
        name: String,
        color: Option<TagColor>,
    ) -> Result<TagChange> {
        let name = checked(&name)?;
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.create_tag(&owner, &name, color, now))
            .await
    }

    /// Adds a keyword found on the owner's stored mail (outside Junk and
    /// Trash) to the list, named as Found In Your Mail showed it (D4). Only a
    /// keyword on the owner's own mail: anything else is
    /// [`TagRefusal::NotOnMail`].
    pub(crate) async fn adopt_tag(
        &self,
        keyword: Keyword,
        color: Option<TagColor>,
    ) -> Result<TagChange> {
        let counts = self.keyword_counts_of(vec![keyword.clone()]).await?;
        let Some(found) = counts
            .iter()
            .find(|c| c.keyword.eq_ignore_ascii_case(keyword.as_str()))
        else {
            return Ok(Err(TagRefusal::NotOnMail));
        };
        // As the mail has it (the first spelling found).
        let Ok(keyword) = Keyword::new(&found.keyword) else {
            return Ok(Err(TagRefusal::NotOnMail));
        };
        let name = name_for_keyword(&keyword);
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.adopt_tag(&owner, &keyword, &name, color, now))
            .await
    }

    /// Adds the five common tags not listed yet (D3); how many were added.
    pub(crate) async fn add_common_tags(&self) -> Result<usize> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.add_common_tags(&owner, now))
            .await
    }

    /// Renames listed tag `id` and/or changes its colour (the keyword stays).
    pub(crate) async fn change_tag(
        &self,
        id: i64,
        name: Option<String>,
        color: Option<TagColor>,
    ) -> Result<TagChange> {
        let name = name.as_deref().map(checked).transpose()?;
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.change_tag(&owner, id, name.as_deref(), color, now))
            .await
    }

    /// Removes listed tag `id` from the list (kept 30 days under Recently
    /// Removed). The mail keeps its keyword.
    pub(crate) async fn remove_tag(&self, id: i64) -> Result<TagChange> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db().call(move |s| s.remove_tag(&owner, id, now)).await
    }

    /// Puts tag `id`, removed in the last 30 days, back on the list.
    pub(crate) async fn restore_tag(&self, id: i64) -> Result<TagChange> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.restore_tag(&owner, id, now))
            .await
    }
}
