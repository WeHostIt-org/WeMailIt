import { useEffect, useId, useRef } from "react";

import type { ContactWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { plural } from "./contactsModel.ts";
import { MoreMenu, type MoreItem } from "./MoreMenu.tsx";
import { initialsOf } from "./names.ts";

interface ListCardProps {
  /** A list (`summary.list`), with its members (`list`). */
  contact: ContactWire;
  phone: boolean;
  /** The account the address book belongs to (named under the name). */
  accountEmail?: string;
  /** New Message is possible (a mail account to send from). */
  canMail: boolean;
  /** New Message To List is turning the members into recipients. */
  mailBusy: boolean;
  onMailList: () => void;
  /** Opens a member's own card. */
  onOpenMember: (contactId: string) => void;
  onCopy: (text: string, what: string) => void;
  /** The phone's Back (the card is a page of its own there). */
  onBack?: (() => void) | undefined;
  /** Changing the list (B2–B7). Left out, the list offers no changes. */
  actions?: ListActions | undefined;
}

/** What the list's card offers beyond reading it. */
export interface ListActions {
  /** The address book is shared with you read only. */
  sharedBook: boolean;
  /** Why Edit, Delete and Copy are not possible now ("Needs A Connection"). */
  blocked: string | null;
  onEdit: () => void;
  onDelete: () => void;
  /** Copy List To My Contacts (a read-only book); null: no book of your own to copy to. */
  onCopyToMine: (() => void) | null;
  copyBusy: boolean;
}

/** Why WeMailIt does not change a list whose book is writable. */
function notEditableText(why: string | null | undefined): string {
  switch (why) {
    case "no_version":
      return "WeMailIt does not know this list's version on the server yet. Sync contacts, then try again.";
    case "not_kept":
      return "Saved on the mail server. WeMailIt lets you change it after the next sync.";
    case "too_large":
      return "This list has more lines than WeMailIt changes safely. Change it in SOGo.";
    default:
      return "WeMailIt cannot change this list safely. Change it in SOGo.";
  }
}

/**
 * A contact list (view 4 of design/mockups/contacts.html): its members, looked up in the
 * list's own address book only, New Message To List, and (B2–B7) Edit List, Copy List To
 * My Contacts and Delete List. Every name and address comes from the mail server and is
 * shown as text only.
 */
export function ListCard({
  contact,
  phone,
  accountEmail = "",
  canMail,
  mailBusy,
  onMailList,
  onOpenMember,
  onCopy,
  onBack,
  actions,
}: ListCardProps) {
  const headingId = useId();
  const tipId = useId();
  const mailTipId = useId();
  const editable = !!actions && !actions.sharedBook && contact.editable === true;
  // Delete needs a writable book and the version on the server only: a list WeMailIt does
  // not change line by line (too large, an old format) can still go to Recently Deleted.
  const deletable =
    editable ||
    (!!actions &&
      !actions.sharedBook &&
      !!contact.revision &&
      contact.notEditable !== "not_kept" &&
      contact.notEditable !== "read_only_book");
  const readOnlyWhy = !actions
    ? "Read Only In This Version"
    : actions.sharedBook
      ? "Read Only"
      : editable
        ? null
        : contact.notEditable === "not_kept"
          ? "Not Synced Yet"
          : "Read Only In WeMailIt";
  const menuItems: MoreItem[] = actions
    ? [
        ...(actions.sharedBook && actions.onCopyToMine
          ? [
              {
                icon: "copy" as const,
                label: "Copy List To My Contacts",
                disabled: actions.blocked ?? (actions.copyBusy ? "Copying…" : null),
                onSelect: actions.onCopyToMine,
              },
            ]
          : []),
        ...(deletable
          ? [
              {
                icon: "trash" as const,
                label: "Delete List…",
                danger: true,
                disabled: actions.blocked,
                onSelect: actions.onDelete,
              },
            ]
          : []),
      ]
    : [];
  const menu = (onPhone: boolean) =>
    menuItems.length > 0 ? (
      <MoreMenu label="More List Actions" items={menuItems} phone={onPhone} />
    ) : null;
  const heading = useRef<HTMLHeadingElement>(null);
  const name = contact.summary.name || "No Name";
  const list = contact.list ?? { members: [], notFound: 0, nested: 0, more: 0 };
  const shown = list.members.length + list.more;
  const withAddress = list.members.filter((m) => m.address !== null).length;
  const bookLine = [contact.bookName, accountEmail].filter(Boolean).join(" · ");

  // On a phone the card is a page of its own: the focus starts at its heading.
  const shownId = contact.summary.id;
  useEffect(() => {
    if (phone) heading.current?.focus();
  }, [phone, shownId]);

  return (
    <article
      className={phone ? "c-card c-card--phone c-list-card" : "c-card c-list-card"}
      aria-labelledby={headingId}
    >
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
              aria-label="Edit List"
              title={actions.blocked ?? "Edit List"}
              aria-disabled={actions.blocked ? true : undefined}
              onClick={() => {
                if (!actions.blocked) actions.onEdit();
              }}
            >
              <Icon name="pen" size="lg" />
            </button>
          )}
          {menu(true)}
        </header>
      )}
      <div className="c-card-scroll">
        <header className="c-card-head">
          <span className="avatar c-avatar c-avatar--xl c-list-avatar" aria-hidden="true">
            <Icon name="list" size="lg" />
          </span>
          <div className="c-card-id">
            <h2 id={headingId} ref={heading} className="c-card-name" tabIndex={-1}>
              {name}
            </h2>
            <p className="c-card-sub">List · {plural(shown, "Member", "Members")}</p>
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
        {actions?.sharedBook && (
          <p className="c-note" role="note">
            <Icon name="info" size="sm" />
            <span>
              This address book is shared with you read only, so its lists cannot be changed here.
              {actions.onCopyToMine
                ? " Copy List To My Contacts (in the “…” menu) makes a copy you can change; the members are copied as addresses."
                : ""}
            </span>
          </p>
        )}
        {actions && !actions.sharedBook && !editable && (
          <p className="c-note" role="note">
            <Icon name="info" size="sm" />
            <span>{notEditableText(contact.notEditable)}</span>
          </p>
        )}

        <div className="c-card-acts">
          {canMail &&
            (withAddress === 0 ? (
              // Off, but still reachable by keyboard: its reason is read out with it and
              // shown on hover and focus.
              <span className="c-tip-wrap">
                <button
                  type="button"
                  className="btn btn-secondary"
                  aria-disabled="true"
                  aria-describedby={mailTipId}
                  onClick={(e) => {
                    e.preventDefault();
                  }}
                >
                  <Icon name="mail" size="sm" />
                  New Message To List
                </button>
                <span className="c-tip" role="tooltip" id={mailTipId}>
                  No Member Has An Email Address
                </span>
              </span>
            ) : (
              <button
                type="button"
                className="btn btn-primary"
                disabled={mailBusy}
                onClick={onMailList}
              >
                <Icon name={mailBusy ? "loader" : "mail"} size="sm" />
                New Message To List
              </button>
            ))}
          {!phone && editable && (
            <button
              type="button"
              className="btn btn-secondary"
              disabled={!!actions.blocked}
              title={actions.blocked ?? "Edit List (Enter)"}
              onClick={actions.onEdit}
            >
              <Icon name="pen" size="sm" />
              Edit List
            </button>
          )}
          {!editable && (
            // Off, but still reachable by keyboard: its reason is read out with it and shown
            // on hover and focus.
            <span className="c-tip-wrap">
              <button
                type="button"
                className="btn btn-secondary"
                aria-disabled="true"
                aria-describedby={tipId}
                onClick={(e) => {
                  e.preventDefault();
                }}
              >
                <Icon name="pen" size="sm" />
                Edit List
              </button>
              <span className="c-tip" role="tooltip" id={tipId}>
                {actions?.sharedBook ? "Shared With You Read Only" : (readOnlyWhy ?? "Read Only")}
              </span>
            </span>
          )}
          {!phone && menu(false)}
        </div>

        <section className="c-sec" aria-labelledby={`${headingId}-members`}>
          <h3 className="c-sec-head" id={`${headingId}-members`}>
            Members
          </h3>
          {list.members.length === 0 ? (
            <p className="c-help">This list has no members WeMailIt can show.</p>
          ) : (
            <ul className="c-members">
              {list.members.map((m, i) =>
                m.contactId !== null ? (
                  <li key={`${m.contactId}-${String(i)}`} className="c-member">
                    <span className="avatar c-avatar c-member-pic" aria-hidden="true">
                      {initialsOf(m.name || m.address || "")}
                    </span>
                    <button
                      type="button"
                      className="link-btn c-member-main"
                      onClick={() => {
                        if (m.contactId !== null) onOpenMember(m.contactId);
                      }}
                    >
                      <span className="c-member-name">{m.name || m.address || "No Name"}</span>
                      <span className="c-member-sub">
                        {m.address ?? "No email address: left out when sending"}
                      </span>
                    </button>
                    <span />
                  </li>
                ) : (
                  <li key={`a-${String(i)}`} className="c-member c-member--plain">
                    <span className="avatar c-avatar c-member-pic" aria-hidden="true">
                      @
                    </span>
                    {/* A plain address, or (SOGo) the name and address the list kept for a
                        member whose card is gone: shown by name when it has one. */}
                    <span className="c-member-main">
                      <span className="c-member-name">
                        {m.name || m.address || "No email address"}
                      </span>
                      {m.name && m.address && <span className="c-member-sub">{m.address}</span>}
                      <span className="c-member-sub">
                        {m.address === null
                          ? "No email address: left out when sending"
                          : "Not In This Address Book · still receives"}
                      </span>
                    </span>
                    {m.address !== null ? (
                      <button
                        type="button"
                        className="icon-btn c-copy"
                        aria-label="Copy Address"
                        title="Copy Address"
                        onClick={() => {
                          onCopy(m.address ?? "", "Address");
                        }}
                      >
                        <Icon name="copy" size="sm" />
                      </button>
                    ) : (
                      <span />
                    )}
                  </li>
                ),
              )}
            </ul>
          )}
          {list.notFound > 0 && (
            <p className="c-note" role="note">
              <Icon name="info" size="sm" />
              <span>
                {plural(list.notFound, "member", "members")} could not be found in{" "}
                {contact.bookName || "this address book"} (the card was probably deleted) and{" "}
                {list.notFound === 1 ? "is" : "are"} left out.
              </span>
            </p>
          )}
          {list.nested > 0 && (
            <p className="c-note" role="note">
              <Icon name="info" size="sm" />
              <span>
                {list.nested === 1
                  ? "1 member is a list itself (a list inside a list) that cannot be opened here, so it is left out when sending."
                  : `${String(list.nested)} members are lists themselves (lists inside a list) that cannot be opened here, so they are left out when sending.`}
              </span>
            </p>
          )}
          {list.more > 0 && (
            <p className="c-note" role="note">
              <Icon name="info" size="sm" />
              <span>
                {plural(list.more, "more member was", "more members were")} not read: WeMailIt reads
                the first 1,000 members of a list, so the rest are not shown and are left out when
                sending.
              </span>
            </p>
          )}
        </section>
      </div>
    </article>
  );
}
