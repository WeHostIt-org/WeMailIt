//! Engine tests for pictures in the text of a message being written: saved
//! with the draft once and kept from it by index, sent in `multipart/related`,
//! and never with their location or camera details (against the fake IMAP
//! and SMTP servers).

use crate::compose::pictures::{KeptPicture, OutgoingPicture, PictureProblem};
use crate::compose::pictures_tests::phone_jpeg;
use crate::compose::Draft;
use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{DraftSaved, Engine, EngineLimits, Scope};
use crate::error::{Error, ErrorCode};
use crate::imap::fake::{FakeConfig, FakeServer};
use crate::imap::session::Connector;
use crate::model::{Account, EmailAddress};
use crate::secret::Secret;
use crate::smtp::client::SmtpConnector;
use crate::smtp::fake::{FakeSmtpConfig, FakeSmtpServer};
use crate::tls::TlsSource;

/// The fake server's Drafts folder.
const DRAFTS: &str = "Entw&APw-rfe";
const CID: &str = "aaaaaaaaaaaaaaaabbbbbbbbbbbbbbbb@wemailit";
const CID2: &str = "ccccccccccccccccdddddddddddddddd@wemailit";

struct Fixture {
    imap: FakeServer,
    smtp: FakeSmtpServer,
    engine: Scope,
    account: Account,
}

async fn setup() -> Fixture {
    let config = FakeConfig::default();
    let password = config.password.clone();
    let imap = FakeServer::start(config).await;
    let smtp = FakeSmtpServer::start(FakeSmtpConfig::default()).await;
    let engine = Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true),
        SmtpConnector::for_tests(TlsSource::Platform, true),
        EngineLimits::default(),
    );
    let mut config = AccountConfig::mailcow("Ada Lovelace", "ada@example.org", "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", smtp.port, TransportSecurity::None);
    let account = engine
        .add_account(config, Secret::from(password.as_str()))
        .await
        .unwrap();
    engine.sync_account(account.id).await.unwrap();
    Fixture {
        imap,
        smtp,
        engine,
        account,
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// Every part of a message, decoded, joined: so a detail in a base64 part is
/// found too.
fn decoded_parts(raw: &[u8]) -> Vec<u8> {
    let message = mail_parser::MessageParser::new().parse(raw).unwrap();
    let mut all = Vec::new();
    for part in message.attachments() {
        all.extend_from_slice(&part.decoded());
    }
    all
}

fn assert_clean(raw: &[u8]) {
    for secret in [&b"SECRET"[..], b"CameraMaker", b"xmpmeta"] {
        assert!(!contains(raw, secret));
        assert!(
            !contains(&decoded_parts(raw), secret),
            "{} is in the message",
            String::from_utf8_lossy(secret)
        );
    }
}

fn html(cids: &[&str]) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("<p>The harbour:</p>");
    for cid in cids {
        write!(out, "<img src=\"cid:{cid}\" alt=\"Harbour\">").unwrap();
    }
    out
}

fn draft(cids: &[&str]) -> Draft {
    Draft {
        to: vec![EmailAddress {
            name: None,
            address: "bob@example.org".into(),
        }],
        subject: "Harbour".into(),
        text: "The harbour:\n[Picture: Harbour]".into(),
        html: Some(html(cids)),
        ..Draft::default()
    }
}

fn gps_photo(cid: &str) -> OutgoingPicture {
    OutgoingPicture {
        content_id: cid.into(),
        filename: "IMG_4021.jpg".into(),
        data: phone_jpeg(6),
        keep_details: false,
    }
}

impl Fixture {
    fn drafts(&self) -> Vec<Vec<u8>> {
        self.imap.with(|s| {
            s.mailboxes
                .iter()
                .find(|m| m.name == DRAFTS)
                .map_or_else(Vec::new, |m| {
                    m.messages.iter().map(|x| x.raw.clone()).collect()
                })
        })
    }

    async fn save(&self, last: Option<&DraftSaved>, mut draft: Draft) -> crate::Result<DraftSaved> {
        draft.saved_copy = last.map(|l| l.message_id);
        self.engine
            .save_draft(
                self.account.id,
                last.map(|l| l.draft_id.clone()),
                draft,
                false,
            )
            .await
    }
}

