//! The pictures operations of an owner's scope ([`crate::pictures`]).
//!
//! - Every operation starts with the owner-scoped lookup of the message
//!   ([`Scope::message`]), so another owner's message (or one of an account
//!   the scope does not see) is "not found", exactly like a missing one.
//! - A picture is served only when it is in the message's list
//!   ([`list_pictures`]): an attachment index that is not a picture is "not
//!   found" here.
//! - Always Load From This Sender takes the address from the message itself,
//!   only when its sender is verified ([`verified_sender`]); the caller never
//!   names an address. Never in Junk.

use super::{blocking, contacts::unix_now, FrameMode, Loaded, Scope};
use crate::error::{Error, Result};
use crate::html::raster_type;
use crate::model::{FolderRole, MessageHtml, MessageId};
use crate::pictures::{
    list_pictures, picture_bytes, store_zip, unique_names, verified_sender, FrameOptions,
    PictureContent, PictureList, PictureState, PicturesArchive, SenderTrust, TrustedSender,
    MAX_ARCHIVE_BYTES, REFUSED_IN_JUNK,
};

/// What every picture operation starts from: the message's raw bytes, its
/// pictures and what is known of its sender.
struct Found {
    raw: Vec<u8>,
    list: PictureList,
}

impl Scope {
    async fn raw_message(&self, id: MessageId) -> Result<Vec<u8>> {
        Ok(match self.load_message(id).await? {
            Loaded::Cached(raw) | Loaded::Downloaded(raw, _) => raw,
        })
    }

    async fn found(&self, id: MessageId) -> Result<Found> {
        // The single owner-scoped lookup (also within a restricted scope).
        let summary = self.message(id).await?;
        let owner = self.owner.clone();
        let folder = summary.folder_id;
        let role = self
            .db()
            .read(move |s| s.folder(&owner, folder))
            .await?
            .and_then(|f| f.role);
        let in_junk = role == Some(FolderRole::Junk);
        let host = self
            .visible()
            .await?
            .into_iter()
            .find(|v| v.account == summary.account_id)
            .map(|v| v.host)
            .ok_or_else(|| super::message_not_found(id))?;
        // Only a Mailcow account's receiving server is known to put its own
        // verdict on top of every message, and only mail that came in went
        // through it: never Junk, nor Sent and Drafts or a message marked as a
        // draft (put there by a mail program, which could write any header).
        let mailcow = self
            .account(summary.account_id)
            .await?
            .config
            .made_for_mailcow;
        let may_verify = mailcow
            && !summary.flags.draft
            && !matches!(
                role,
                Some(FolderRole::Junk | FolderRole::Sent | FolderRole::Drafts)
            );
        let raw = self.raw_message(id).await?;
        let limits = self.inner().limits.html_limits();
        let (raw, pictures, verified) = blocking(move || {
            let pictures = list_pictures(
                &raw,
                limits.max_image_bytes,
                limits.max_images_total,
                limits.max_html_bytes,
            )?;
            let verified = if may_verify {
                verified_sender(&raw, &host)
            } else {
                None
            };
            Ok((raw, pictures, verified))
        })
        .await?;
        let trusted = match &verified {
            Some(address) => {
                let owner = self.owner.clone();
                let account = summary.account_id;
                let address = address.clone();
                self.db()
                    .read(move |s| s.image_sender(&owner, account, &address))
                    .await?
            }
            None => None,
        };
        let sender = SenderTrust {
            verified: verified.is_some(),
            can_always_load: verified.is_some() && !in_junk && trusted.is_none(),
            always_load: verified.is_some() && !in_junk && trusted.is_some(),
            trusted_id: trusted.map(|t| t.id),
            address: verified,
        };
        Ok(Found {
            raw,
            list: PictureList {
                message_id: id,
                pictures,
                in_junk,
                sender,
            },
        })
    }

    pub(crate) async fn message_pictures(&self, id: MessageId) -> Result<PictureList> {
        Ok(self.found(id).await?.list)
    }

    pub(crate) async fn fetch_picture(&self, id: MessageId, index: u32) -> Result<PictureContent> {
        let Found { raw, list } = self.found(id).await?;
        let picture =
            list.pictures
                .into_iter()
                .find(|p| p.index == index)
                .ok_or(Error::NotFound {
                    what: "picture",
                    id: i64::from(index),
                })?;
        let limit = self.inner().limits.max_attachment_download_size;
        let mut data = blocking(move || picture_bytes(&raw, &[index], limit, limit)).await?;
        let data = data.pop().unwrap_or_default();
        // The type from the bytes only, and only for what the list shows as
        // a picture.
        let content_type = match picture.state {
            PictureState::NotPicture | PictureState::Unreadable => None,
            _ => raster_type(&data),
        };
        Ok(PictureContent {
            index,
            filename: picture.filename,
            content_type,
            data,
        })
    }

