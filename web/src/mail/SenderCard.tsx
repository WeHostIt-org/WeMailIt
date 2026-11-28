// The sender of an open message: name and address always together, the sender card
// (New Message, Open Contact, Copy Address) and the look-alike warning. Every name here
// is someone else's text: shown as text only, without the characters that show nothing,
// and isolated (`<bdi>`) so a right-to-left name cannot reorder the address beside it.

import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";

import { useCompose } from "../compose/composeApi.ts";
import { AddToContactsDialog } from "../contacts/ContactDialogs.tsx";
import type { BookChoice } from "../contacts/ContactEditor.tsx";
import { fieldsFromSender, splitName } from "../contacts/contactEdit.ts";
import { bookForAccount } from "../contacts/contactsModel.ts";
import { useContactsClient, useContactsNav } from "../contacts/contactsClient.ts";
import {
  initialsOf,
  type LookAlike,
  lookAlikeText,
  type SenderFacts,
  type SenderLabel,
} from "../contacts/names.ts";
import { Icon } from "../ui/Icon.tsx";
import { forgetSenderFacts, senderRecipient, shownName } from "./senderFacts.ts";

/** The note after Add To Contacts goes after this long. */
const NOTE_MS = 6000;

/** Add To Contacts: the books of your own (by account), once read. */
interface Adding {
  choices: BookChoice[] | null;
  bookId: string | null;
  busy: boolean;
  error: string | null;
  /** Why Save In starts where it does. */
  bookNote: string | null;
}

interface SenderProps {
  address: string;
  /** The name the message gives, or null. */
  given: string | null;
  facts: SenderFacts | null;
  label: SenderLabel;
  /** The account the message came to: Add To Contacts starts with its own address book. */
  accountId?: string | null;
}

/** "Address copied." said again each time (a live region repeats only changed text). */
function again(was: string, text: string): string {
  return was === text ? `${text}\u00a0` : text;
}

