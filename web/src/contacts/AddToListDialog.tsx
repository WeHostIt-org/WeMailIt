import { useEffect, useId, useState, type ReactNode } from "react";

import type { ContactSummaryWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { Sheet } from "../ui/Sheet.tsx";
import type { ContactsClient } from "./contactsClient.ts";
import { plural } from "./contactsModel.ts";

/** A list of the people's address book, and whether the one person is in it already. */
interface Row {
  list: ContactSummaryWire;
  /** The one chosen person's member key in this list; null: not a member (or not known). */
  memberKey: string | null;
}

/** A list the one person is taken out of (unticked), by their member key. */
export interface ListRemoval {
  list: ContactSummaryWire;
  key: string;
}

type Load =
  { state: "loading" } | { state: "ready"; rows: Row[] } | { state: "failed"; message: string };

/** The page size asked when reading every list of a book. */
const PAGE = 500;
/** At most this many pages are read (10,000 lists). */
const MAX_PAGES = 20;

/** Every list of book `bookId`, page by page. */
async function allLists(client: ContactsClient, bookId: string): Promise<ContactSummaryWire[]> {
  const out: ContactSummaryWire[] = [];
  for (let page = 0; page < MAX_PAGES; page += 1) {
    const p = await client.queryContacts({
      bookId,
      show: "lists",
      sort: "first_name",
      offset: page * PAGE,
      limit: PAGE,
    });
    out.push(...p.items.filter((c) => c.list));
    if (p.items.length < PAGE || out.length >= p.total) break;
  }
  return out;
}

/**
 * Add To List… (B6), from the card's "…" menu and the multi-choose bar: the lists of the
 * people's own address book with ticks, New List With These…, and the button that saves
 * the ticks. For one person the lists they are in start ticked, and unticking one takes
 * them out of it. A sheet on a phone. The parent makes the change; this only asks.
 */
export function AddToListDialog({
  client,
  people,
  phone,
  busy,
  error,
  blocked,
  onCancel,
  onApply,
  onNewList,
}: {
  client: ContactsClient;
  /** People of one address book (never lists). */
  people: ContactSummaryWire[];
  phone: boolean;
  busy: boolean;
  error: string | null;
  /** "Needs A Connection", or null. */
  blocked: string | null;
  onCancel: () => void;
  /** Lists to add the people to, and lists to take the one person out of. */
  onApply: (add: ContactSummaryWire[], remove: ListRemoval[]) => void;
  onNewList: () => void;
}) {
  const id = useId();
  const [load, setLoad] = useState<Load>({ state: "loading" });
  /** The ticks as changed by the person (list id → ticked); the rest are as loaded. */
  const [changed, setChanged] = useState<Map<string, boolean>>(() => new Map());
  const one = people.length === 1 ? people[0] : undefined;
  const bookId = people[0]?.bookId ?? "";

  useEffect(() => {
    let live = true;
    const read: Promise<Row[]> = one
      ? client
          .contactLists(one.id)
          .then((entries) => entries.map((e) => ({ list: e.list, memberKey: e.memberKey })))
      : allLists(client, bookId).then((lists) => lists.map((list) => ({ list, memberKey: null })));
    read.then(
      (rows) => {
        if (live) setLoad({ state: "ready", rows });
      },
      (e: unknown) => {
        if (live) setLoad({ state: "failed", message: e instanceof Error ? e.message : String(e) });
      },
    );
    return () => {
      live = false;
    };
  }, [client, one, bookId]);

  const who =
    one !== undefined
      ? one.name || one.email || "This contact"
      : plural(people.length, "contact", "contacts");
  const rows = load.state === "ready" ? load.rows : [];
  const isTicked = (r: Row) => changed.get(r.list.id) ?? r.memberKey !== null;
  const add = rows.filter((r) => r.memberKey === null && isTicked(r)).map((r) => r.list);
  const remove: ListRemoval[] = rows.flatMap((r) =>
    r.memberKey !== null && !isTicked(r) ? [{ list: r.list, key: r.memberKey }] : [],
  );
  const count = add.length + remove.length;
  const label =
    remove.length === 0
      ? `Add To ${plural(add.length, "List", "Lists")}`
      : add.length === 0
        ? `Remove From ${plural(remove.length, "List", "Lists")}`
        : `Change ${plural(count, "List", "Lists")}`;
  const titleId = `${id}-t`;
  const whyOff =
    blocked !== null
      ? blocked === "Needs A Connection"
        ? "Changing lists needs a connection to the mail server."
        : blocked
      : null;

  const body: ReactNode = (
    <>
      <p className="dlg-text">
        Lists of the same address book. Ticking a list adds <b>{who}</b> as{" "}
        {people.length === 1 ? "a member" : "members"}
        {one !== undefined ? "; unticking one takes them out of it" : ""}. Nothing else changes.
      </p>
      {load.state === "loading" && (
        <p className="c-help" role="status">
          Loading The Lists…
        </p>
      )}
      {load.state === "failed" && (
        <p className="error" role="alert">
          {load.message}
        </p>
      )}
      {load.state === "ready" && rows.length === 0 && (
        <p className="c-help">This address book has no lists yet.</p>
      )}
      {load.state === "ready" && rows.length > 0 && (
        <fieldset className="c-tick-list">
          <legend className="visually-hidden">Lists</legend>
          {rows.map((r) => {
            const name = r.list.name || "No Name";
            const on = isTicked(r);
            const member = r.memberKey !== null;
            return (
              <label key={r.list.id} className="c-tick">
                <input
                  type="checkbox"
                  checked={on}
                  disabled={busy}
                  onChange={(e) => {
                    const next = e.target.checked;
                    setChanged((m) => new Map(m).set(r.list.id, next));
                  }}
                />
                <span className="avatar c-avatar c-list-avatar" aria-hidden="true">
                  <Icon name="list" size="sm" />
                </span>
                <span className="c-option-main">
                  <span className="c-member-name">{name}</span>
                  <span className="c-member-sub">
                    {member
                      ? on
                        ? "Already in this list"
                        : "Taken out of this list when you save"
                      : plural(r.list.members, "Member", "Members")}
                  </span>
                </span>
              </label>
            );
          })}
        </fieldset>
      )}
      {error && (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>{error}</div>
        </div>
      )}
      <button
        type="button"
        className="btn btn-ghost c-add-btn"
        disabled={busy || blocked !== null}
        aria-describedby={whyOff ? `${id}-why` : undefined}
        onClick={onNewList}
      >
        <Icon name="plus" size="sm" />
        {people.length === 1
          ? "New List With This Contact…"
          : `New List With These ${String(people.length)}…`}
      </button>
      {whyOff && (
        <p className="c-help" id={`${id}-why`}>
          {whyOff}
        </p>
      )}
    </>
  );

  const acts = (
    <div className="acts">
      <button type="button" className="btn btn-secondary" onClick={onCancel}>
        Cancel
      </button>
      <button
        type="button"
        className="btn btn-primary"
        disabled={busy || count === 0 || blocked !== null}
        aria-describedby={whyOff ? `${id}-why` : undefined}
        onClick={() => {
          if (!busy && count > 0) onApply(add, remove);
        }}
      >
        <Icon
          name={busy ? "loader" : remove.length > 0 && add.length === 0 ? "check" : "plus"}
          size="sm"
        />
        {label}
      </button>
    </div>
  );

  if (phone)
    return (
      <Sheet title="Add To List" subtitle={who} onClose={onCancel}>
        <div className="dlg-body c-sheet-body">
          {body}
          {acts}
        </div>
      </Sheet>
    );

  return (
    <Modal titleId={titleId} onClose={onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Add To List
      </h2>
      <div className="dlg-body">{body}</div>
      {acts}
    </Modal>
  );
}
