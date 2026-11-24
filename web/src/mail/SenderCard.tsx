// The sender of an open message: name and address always together, the sender card
// (New Message, Open Contact, Copy Address) and the look-alike warning. Every name here
// is someone else's text: shown as text only, without the characters that show nothing,
// and isolated (`<bdi>`) so a right-to-left name cannot reorder the address beside it.

import { useEffect, useId, useRef, useState } from "react";

import { useCompose } from "../compose/composeApi.ts";
import { useContactsNav } from "../contacts/contactsClient.ts";
import {
  initialsOf,
  type LookAlike,
  lookAlikeText,
  type SenderFacts,
  type SenderLabel,
} from "../contacts/names.ts";
import { Icon } from "../ui/Icon.tsx";
import { senderRecipient, shownName } from "./senderFacts.ts";

interface SenderProps {
  address: string;
  /** The name the message gives, or null. */
  given: string | null;
  facts: SenderFacts | null;
  label: SenderLabel;
}

/** "Address copied." said again each time (a live region repeats only changed text). */
function again(was: string, text: string): string {
  return was === text ? `${text}\u00a0` : text;
}

/** The sender's name as a button that opens the sender card, the address beside it. */
export function SenderLine({ address, given, facts, label }: SenderProps) {
  const [open, setOpen] = useState(false);
  const [copied, setCopied] = useState("");
  const button = useRef<HTMLButtonElement>(null);
  const card = useRef<HTMLDivElement>(null);
  const compose = useCompose();
  const nav = useContactsNav();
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
            <button
              type="button"
              className="btn btn-ghost"
              {...(!compose.available && !(savedId !== null && nav)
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
