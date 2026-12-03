import { useEffect, useId, useRef, useState, type ReactNode } from "react";

import type { ContactCardWire, ContactListEntryWire, ContactWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { Sheet } from "../ui/Sheet.tsx";
import {
  addressLines,
  birthdayText,
  dialable,
  labelText,
  mapsProvider,
  mapsUrl,
  plural,
  unknownExamples,
  safePhoto,
  safeWebsite,
} from "./contactsModel.ts";
import { MoreMenu, type MoreItem } from "./MoreMenu.tsx";
import { initialsOf } from "./names.ts";

export interface Recipient {
  name?: string;
  address: string;
}

interface ContactCardProps {
  contact: ContactWire;
  phone: boolean;
  /**
   * Numbers and addresses may be handed to the phone (`tel:`, `sms:`, maps). Not on a
   * computer, where such links open whatever program claims them, or nothing.
   */
  handOff?: boolean;
  /** The account the address book belongs to (named under the name). */
  accountEmail?: string;
  /** The address book is read-only on the server too (shared with you). */
  sharedBook?: boolean;
  /** New Message is possible (a mail account to send from). */
  canMail: boolean;
  onNewMessage: (to: Recipient[]) => void;
  onCopy: (text: string, what: string) => void;
  /** The phone's Back (the card is a page of its own there). */
  onBack?: (() => void) | undefined;
  /** Round two: changing the card. Left out, the card offers no changes. */
  actions?: CardActions | undefined;
  /** The lists the contact is in. Left out, no Lists section. */
  lists?: CardLists | undefined;
}

/** What the card offers beyond reading it (round two). */
export interface CardActions {
  /** Why Edit, Delete and Copy To My Contacts are not possible now ("Needs A Connection"). */
  blocked: string | null;
  onEdit: () => void;
  onDelete: () => void;
  /** A read-only card: a copy in one of your own address books. Null: no book to copy to. */
  onCopyToMine: (() => void) | null;
  copyBusy: boolean;
  onExport: () => void;
  /** Add To List… (B6); null: not offered (a read-only book). */
  onAddToList?: (() => void) | null;
  /** Merge With… (round five); null: not offered. */
  onMergeWith?: (() => void) | null;
  /**
   * The small "Possible Duplicate" line (decision 10): who it may be the same person as,
   * and Merge… (or Copy Details…). Null: none known.
   */
  duplicate?: { text: string; action: string; onAct: () => void } | null;
}

/** The card's Lists section (B6): the lists of its book the contact is in. */
export interface CardLists {
  /** null while loading. */
  entries: ContactListEntryWire[] | null;
  error: string | null;
  onOpen: (listId: string) => void;
  /** Remove From This List; null: not offered (a read-only book). */
  onRemove: ((entry: ContactListEntryWire) => void) | null;
  busy: boolean;
  blocked: string | null;
}

/** Why WeMailIt does not change a card whose book is writable. */
function notEditableText(why: string | null | undefined): string {
  switch (why) {
    case "old_version":
      return "This card is in an old vCard format (2.1) that WeMailIt cannot change safely. Change it in SOGo, or use Copy To My Contacts.";
    case "undecodable":
      return "Some of this card's text is in an encoding WeMailIt cannot change safely. Change it in SOGo.";
    case "unreadable":
      return "WeMailIt cannot read this card, so it cannot change it. Change it in SOGo.";
    case "no_version":
      return "WeMailIt does not know this card's version on the server yet. Sync contacts, then try again.";
    case "not_kept":
      return "Saved on the mail server. WeMailIt shows it in the list, and lets you change it, after the next sync.";
    case "too_large":
      return "This card has more lines than WeMailIt changes safely. Change it in SOGo.";
    default:
      return "WeMailIt cannot change this card safely. Change it in SOGo.";
  }
}

/** The round picture: the card's photo when it is a safe picture, else initials. */
export function ContactPicture({
  name,
  photo,
  size,
}: {
  name: string;
  photo?: string | null | undefined;
  size: "md" | "lg" | "xl";
}) {
  const src = safePhoto(photo);
  const cls = `avatar c-avatar c-avatar--${size}`;
  if (src) return <img className={cls} src={src} alt="" decoding="async" />;
  return (
    <span className={cls} aria-hidden="true">
      {initialsOf(name)}
    </span>
  );
}

function CopyButton({
  value,
  what,
  onCopy,
}: {
  value: string;
  what: string;
  onCopy: (text: string, what: string) => void;
}) {
  return (
    <button
      type="button"
      className="icon-btn c-copy"
      aria-label={`Copy ${what}`}
      title={`Copy ${what}`}
      onClick={() => {
        onCopy(value, what);
      }}
    >
      <Icon name="copy" size="sm" />
    </button>
  );
}

type OpenSheet = { kind: "phone"; index: number } | { kind: "address"; index: number } | null;

/** One contact, read-only (view 1's card; view 7 on a phone). Text only, never HTML. */
export function ContactCard({
  contact,
  phone,
  handOff = false,
  accountEmail = "",
  sharedBook = false,
  canMail,
  onNewMessage,
  onCopy,
  onBack,
  actions,
  lists,
}: ContactCardProps) {
  const headingId = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const [showKept, setShowKept] = useState(false);
  const [sheet, setSheet] = useState<OpenSheet>(null);
  const card = contact.card ?? null;
  const name =
    contact.summary.name ||
    card?.formattedName ||
    contact.summary.company ||
    contact.summary.email ||
    "No Name";
  const mailTo = (address: string) => {
    onNewMessage([{ name, address }]);
  };
  // A card with only a company is named by it: the company is not said twice.
  const company = (card?.company ?? contact.summary.company).trim();
  const sub = [card?.title ?? "", company !== name.trim() ? company : ""]
    .filter(Boolean)
    .join(" · ");
  // A shared book is read-only on the server; a card of your own may still be one WeMailIt
  // cannot change safely (vCard 2.1, an encoding it does not write). Without `actions`
  // (round one's window) nothing is changed at all.
  const editable = !!actions && contact.editable === true && !sharedBook;
  // Saved on the mail server but not kept here yet: shown as written until the next sync.
  const notKept = contact.notEditable === "not_kept";
  const readOnlyWhy = sharedBook
    ? "Read Only"
    : !actions
      ? "Read Only In This Version"
      : editable
        ? null
        : notKept
          ? "Not Synced Yet"
          : "Read Only In WeMailIt";
  const bookLine = [contact.bookName, accountEmail].filter(Boolean).join(" · ");
  const firstAddress = card?.emails[0]?.address ?? contact.summary.email ?? null;
  const menuItems: MoreItem[] = actions
    ? [
        ...(firstAddress
          ? [
              {
                icon: "copy" as const,
                label: "Copy Email Address",
                onSelect: () => {
                  onCopy(firstAddress, "Email Address");
                },
              },
            ]
          : []),
        ...(actions.onAddToList && !notKept
          ? [
              {
                icon: "list" as const,
                label: "Add To List…",
                disabled: actions.blocked,
                onSelect: actions.onAddToList,
              },
            ]
          : []),
        ...(actions.onMergeWith && !notKept
          ? [
              {
                icon: "merge" as const,
                label: "Merge With…",
                disabled: actions.blocked,
                onSelect: actions.onMergeWith,
              },
            ]
          : []),
        // A contact not kept here yet has nothing stored to export.
        ...(notKept
          ? []
          : [
              {
                icon: "download" as const,
                label: "Export As vCard File…",
                onSelect: actions.onExport,
              },
            ]),
        ...(editable
          ? [
              {
                icon: "trash" as const,
                label: "Delete Contact…",
                danger: true,
                separated: true,
                disabled: actions.blocked,
                onSelect: actions.onDelete,
              },
            ]
          : []),
      ]
    : [];

  // On a phone the card is a page of its own: the focus starts at its heading.
  const shownId = contact.summary.id;
  useEffect(() => {
    if (phone) heading.current?.focus();
  }, [phone, shownId]);
  const firstEmail = card?.emails[0]?.address ?? contact.summary.email ?? null;
  const firstDial = card?.phones.map((p) => dialable(p.dial)).find((d) => d !== null) ?? null;

  return (
    <article className={phone ? "c-card c-card--phone" : "c-card"} aria-labelledby={headingId}>
      {phone && onBack && (
        <header className="appbar">
          <button type="button" className="icon-btn tap" aria-label="Back" onClick={onBack}>
            <Icon name="chevronLeft" size="lg" />
          </button>
          <span className="spacer" />
          {editable && (
            <button
              type="button"
              className="icon-btn tap"
              aria-label="Edit"
              title={actions.blocked ?? "Edit"}
              aria-disabled={actions.blocked ? true : undefined}
              onClick={() => {
                if (!actions.blocked) actions.onEdit();
              }}
            >
              <Icon name="pen" size="lg" />
            </button>
          )}
          {actions && <MoreMenu label="More Contact Actions" items={menuItems} phone />}
        </header>
      )}
      <div className="c-card-scroll">
        <header className="c-card-head">
          <ContactPicture name={name} photo={card?.photo} size="xl" />
          <div className="c-card-id">
            <h2 id={headingId} ref={heading} className="c-card-name" tabIndex={-1}>
              {name}
            </h2>
            {sub && <p className="c-card-sub">{sub}</p>}
            <p className="c-card-book">
              <Icon name="contacts" size="sm" />
              <span>{bookLine}</span>
              {readOnlyWhy && (
                <span className="tag c-tag">
                  <Icon name="lock" size="sm" />
                  {readOnlyWhy}
                </span>
              )}
            </p>
          </div>
        </header>
        {actions && !sharedBook && !editable && card && (
          <p className="c-note" role="note">
            <Icon name="info" size="sm" />
            <span>{notEditableText(contact.notEditable)}</span>
          </p>
        )}
        {actions?.duplicate && (
          <p className="c-note c-dup-hint" role="note">
            <Icon name="merge" size="sm" />
            <span>{actions.duplicate.text}</span>
            <button
              type="button"
              className="link-btn"
              disabled={!!actions.blocked}
              title={actions.blocked ?? undefined}
              onClick={actions.duplicate.onAct}
            >
              {actions.duplicate.action}
            </button>
          </p>
        )}

        {phone ? (
          <div className="c-phone-acts">
            {firstEmail && canMail && (
              <button
                type="button"
                className="c-phone-act"
                onClick={() => {
                  mailTo(firstEmail);
                }}
              >
                <span className="c-ring">
                  <Icon name="mail" size="lg" />
                </span>
                Email
              </button>
            )}
            {firstDial && handOff && (
              <a className="c-phone-act" href={`tel:${firstDial}`}>
                <span className="c-ring">
                  <Icon name="phone" size="lg" />
                </span>
                Call
              </a>
            )}
            {firstDial && handOff && (
              <a className="c-phone-act" href={`sms:${firstDial}`}>
                <span className="c-ring">
                  <Icon name="send" size="lg" />
                </span>
                Text
              </a>
            )}
          </div>
        ) : (
          ((firstEmail && canMail) || actions) && (
            <div className="c-card-acts">
              {firstEmail && canMail && (
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => {
                    mailTo(firstEmail);
                  }}
                >
                  <Icon name="mail" size="sm" />
                  New Message
                </button>
              )}
              {actions && editable && (
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={!!actions.blocked}
                  title={actions.blocked ?? "Edit (Enter)"}
                  onClick={actions.onEdit}
                >
                  <Icon name="pen" size="sm" />
                  Edit
                </button>
              )}
              {actions && sharedBook && actions.onCopyToMine && (
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={!!actions.blocked || actions.copyBusy}
                  title={actions.blocked ?? undefined}
                  onClick={actions.onCopyToMine}
                >
                  <Icon name={actions.copyBusy ? "loader" : "copy"} size="sm" />
                  Copy To My Contacts
                </button>
              )}
              {actions && <MoreMenu label="More Contact Actions" items={menuItems} phone={false} />}
            </div>
          )
        )}
        {phone && actions && sharedBook && actions.onCopyToMine && (
          <div className="c-card-acts c-card-acts--phone">
            <button
              type="button"
              className="btn btn-secondary c-block"
              disabled={!!actions.blocked || actions.copyBusy}
              title={actions.blocked ?? undefined}
              onClick={actions.onCopyToMine}
            >
              <Icon name={actions.copyBusy ? "loader" : "copy"} size="sm" />
              Copy To My Contacts
            </button>
            {actions.blocked && <p className="help">{actions.blocked}</p>}
          </div>
        )}

        {card ? (
          <CardFields
            card={card}
            phone={phone}
            canMail={canMail}
            onMail={mailTo}
            onCopy={onCopy}
            onSheet={setSheet}
          />
        ) : (
          <p className="c-note" role="note">
            <Icon name="info" size="sm" />
            <span>
              WeMailIt cannot read this card. It stays on the server exactly as it is; open it in
              SOGo to see it.
            </span>
          </p>
        )}

        {lists && <ListsSection lists={lists} name={name} />}

        {card && card.unknownCount > 0 && (
          <div className="c-kept" role="note">
            <Icon name="info" size="sm" />
            <span>
              {plural(card.unknownCount, "more field", "more fields")} that WeMailIt cannot show
              {card.unknown.length > 0
                ? ` (for example ${unknownExamples(card.unknown)})`
                : ""}. {card.unknownCount === 1 ? "It stays" : "They stay"} unchanged on the server.
            </span>
            {card.unknown.length > 3 && (
              <button
                type="button"
                className="link-btn"
                aria-expanded={showKept}
                onClick={() => {
                  setShowKept((s) => !s);
                }}
              >
                {showKept ? "Hide Them" : "Show What They Are"}
              </button>
            )}
            {showKept && (
              <ul className="c-kept-list" aria-label="Fields WeMailIt Cannot Show">
                {card.unknown.map((k, i) => (
                  <li key={i}>{k}</li>
                ))}
              </ul>
            )}
          </div>
        )}
      </div>

      {sheet?.kind === "phone" && card?.phones[sheet.index] && (
        <PhoneSheet
          number={card.phones[sheet.index]?.text ?? ""}
          dial={handOff ? dialable(card.phones[sheet.index]?.dial) : null}
          onCopy={onCopy}
          onClose={() => {
            setSheet(null);
          }}
        />
      )}
      {sheet?.kind === "address" && card?.addresses[sheet.index] && (
        <AddressSheet
          lines={addressLines(card.addresses[sheet.index] ?? emptyAddress)}
          maps={handOff}
          onCopy={onCopy}
          onClose={() => {
            setSheet(null);
          }}
        />
      )}
    </article>
  );
}

