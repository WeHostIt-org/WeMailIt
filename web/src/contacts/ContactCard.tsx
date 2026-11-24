import { useEffect, useId, useRef, useState, type ReactNode } from "react";

import type { ContactCardWire, ContactWire } from "../api/types.ts";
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
  // Every book is read-only in this version; a shared one is read-only on the server too.
  const readOnlyWhy = sharedBook ? "Read Only" : "Read Only In This Version";
  const bookLine = [contact.bookName, accountEmail].filter(Boolean).join(" · ");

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
              <span className="tag c-tag">
                <Icon name="lock" size="sm" />
                {readOnlyWhy}
              </span>
            </p>
          </div>
        </header>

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
          firstEmail &&
          canMail && (
            <div className="c-card-acts">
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
            </div>
          )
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
