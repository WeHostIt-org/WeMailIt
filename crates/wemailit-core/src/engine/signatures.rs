//! Signatures and templates (design/mockups/signatures-templates.html): the
//! owner's lists kept in the mail store (`store/signatures.rs`), the same on
//! the server (PostgreSQL) and the desktop app (SQLite, D24). Nothing here
//! connects to a mail server or fetches anything (D5).
//!
//! The lists are the **owner's**, one for all their accounts (D19); the
//! defaults and a template's For name an account, which must be one the
//! scope sees. Every input is checked and cleaned (`crate::signatures`) on a
//! blocking thread before the store is asked: the pictures' bytes are walked.

use super::{contacts::unix_now, Scope};
use crate::error::{Error, Result};
use crate::model::AccountId;
use crate::signatures::{
    check_signature, check_template, ItemChange, ItemRefusal, ItemSave, SaveProblem, Saved,
    Signature, SignatureInput, SignatureList, Template, TemplateFileData, TemplateInput,
    TemplateList,
};

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| Error::Internal("a signature check stopped".into()))
}

impl Scope {
    async fn sees_account(&self, account: AccountId) -> Result<bool> {
        Ok(self.accounts().await?.iter().any(|a| a.id == account))
    }

    /// The owner's signatures, the defaults of the accounts this scope sees
    /// and the "-- " setting. A read.
    pub(crate) async fn signature_list(&self) -> Result<SignatureList> {
        let accounts: Vec<AccountId> = self.accounts().await?.iter().map(|a| a.id).collect();
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .read(move |s| s.signature_list(&owner, &accounts, now))
            .await
    }

    /// The owner's signature `id` with its pictures (listed or removed in
    /// the last 30 days).
    pub(crate) async fn signature(&self, id: i64) -> Result<Option<Signature>> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db().read(move |s| s.signature(&owner, id, now)).await
    }

    /// Creates a signature, checked and cleaned first.
    pub(crate) async fn create_signature(
        &self,
        input: SignatureInput,
    ) -> Result<ItemSave<Signature>> {
        self.write_signature(None, input).await
    }

    /// Saves listed signature `id`, checked and cleaned first.
    pub(crate) async fn save_signature(
        &self,
        id: i64,
        input: SignatureInput,
    ) -> Result<ItemSave<Signature>> {
        self.write_signature(Some(id), input).await
    }

    async fn write_signature(
        &self,
        id: Option<i64>,
        input: SignatureInput,
    ) -> Result<ItemSave<Signature>> {
        let checked = match blocking(move || check_signature(input)).await? {
            Ok(c) => c,
            Err(fields) => return Ok(Err(SaveProblem::Invalid(fields))),
        };
        let owner = self.owner.clone();
        let now = unix_now();
        let cleaned = checked.cleaned;
        let result = self
            .db()
            .call(move |s| match id {
                None => s.create_signature(&owner, &checked, now),
                Some(id) => s.save_signature(&owner, id, &checked, now),
            })
            .await?;
        Ok(result
            .map(|item| Saved { item, cleaned })
            .map_err(SaveProblem::Refused))
    }

    /// Moves listed signature `id` to Recently Removed (30 days).
    pub(crate) async fn remove_signature(&self, id: i64) -> Result<ItemChange<Signature>> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.remove_signature(&owner, id, now))
            .await
    }

    /// Puts signature `id`, removed in the last 30 days, back.
    pub(crate) async fn restore_signature(&self, id: i64) -> Result<ItemChange<Signature>> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.restore_signature(&owner, id, now))
            .await
    }

    /// Sets the two defaults of `account` (one this scope sees).
    pub(crate) async fn set_signature_defaults(
        &self,
        account: AccountId,
        new_messages: Option<i64>,
        replies: Option<i64>,
    ) -> Result<ItemChange<()>> {
        if !self.sees_account(account).await? {
            return Ok(Err(ItemRefusal::AccountNotFound));
        }
        let owner = self.owner.clone();
        self.db()
            .call(move |s| s.set_signature_defaults(&owner, account, new_messages, replies))
            .await
    }

    /// Turns the "-- " line above signatures on or off.
    pub(crate) async fn set_signature_dash_line(&self, on: bool) -> Result<()> {
        let owner = self.owner.clone();
        self.db()
            .call(move |s| s.set_signature_dash_line(&owner, on))
            .await
    }

    /// The owner's templates and the bytes their files take. A read.
    pub(crate) async fn template_list(&self) -> Result<TemplateList> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db().read(move |s| s.template_list(&owner, now)).await
    }

    /// The owner's template `id` (listed or removed in the last 30 days).
    pub(crate) async fn template(&self, id: i64) -> Result<Option<Template>> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db().read(move |s| s.template(&owner, id, now)).await
    }

    /// One file of the owner's template `id`, with its bytes.
    pub(crate) async fn template_file(
        &self,
        id: i64,
        file: i64,
    ) -> Result<Option<TemplateFileData>> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .read(move |s| s.template_file(&owner, id, file, now))
            .await
    }

    /// Creates a template, checked and cleaned first.
    pub(crate) async fn create_template(&self, input: TemplateInput) -> Result<ItemSave<Template>> {
        self.write_template(None, input).await
    }

    /// Saves listed template `id`, checked and cleaned first.
    pub(crate) async fn save_template(
        &self,
        id: i64,
        input: TemplateInput,
    ) -> Result<ItemSave<Template>> {
        self.write_template(Some(id), input).await
    }

    async fn write_template(
        &self,
        id: Option<i64>,
        input: TemplateInput,
    ) -> Result<ItemSave<Template>> {
        if let Some(account) = input.account {
            if !self.sees_account(account).await? {
                return Ok(Err(SaveProblem::Refused(ItemRefusal::AccountNotFound)));
            }
        }
        let owner = self.owner.clone();
        let kept = match id {
            None if !input.kept_files.is_empty() => {
                return Ok(Err(SaveProblem::Refused(ItemRefusal::FileNotFound(0))));
            }
            None => crate::signatures::KeptFiles::default(),
            Some(id) => {
                let ids = input.kept_files.clone();
                let o = owner.clone();
                match self
                    .db()
                    .read(move |s| s.template_kept(&o, id, &ids))
                    .await?
                {
                    Ok(k) => k,
                    Err(r) => return Ok(Err(SaveProblem::Refused(r))),
                }
            }
        };
        let checked = match blocking(move || check_template(input, &kept)).await? {
            Ok(c) => c,
            Err(fields) => return Ok(Err(SaveProblem::Invalid(fields))),
        };
        let now = unix_now();
        let cleaned = checked.cleaned;
        let result = self
            .db()
            .call(move |s| match id {
                None => s.create_template(&owner, &checked, now),
                Some(id) => s.save_template(&owner, id, &checked, now),
            })
            .await?;
        Ok(result
            .map(|item| Saved { item, cleaned })
            .map_err(SaveProblem::Refused))
    }

    /// Moves listed template `id` to Recently Removed, with its files.
    pub(crate) async fn remove_template(&self, id: i64) -> Result<ItemChange<Template>> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.remove_template(&owner, id, now))
            .await
    }

    /// Puts template `id`, removed in the last 30 days, back.
    pub(crate) async fn restore_template(&self, id: i64) -> Result<ItemChange<Template>> {
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.restore_template(&owner, id, now))
            .await
    }
}