/** "In Team and Board": the lists of the book the contact is in, each with Remove. */
function ListsSection({ lists, name }: { lists: CardLists; name: string }) {
  const id = useId();
  const mine = (lists.entries ?? []).filter((e) => e.memberKey !== null);
  const root = useRef<HTMLElement | null>(null);
  /** After Remove: the list taken out and its place, so the focus goes to the next one. */
  const removing = useRef<{ listId: string; at: number } | null>(null);
  const [removedAny, setRemovedAny] = useState(false);
  const mineIds = mine.map((e) => e.list.id).join("\n");
  useEffect(() => {
    const r = removing.current;
    if (!r || mineIds.split("\n").includes(r.listId)) return;
    removing.current = null;
    const buttons = Array.from(
      root.current?.querySelectorAll<HTMLElement>("[data-list-remove]") ?? [],
    );
    const next = buttons[Math.min(r.at, buttons.length - 1)];
    if (next) next.focus();
    else root.current?.querySelector<HTMLElement>("h3")?.focus();
  }, [mineIds]);
  if (lists.entries !== null && mine.length === 0 && !lists.error && !removedAny) return null;
  const whyOff =
    lists.onRemove && lists.blocked !== null
      ? lists.blocked === "Needs A Connection"
        ? "Removing from a list needs a connection to the mail server."
        : lists.blocked
      : null;
  const names = mine.map((e) => e.list.name || "No Name");
  const sentence =
    names.length <= 1
      ? `In ${names[0] ?? ""}.`
      : `In ${names.slice(0, -1).join(", ")} and ${names[names.length - 1] ?? ""}.`;
  return (
    <section className="c-sec" aria-labelledby={id} ref={root}>
      <h3 className="c-sec-head" id={id} tabIndex={-1}>
        Lists
      </h3>
      {lists.entries !== null && mine.length === 0 && !lists.error && (
        <p className="c-help">Not in any list of this address book now.</p>
      )}
      {lists.entries === null && !lists.error && (
        <p className="c-help" role="status">
          Loading The Lists…
        </p>
      )}
      {lists.error && (
        <p className="c-help" role="alert">
          {lists.error}
        </p>
      )}
      {mine.length > 0 && (
        <>
          <p className="c-lists-line">{sentence}</p>
          <ul className="c-members" aria-label={`Lists ${name} Is In`}>
            {mine.map((e, at) => {
              const listName = e.list.name || "No Name";
              return (
                <li key={e.list.id} className="c-member">
                  <span className="avatar c-avatar c-list-avatar c-member-pic" aria-hidden="true">
                    <Icon name="list" size="sm" />
                  </span>
                  <button
                    type="button"
                    className="link-btn c-member-main"
                    onClick={() => {
                      lists.onOpen(e.list.id);
                    }}
                  >
                    <span className="c-member-name">{listName}</span>
                    <span className="c-member-sub">
                      {plural(e.list.members, "Member", "Members")}
                    </span>
                  </button>
                  {lists.onRemove ? (
                    <button
                      type="button"
                      className="btn btn-ghost c-member-remove"
                      data-list-remove=""
                      disabled={lists.busy || lists.blocked !== null}
                      aria-describedby={whyOff ? `${id}-why` : undefined}
                      aria-label={`Remove ${name} From ${listName}`}
                      onClick={() => {
                        removing.current = { listId: e.list.id, at };
                        setRemovedAny(true);
                        lists.onRemove?.(e);
                      }}
                    >
                      Remove
                    </button>
                  ) : (
                    <span />
                  )}
                </li>
              );
            })}
          </ul>
          {whyOff && (
            <p className="c-help" id={`${id}-why`}>
              {whyOff}
            </p>
          )}
        </>
      )}
    </section>
  );
}