/// A JPEG with GPS data put in the text is saved and sent without it: not in
/// the saved draft, not in the message that went out.
#[tokio::test]
async fn a_photo_with_gps_is_saved_and_sent_without_its_location() {
    let f = setup().await;
    let saved = f
        .save(
            None,
            Draft {
                pictures: vec![gps_photo(CID)],
                ..draft(&[CID])
            },
        )
        .await
        .unwrap();
    let copies = f.drafts();
    assert_eq!(copies.len(), 1);
    assert_clean(&copies[0]);
    assert!(String::from_utf8_lossy(&copies[0]).contains("multipart/related"));
    // The save names the picture by its index, with its Content-ID.
    let listed = saved
        .attachments
        .iter()
        .find(|a| a.content_id.as_deref() == Some(CID))
        .expect("the picture is listed");
    assert!(listed.inline);

    // Saving again keeps it from the saved copy: no bytes sent again.
    let again = f
        .save(
            Some(&saved),
            Draft {
                kept_pictures: vec![KeptPicture {
                    index: listed.index,
                    keep_details: false,
                }],
                ..draft(&[CID])
            },
        )
        .await
        .unwrap();
    let copies = f.drafts();
    assert_eq!(copies.len(), 1, "the old copy is replaced");
    assert_clean(&copies[0]);
    assert!(String::from_utf8_lossy(&copies[0]).contains(&format!("Content-ID: <{CID}>")));

    // Opened again, the draft lists it.
    let opened = f.engine.open_draft(again.message_id).await.unwrap();
    let kept = opened
        .attachments
        .iter()
        .find(|a| a.content_id.as_deref() == Some(CID))
        .expect("listed when opened");

    // Sent from the draft, with a second new picture.
    f.engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(again.message_id),
                saved_draft_id: Some(again.draft_id.clone()),
                kept_pictures: vec![KeptPicture {
                    index: kept.index,
                    keep_details: false,
                }],
                pictures: vec![gps_photo(CID2)],
                ..draft(&[CID, CID2])
            },
            None,
        )
        .await
        .unwrap();
    let sent = f.smtp.messages();
    assert_eq!(sent.len(), 1);
    let raw = &sent[0].data;
    assert_clean(raw);
    let text = String::from_utf8_lossy(raw);
    assert!(text.contains("multipart/related"));
    assert!(text.contains(&format!("Content-ID: <{CID}>")));
    assert!(text.contains(&format!("Content-ID: <{CID2}>")));
}

/// The person unticked the removal: the picture goes as it is.
#[tokio::test]
async fn details_are_kept_only_when_asked() {
    let f = setup().await;
    f.engine
        .send_message(
            f.account.id,
            Draft {
                pictures: vec![OutgoingPicture {
                    keep_details: true,
                    ..gps_photo(CID)
                }],
                ..draft(&[CID])
            },
            None,
        )
        .await
        .unwrap();
    let raw = &f.smtp.messages()[0].data;
    assert!(contains(&decoded_parts(raw), b"SECRET-HOME"));
}