/** The sender's name as a button that opens the sender card, the address beside it. */
export function SenderLine({ address, given, facts, label, accountId = null }: SenderProps) {
  const [open, setOpen] = useState(false);
  const [copied, setCopied] = useState("");
  const button = useRef<HTMLButtonElement>(null);
  const card = useRef<HTMLDivElement>(null);
  const compose = useCompose();
  const nav = useContactsNav();
  const contacts = useContactsClient();
  const [adding, setAdding] = useState<Adding | null>(null);
  const [note, setNote] = useState<{ text: string; n: number } | null>(null);
  const titleId = useId();
  const cardId = useId();
  const saved = facts?.saved ?? null;
  const savedId = saved?.contactId ?? null;
  const givenShown = shownName(given);
  // The name on the line: your saved name, else the one the sender gives (the address
  // is always beside it, and the warning mark when it is not to be trusted).
  const lineName = label.saved ? label.text : (givenShown ?? address);
  // The card's title: never a name that warns; then the real address.
  const cardTitle = label.saved ? label.text : label.warning ? address : (givenShown ?? address);

  const close = (focus: boolean) => {
    setOpen(false);
    if (focus) button.current?.focus();
  };

  useEffect(() => {
    if (!open) return;
    card.current?.querySelector<HTMLElement>("[data-autofocus]")?.focus();
    const outside = (e: PointerEvent) => {
      const t = e.target;
      if (t instanceof Node && !card.current?.contains(t) && !button.current?.contains(t))
        setOpen(false);
    };
    document.addEventListener("pointerdown", outside);
    return () => {
      document.removeEventListener("pointerdown", outside);
    };
  }, [open]);

  const copy = () => {
    const done = (text: string) => {
      setCopied((was) => again(was, text));
    };
    let writing: Promise<void>;
    try {
      writing = navigator.clipboard.writeText(address);
    } catch {
      done("This browser cannot copy here. Select the address and copy it.");
      return;
    }
    writing.then(
      () => {
        done("Address copied.");
      },
      () => {
        done("The address could not be copied.");
      },
    );
  };

  useEffect(() => {
    if (!note) return;
    const t = window.setTimeout(() => {
      setNote((x) => (x?.n === note.n ? null : x));
    }, NOTE_MS);
    return () => {
      window.clearTimeout(t);
    };
  }, [note]);

  const startAdding = () => {
    if (!contacts) return;
    close(false);
    setAdding({ choices: null, bookId: null, busy: false, error: null, bookNote: null });
    Promise.all([
      contacts.addressBooks({ byItself: true }),
      contacts.accounts({ byItself: true }).catch(() => []),
    ]).then(
      ([view, accounts]) => {
        const choices = view.accounts
          .map((a) => ({
            accountId: a.accountId,
            email: accounts.find((m) => m.id === a.accountId)?.email ?? "",
            books: a.books.filter((b) => !b.readOnly),
          }))
          .filter((c) => c.books.length > 0);
        // The account the message came to, its own default book; else, said plainly in the
        // dialog, another account's.
        const start = bookForAccount(choices, accountId);
        setAdding((s) =>
          s
            ? {
                ...s,
                choices,
                bookId: start.book?.id ?? null,
                bookNote:
                  accountId === null || !start.book
                    ? null
                    : start.ownAccount
                      ? "The address book of the account this message came to. You can choose another."
                      : "The account this message came to has no address book of its own, so another account's is chosen.",
              }
            : s,
        );
      },
      (e: unknown) => {
        setAdding((s) =>
          s ? { ...s, choices: [], error: e instanceof Error ? e.message : String(e) } : s,
        );
      },
    );
  };

  const add = (name: string, bookId: string) => {
    if (!contacts || !adding || adding.busy) return;
    const bookName =
      adding.choices?.flatMap((c) => c.books).find((b) => b.id === bookId)?.name ?? "your contacts";
    setAdding({ ...adding, busy: true, error: null });
    contacts.createContact(bookId, fieldsFromSender(name, address)).then(
      (r) => {
        if (r.outcome === "saved") {
          forgetSenderFacts(contacts);
          setAdding(null);
          const shown = shownName(r.contact.summary.name) ?? shownName(name) ?? address;
          const where = shownName(r.contact.bookName) ?? bookName;
          setNote((x) => ({
            // Not kept here: saved on the mail server, shown after the next sync (never
            // offered again, which would save a second card).
            text: r.kept
              ? `${shown} added to ${where}. The message list now shows the saved name.`
              : `${shown} added to ${where} on the mail server. The message list shows the saved name after the next sync.`,
            n: (x?.n ?? 0) + 1,
          }));
          button.current?.focus();
        } else
          setAdding((s) =>
            s
              ? {
                  ...s,
                  busy: false,
                  error: "This address book is no longer on the mail server. Nothing was saved.",
                }
              : s,
          );
      },
      (e: unknown) => {
        setAdding((s) =>
          s ? { ...s, busy: false, error: e instanceof Error ? e.message : String(e) } : s,
        );
      },
    );
  };

  let source: { warn: boolean; text: string };
  if (saved)
    source = {
      warn: false,
      text: saved.bookName ? `In ${shownName(saved.bookName) ?? ""}` : "In your contacts",
    };
  else if (label.warning?.kind === "contactName")
    source = {
      warn: true,
      text: `Not in your contacts. Gives the name ${givenShown ?? ""}, but is not an address saved for your contact.`,
    };
  else if (label.warning)
    source = { warn: true, text: `Not in your contacts. ${lookAlikeText(label.warning)}` };
  else if (givenShown)
    source = {
      warn: false,
      text: `Not in your contacts. “${givenShown}” is the name the sender gives.`,
    };
  else source = { warn: false, text: "Not in your contacts." };

  return (
    <span className="sender-line">
      <button
        ref={button}
        type="button"
        className="sender-btn"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open ? cardId : undefined}
        title="Show The Sender"
        onClick={(e) => {
          e.stopPropagation();
          setCopied("");
          setOpen((o) => !o);
        }}
      >
        {label.warning && <Icon name="alert" size="sm" className="warn-i" />}
        <bdi>{lineName}</bdi>
      </button>
      <span className="addr">
        {" "}
        &lt;<bdi>{address}</bdi>&gt;
      </span>
      {saved && (
        <span className="tag tag-green in-contacts">
          <Icon name="check" size="sm" />
          In Contacts
        </span>
      )}
      {saved?.readOnly && (
        <span
          className="tag shared-book"
          title="Someone who shares this address book with you chose this name"
        >
          <Icon name="users" size="sm" />
          From A Shared Address Book
        </span>
      )}
      {saved && givenShown && givenShown !== saved.name && (
        <span className="gives">
          Calls themselves “<bdi>{givenShown}</bdi>” in this message
        </span>
      )}
      {open && (
        <div
          ref={card}
          id={cardId}
          className="sender-card"
          role="dialog"
          aria-labelledby={titleId}
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              e.stopPropagation();
              close(true);
            }
          }}
          onBlur={(e) => {
            // Tabbing out closes it, as a click elsewhere does.
            const to = e.relatedTarget;
            if (to instanceof Node && !card.current?.contains(to) && !button.current?.contains(to))
              setOpen(false);
          }}
        >
          <div className="sc-head">
            <span className="avatar" aria-hidden="true">
              {label.warning ? <Icon name="alert" size="sm" /> : initialsOf(cardTitle)}
            </span>
            <span className="sc-id">
              <b id={titleId}>
                <bdi>{cardTitle}</bdi>
              </b>
              <span className="mono">
                <bdi>{address}</bdi>
              </span>
            </span>
          </div>
          <p className={source.warn ? "sc-src warn" : "sc-src"}>
            <Icon name={source.warn ? "alert" : saved ? "contacts" : "info"} size="sm" />
            <span>
              <bdi>{source.text}</bdi>
              {saved?.readOnly && (
                <span className="tag shared-book">From A Shared Address Book</span>
              )}
            </span>
          </p>
          <div className="sc-acts">
            {compose.available && (
              <button
                type="button"
                className="btn btn-primary"
                data-autofocus
                onClick={() => {
                  close(false);
                  compose.openNewTo(senderRecipient(address, given, label));
                }}
              >
                <Icon name="mail" size="sm" />
                New Message
              </button>
            )}
            {savedId !== null && nav && (
              <button
                type="button"
                className="btn btn-secondary"
                {...(compose.available ? {} : { "data-autofocus": true })}
                onClick={() => {
                  close(false);
                  nav.openContact(savedId);
                }}
              >
                <Icon name="contacts" size="sm" />
                Open Contact
              </button>
            )}
            {savedId === null && contacts && (
              <button
                type="button"
                className="btn btn-secondary"
                {...(compose.available ? {} : { "data-autofocus": true })}
                onClick={startAdding}
              >
                <Icon name="plus" size="sm" />
                Add To Contacts
              </button>
            )}
            <button
              type="button"
              className="btn btn-ghost"
              {...(!compose.available &&
              !(savedId !== null && nav) &&
              !(savedId === null && contacts)
                ? { "data-autofocus": true }
                : {})}
              onClick={copy}
            >
              <Icon name="copy" size="sm" />
              Copy Address
            </button>
          </div>
          <span className="visually-hidden" aria-live="polite">
            {copied}
          </span>
        </div>
      )}
      {adding?.choices &&
        createPortal(
          <AddToContactsDialog
            givenName={givenShown ?? ""}
            address={address}
            choices={adding.choices}
            bookId={adding.bookId}
            busy={adding.busy}
            error={adding.error}
            bookNote={adding.bookNote}
            onCancel={() => {
              setAdding(null);
              button.current?.focus();
            }}
            onAdd={add}
            onMore={
              nav?.newContact
                ? (name, bookId) => {
                    setAdding(null);
                    nav.newContact?.({ ...splitName(name), email: address, bookId });
                  }
                : null
            }
          />,
          document.body,
        )}
      {note &&
        createPortal(
          <div className="toast page-toast c-toast" role="status">
            <span>{note.text}</span>
            <button
              type="button"
              className="icon-btn"
              aria-label="Close Note"
              onClick={() => {
                setNote(null);
              }}
            >
              <Icon name="x" size="sm" />
            </button>
          </div>,
          document.body,
        )}
    </span>
  );
}