    /// Every picture of message `id` for Save All, in message order, with
    /// unique safe names ([`unique_names`]): at most [`MAX_ARCHIVE_BYTES`]
    /// (and the attachment download limit) together.
    pub(crate) async fn picture_files(&self, id: MessageId) -> Result<Vec<PictureContent>> {
        let Found { raw, list } = self.found(id).await?;
        if list.pictures.is_empty() {
            return Err(Error::NotFound {
                what: "pictures",
                id: id.0,
            });
        }
        let total: u64 = list.pictures.iter().map(|p| p.size).sum();
        let limit = MAX_ARCHIVE_BYTES.min(self.inner().limits.max_attachment_download_size);
        if total > limit as u64 {
            return Err(Error::AttachmentTooLarge {
                size: total,
                limit: limit as u64,
            });
        }
        let indexes: Vec<u32> = list.pictures.iter().map(|p| p.index).collect();
        let filenames: Vec<String> = list.pictures.iter().map(|p| p.filename.clone()).collect();
        let viewable: Vec<bool> = list
            .pictures
            .iter()
            .map(|p| !matches!(p.state, PictureState::NotPicture | PictureState::Unreadable))
            .collect();
        // Names and bytes on the blocking pool, never on the request's thread.
        blocking(move || {
            let names = unique_names(filenames.iter().map(String::as_str));
            let bytes = picture_bytes(&raw, &indexes, limit, limit)?;
            Ok(indexes
                .into_iter()
                .zip(names)
                .zip(viewable)
                .zip(bytes)
                .map(|(((index, filename), viewable), data)| PictureContent {
                    index,
                    filename,
                    content_type: if viewable { raster_type(&data) } else { None },
                    data,
                })
                .collect())
        })
        .await
    }

    pub(crate) async fn pictures_archive(&self, id: MessageId) -> Result<PicturesArchive> {
        let files = self.picture_files(id).await?;
        let entries = u32::try_from(files.len()).unwrap_or(u32::MAX);
        let data = blocking(move || {
            store_zip(
                &files
                    .into_iter()
                    .map(|f| (f.filename, f.data))
                    .collect::<Vec<_>>(),
            )
        })
        .await?;
        Ok(PicturesArchive {
            filename: "pictures.zip".to_owned(),
            data,
            entries,
        })
    }

    pub(crate) async fn allow_sender_images(&self, id: MessageId) -> Result<TrustedSender> {
        let summary = self.message(id).await?;
        let found = self.found(id).await?;
        if found.list.in_junk {
            return Err(Error::Refused(REFUSED_IN_JUNK.into()));
        }
        let Some(address) = found.list.sender.address else {
            return Err(Error::Refused(
                "WeMailIt cannot confirm who sent this message, so images cannot always be \
                 loaded from this sender."
                    .into(),
            ));
        };
        let owner = self.owner.clone();
        let account = summary.account_id;
        let at = unix_now();
        self.db()
            .call(move |s| s.add_image_sender(&owner, account, &address, at))
            .await?
            .ok_or_else(|| super::message_not_found(id))
    }

    pub(crate) async fn trusted_senders(&self) -> Result<Vec<TrustedSender>> {
        let accounts: Vec<_> = self
            .visible()
            .await?
            .into_iter()
            .map(|v| v.account)
            .collect();
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.image_senders(&owner, &accounts))
            .await
    }

    pub(crate) async fn remove_trusted_sender(&self, sender: i64) -> Result<()> {
        let accounts: Vec<_> = self
            .visible()
            .await?
            .into_iter()
            .map(|v| v.account)
            .collect();
        let owner = self.owner.clone();
        let removed = self
            .db()
            .call(move |s| s.remove_image_sender(&owner, &accounts, sender))
            .await?;
        if removed {
            Ok(())
        } else {
            Err(Error::NotFound {
                what: "trusted sender",
                id: sender,
            })
        }
    }

    /// Message `id`'s frame (see [`FrameOptions`]): embedded pictures held
    /// back in Junk unless `inside`; with `large`, prepared again with the
    /// larger picture limits (never remembered); with `with_images`, the
    /// pictures of the owner's kept Load Images (never in Junk).
    pub(crate) async fn render_frame_html(
        &self,
        id: MessageId,
        options: FrameOptions,
    ) -> Result<MessageHtml> {
        // The single owner-scoped lookup (also within a restricted scope).
        let summary = self.message(id).await?;
        let junk = self.is_junk(summary.folder_id).await?;
        let held = junk && !options.inside;
        if options.large && !held {
            let remote: Vec<(String, Vec<u8>)> = if options.with_images && !junk {
                self.inner()
                    .kept_loads
                    .pictures(&self.owner, id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(address, bytes)| (address, bytes.as_ref().clone()))
                    .collect()
            } else {
                Vec::new()
            };
            let raw = self.raw_message(id).await?;
            let outcome = self
                .sanitise_now(raw, remote, Box::new(|_| {}), FrameMode::Large)
                .await?;
            return Ok(MessageHtml {
                message_id: id,
                outcome,
            });
        }
        // Never in Junk, also for pictures loaded before it was moved there.
        if options.with_images && !junk {
            if let Some(html) = self.kept_document(id) {
                return Ok(html);
            }
        }
        self.remembered_html(id, held).await
    }
}