const emptyAddress = {
  label: { kind: "other" },
  street: "",
  locality: "",
  region: "",
  code: "",
  country: "",
};

function CardFields({
  card,
  phone,
  canMail,
  onMail,
  onCopy,
  onSheet,
}: {
  card: ContactCardWire;
  phone: boolean;
  canMail: boolean;
  onMail: (address: string) => void;
  onCopy: (text: string, what: string) => void;
  onSheet: (sheet: OpenSheet) => void;
}) {
  const websites = card.websites.map(safeWebsite).filter((w): w is string => w !== null);
  const birthday = birthdayText(card.birthday);
  const more = birthday !== "" || websites.length > 0 || card.nickname !== "" || card.note !== "";
  return (
    <>
      {card.emails.length > 0 && (
        <Section title="Email">
          {card.emails.map((e, i) => (
            <Row key={i} label={labelText(e.label)}>
              {canMail ? (
                <button
                  type="button"
                  className="link-btn c-val"
                  title={`New Message To ${e.address}`}
                  onClick={() => {
                    onMail(e.address);
                  }}
                >
                  {e.address}
                </button>
              ) : (
                <span className="c-val">{e.address}</span>
              )}
              {i === 0 && card.emails.length > 1 && canMail && !phone && (
                <span className="tag tag-cyan">Used For New Message</span>
              )}
              <CopyButton value={e.address} what="Email Address" onCopy={onCopy} />
            </Row>
          ))}
        </Section>
      )}
      {card.phones.length > 0 && (
        <Section title="Phone">
          {card.phones.map((p, i) => (
            <Row key={i} label={labelText(p.label)}>
              {phone ? (
                <button
                  type="button"
                  className="link-btn c-val"
                  aria-haspopup="dialog"
                  onClick={() => {
                    onSheet({ kind: "phone", index: i });
                  }}
                >
                  {p.text}
                </button>
              ) : (
                <span className="c-val">{p.text}</span>
              )}
              <CopyButton value={p.text} what="Phone Number" onCopy={onCopy} />
            </Row>
          ))}
        </Section>
      )}
      {card.addresses.length > 0 && (
        <Section title="Postal Address">
          {card.addresses.map((a, i) => {
            const lines = addressLines(a);
            if (lines.length === 0) return null;
            return (
              <Row key={i} label={labelText(a.label)}>
                {phone ? (
                  <button
                    type="button"
                    className="link-btn c-val c-multi"
                    aria-haspopup="dialog"
                    aria-label={`${lines.join(", ")}: Address Options`}
                    onClick={() => {
                      onSheet({ kind: "address", index: i });
                    }}
                  >
                    {lines.join("\n")}
                  </button>
                ) : (
                  <span className="c-val c-multi">{lines.join("\n")}</span>
                )}
                <CopyButton value={lines.join(", ")} what="Address" onCopy={onCopy} />
              </Row>
            );
          })}
        </Section>
      )}
      {more && (
        <Section title="More">
          {birthday !== "" && (
            <Row label="Birthday">
              <span className="c-val">{birthday}</span>
            </Row>
          )}
          {websites.map((w, i) => (
            <Row key={`w${String(i)}`} label="Website">
              <a
                className="link-btn c-val"
                href={w}
                target="_blank"
                rel="noopener noreferrer nofollow"
              >
                {w}
                <Icon name="external" size="sm" />
              </a>
            </Row>
          ))}
          {card.nickname !== "" && (
            <Row label="Nickname">
              <span className="c-val">{card.nickname}</span>
            </Row>
          )}
          {card.note !== "" && (
            <Row label="Notes">
              <span className="c-val c-multi">{card.note}</span>
            </Row>
          )}
        </Section>
      )}
    </>
  );
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  const id = useId();
  return (
    <section className="c-sec" aria-labelledby={id}>
      <h3 className="c-sec-head" id={id}>
        {title}
      </h3>
      <dl className="c-kv">{children}</dl>
    </section>
  );
}

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="c-kv-row">
      <dt>{label}</dt>
      <dd>{children}</dd>
    </div>
  );
}