/// A picture that cannot go in the text refuses the save or send, and
/// nothing is saved, sent or removed.
#[tokio::test]
async fn a_refused_picture_saves_and_sends_nothing() {
    let f = setup().await;
    let heic = OutgoingPicture {
        data: b"\0\0\0\x18ftypheic\0\0\0\0mif1heic".to_vec(),
        ..gps_photo(CID)
    };
    let err = f
        .save(
            None,
            Draft {
                pictures: vec![heic.clone()],
                ..draft(&[CID])
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        err,
        Error::PictureRefused {
            kept: false,
            place: 0,
            problem: PictureProblem::NotPicture
        }
    );
    let mail = f.engine.client_error(&err);
    assert_eq!(mail.code, ErrorCode::InvalidInput);
    assert_eq!(mail.field, Some(crate::error::PICTURES_FIELD));
    assert_eq!(mail.picture, Some((false, 0, PictureProblem::NotPicture)));
    assert_eq!(f.drafts().len(), 0);

    let cut = phone_jpeg(6);
    let err = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                pictures: vec![OutgoingPicture {
                    data: cut[..cut.len() - 20].to_vec(),
                    ..gps_photo(CID)
                }],
                ..draft(&[CID])
            },
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        Error::PictureRefused {
            problem: PictureProblem::DetailsNotRemoved,
            ..
        }
    ));
    assert_eq!(f.smtp.messages().len(), 0);

    // With a saved copy: a refused save and a refused send leave it as it was.
    let saved = f
        .save(
            None,
            Draft {
                pictures: vec![gps_photo(CID)],
                ..draft(&[CID])
            },
        )
        .await
        .unwrap();
    let before = f.drafts();
    assert_eq!(before.len(), 1);
    f.save(
        Some(&saved),
        Draft {
            pictures: vec![heic.clone()],
            ..draft(&[CID])
        },
    )
    .await
    .unwrap_err();
    f.engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(saved.message_id),
                saved_draft_id: Some(saved.draft_id.clone()),
                pictures: vec![heic],
                ..draft(&[CID])
            },
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(
        f.drafts(),
        before,
        "the saved copy is still there, unchanged"
    );
    assert_eq!(f.smtp.messages().len(), 0);
}

/// The text shows a picture of WeMailIt's own and the request carries it
/// neither with its bytes nor from the saved copy: nothing is saved or sent,
/// so the only copy that holds it is never replaced.
#[tokio::test]
async fn a_picture_the_request_does_not_carry_is_never_lost() {
    let f = setup().await;
    let saved = f
        .save(
            None,
            Draft {
                pictures: vec![gps_photo(CID)],
                ..draft(&[CID])
            },
        )
        .await
        .unwrap();
    let before = f.drafts();
    let err = f.save(Some(&saved), draft(&[CID])).await.unwrap_err();
    assert_eq!(
        err,
        Error::PictureRefused {
            kept: false,
            place: 0,
            problem: PictureProblem::Missing
        }
    );
    let mail = f.engine.client_error(&err);
    assert_eq!(mail.code, ErrorCode::InvalidInput);
    assert_eq!(mail.field, Some(crate::error::PICTURES_FIELD));
    // One of two carried is not enough either.
    f.save(
        Some(&saved),
        Draft {
            pictures: vec![gps_photo(CID2)],
            ..draft(&[CID, CID2])
        },
    )
    .await
    .unwrap_err();
    let err = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                saved_copy: Some(saved.message_id),
                saved_draft_id: Some(saved.draft_id.clone()),
                ..draft(&[CID])
            },
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        Error::PictureRefused {
            problem: PictureProblem::Missing,
            ..
        }
    ));
    assert_eq!(f.drafts(), before);
    assert_eq!(f.smtp.messages().len(), 0);
}

/// A kept picture the saved copy does not have (an index of a file, or out
/// of range) is refused like a missing file; kept pictures need a saved copy.
#[tokio::test]
async fn kept_pictures_come_only_from_the_saved_copy() {
    let f = setup().await;
    let saved = f
        .save(
            None,
            Draft {
                attachments: vec![crate::compose::OutgoingAttachment {
                    filename: "a.bin".into(),
                    content_type: "application/octet-stream".into(),
                    data: b"file".to_vec(),
                }],
                ..draft(&[])
            },
        )
        .await
        .unwrap();
    for index in [0, 7] {
        let err = f
            .save(
                Some(&saved),
                Draft {
                    kept_pictures: vec![KeptPicture {
                        index,
                        keep_details: false,
                    }],
                    ..draft(&[CID])
                },
            )
            .await
            .unwrap_err();
        assert_eq!(
            err,
            Error::PictureRefused {
                kept: true,
                place: 0,
                problem: PictureProblem::NotFound
            },
            "index {index}"
        );
    }
    let err = f
        .save(
            None,
            Draft {
                kept_pictures: vec![KeptPicture::default()],
                ..draft(&[CID])
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidDraft { .. } | Error::DraftNotSaved { .. }
    ));
    assert_eq!(f.drafts().len(), 1);
}
