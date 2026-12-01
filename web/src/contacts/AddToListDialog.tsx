import { useEffect, useId, useState, type ReactNode } from "react";

import type { ContactSummaryWire } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { Sheet } from "../ui/Sheet.tsx";
import type { ContactsClient } from "./contactsClient.ts";
import { plural } from "./contactsModel.ts";

/** A list of the people's address book, and whether they are all in it already. */
interface Row {
  list: ContactSummaryWire;
  /** Every chosen person is a member already (known for one person only). */
  member: boolean;
}

type Load =
  { state: "loading" } | { state: "ready"; rows: Row[] } | { state: "failed"; message: string };

/**
 * Add To List… (B6), from the card's "…" menu and the multi-choose bar: the lists of the
 * people's own address book with ticks, New List With These…, and Add To N Lists. A sheet
 * on a phone. The parent makes the change; this only asks which lists.
 */
export function AddToListDialog({
  client,
  people,
  phone,
  busy,
  error,
  blocked,
  onCancel,
  onAdd,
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
  onAdd: (lists: ContactSummaryWire[]) => void;
  onNewList: () => void;
}) {
  const id = useId();
  const [load, setLoad] = useState<Load>({ state: "loading" });
  const [ticked, setTicked] = useState<Set<string>>(() => new Set());
  const one = people.length === 1 ? people[0] : undefined;
  const bookId = people[0]?.bookId ?? "";

  useEffect(() => {
    let live = true;
    const read: Promise<Row[]> = one
      ? client
          .contactLists(one.id)
          .then((entries) => entries.map((e) => ({ list: e.list, member: e.memberKey !== null })))
      : client
          .queryContacts({ bookId, show: "lists", sort: "first_name", offset: 0, limit: 200 })
          .then((p) => p.items.filter((c) => c.list).map((list) => ({ list, member: false })));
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
  const chosen =
    load.state === "ready" ? load.rows.filter((r) => ticked.has(r.list.id)).map((r) => r.list) : [];
  const addLabel = `Add To ${plural(chosen.length, "List", "Lists")}`;
  const titleId = `${id}-t`;

  const body: ReactNode = (
    <>
      <p className="dlg-text">
        Lists of the same address book. <b>{who}</b>{" "}
        {people.length === 1 ? "is added as a member" : "are added as members"}; nothing else
        changes.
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
      {load.state === "ready" && load.rows.length === 0 && (
        <p className="c-help">This address book has no lists yet.</p>
      )}
      {load.state === "ready" && load.rows.length > 0 && (
        <fieldset className="c-tick-list">
          <legend className="visually-hidden">Lists</legend>
          {load.rows.map((r) => {
            const name = r.list.name || "No Name";
            return (
              <label key={r.list.id} className="c-tick">
                <input
                  type="checkbox"
                  checked={r.member || ticked.has(r.list.id)}
                  disabled={r.member || busy}
                  onChange={(e) => {
                    const on = e.target.checked;
                    setTicked((t) => {
                      const next = new Set(t);
                      if (on) next.add(r.list.id);
                      else next.delete(r.list.id);
                      return next;
                    });
                  }}
                />
                <span className="avatar c-avatar c-list-avatar" aria-hidden="true">
                  <Icon name="list" size="sm" />
                </span>
                <span className="c-option-main">
                  <span className="c-member-name">{name}</span>
                  <span className="c-member-sub">
                    {r.member
                      ? "Already in this list"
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
        title={blocked ?? undefined}
        onClick={onNewList}
      >
        <Icon name="plus" size="sm" />
        {people.length === 1
          ? "New List With This Contact…"
          : `New List With These ${String(people.length)}…`}
      </button>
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
        disabled={busy || chosen.length === 0 || blocked !== null}
        title={blocked ?? undefined}
        onClick={() => {
          if (!busy && chosen.length > 0) onAdd(chosen);
        }}
      >
        <Icon name={busy ? "loader" : "plus"} size="sm" />
        {addLabel}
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