/** Tapping a phone number (view 7): Call, Send Text Message, Copy Number. */
function PhoneSheet({
  number,
  dial,
  onCopy,
  onClose,
}: {
  number: string;
  dial: string | null;
  onCopy: (text: string, what: string) => void;
  onClose: () => void;
}) {
  return (
    <Sheet title={number} onClose={onClose}>
      <div className="sheet-list">
        {dial && (
          <a className="sheet-item" href={`tel:${dial}`} onClick={onClose}>
            <Icon name="phone" size="lg" />
            <span className="sheet-item__label">Call</span>
          </a>
        )}
        {dial && (
          <a className="sheet-item" href={`sms:${dial}`} onClick={onClose}>
            <Icon name="send" size="lg" />
            <span className="sheet-item__label">Send Text Message</span>
          </a>
        )}
        <button
          type="button"
          className="sheet-item"
          onClick={() => {
            onCopy(number, "Phone Number");
            onClose();
          }}
        >
          <Icon name="copy" size="lg" />
          <span className="sheet-item__label">Copy Number</span>
        </button>
      </div>
    </Sheet>
  );
}

/** Tapping an address (view 7): Copy Address, Open In Maps. */
function AddressSheet({
  lines,
  maps,
  onCopy,
  onClose,
}: {
  lines: string[];
  maps: boolean;
  onCopy: (text: string, what: string) => void;
  onClose: () => void;
}) {
  return (
    <Sheet title="Postal Address" subtitle={lines.join(", ")} onClose={onClose}>
      <div className="sheet-list">
        <button
          type="button"
          className="sheet-item"
          onClick={() => {
            onCopy(lines.join(", "), "Address");
            onClose();
          }}
        >
          <Icon name="copy" size="lg" />
          <span className="sheet-item__label">Copy Address</span>
        </button>
        {maps && (
          <a
            className="sheet-item"
            href={mapsUrl(lines, navigator.userAgent)}
            target="_blank"
            rel="noopener noreferrer nofollow"
            onClick={onClose}
          >
            <Icon name="external" size="lg" />
            <span className="sheet-item__label">Open In Maps</span>
            <span className="c-hint">{mapsProvider(navigator.userAgent)}</span>
          </a>
        )}
      </div>
    </Sheet>
  );
}