/** Why the sender's name is not to be trusted, above the message's text. */
export function LookAlikeNote({
  warning,
  given,
  address,
  clashAddresses,
  onOpenContact,
}: {
  warning: LookAlike;
  given: string | null;
  address: string;
  clashAddresses: string[];
  onOpenContact: (() => void) | null;
}) {
  const givenShown = shownName(given) ?? "";
  if (warning.kind === "contactName") {
    const contactName = shownName(warning.contactName) ?? "";
    return (
      <div className="callout warn sender-warn" role="note">
        <Icon name="shield" />
        <div>
          <p>
            <strong>
              Not The Address Saved For <bdi>{contactName}</bdi>
            </strong>
          </p>
          <p>
            This message gives the name <bdi>{givenShown}</bdi>, but comes from{" "}
            <span className="mono">
              <bdi>{address}</bdi>
            </span>
            .
            {clashAddresses.length > 0 && (
              <>
                {" "}
                The addresses saved for <bdi>{contactName}</bdi> are{" "}
                {clashAddresses.map((a, i) => (
                  <span key={a}>
                    {i > 0 && (i === clashAddresses.length - 1 ? " and " : ", ")}
                    <span className="mono">
                      <bdi>{a}</bdi>
                    </span>
                  </span>
                ))}
                .
              </>
            )}{" "}
            Check with them another way before you act on it.
          </p>
          {onOpenContact && (
            <p>
              <button
                type="button"
                className="btn btn-secondary btn-sm sender-warn-open"
                onClick={onOpenContact}
              >
                Open <bdi>{contactName}</bdi>
              </button>
            </p>
          )}
        </div>
      </div>
    );
  }
  return (
    <div className="callout warn sender-warn" role="note">
      <Icon name="shield" />
      <div>
        <p>
          <strong>
            {warning.kind === "addressName"
              ? "The Name Looks Like Another Address"
              : "The Name Mixes Alphabets"}
          </strong>
        </p>
        <p>
          {warning.kind === "addressName" ? (
            <>
              The sender calls themselves{" "}
              <span className="mono">
                <bdi>{givenShown}</bdi>
              </span>
              , but the message comes from{" "}
              <span className="mono">
                <bdi>{address}</bdi>
              </span>
              .
            </>
          ) : (
            <>
              The name <bdi>{givenShown}</bdi> mixes letters of different alphabets, so it may
              imitate another name. The message comes from{" "}
              <span className="mono">
                <bdi>{address}</bdi>
              </span>
              .
            </>
          )}
        </p>
      </div>
    </div>
  );
}
