import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";

import type {
  ContactSummaryWire,
  ContactWire,
  ListMemberRequestWire,
  ListMemberWire,
} from "../api/types.ts";
import { useBackStep } from "../layout/hooks.ts";
import { Icon } from "../ui/Icon.tsx";
import { blankFields } from "./contactEdit.ts";
import type { BookChoice } from "./ContactEditor.tsx";
import type { ContactsClient } from "./contactsClient.ts";
import {
  changedText,
  countLine,
  limitProblem,
  LIST_MAX_MEMBERS,
  membersAfter,
  renameOnly,
  shownMembers,
  splitName,
  typedAddress,
  type AddedMember,
} from "./listEdit.ts";
import { initialsOf } from "./names.ts";

/** What Save List sends (the parent makes the request). */
export interface ListEditorSave {
  bookId: string;
  /** Trimmed. */
  name: string;
  nameChanged: boolean;
  add: ListMemberRequestWire[];
  remove: string[];
}

/** Why the last save did not go through. */
export type ListEditorTrouble =
  | { kind: "error"; message: string; problems?: string[] }
  /**
   * Changed on the server first (B-mockup "This List Changed On The Server"); `newer` is the
   * version there now, when it could be read.
   */
  | { kind: "changed"; newer?: ContactWire | null };

interface ListEditorProps {
  client: ContactsClient;
  /** The list being changed; null: a new list. */
  list: ContactWire | null;
  /** Where a new list may be saved (your own books), and where it starts. */
  choices: BookChoice[];
  bookId: string | null;
  /** "Personal Address Book · ada@example.org" of a list being changed. */
  bookLine: string;
  /** People a new list starts with (New List With These…), all of one book. */
  start?: ContactSummaryWire[];
  phone: boolean;
  online: boolean;
  busy: boolean;
  trouble: ListEditorTrouble | null;
  onDirty: (dirty: boolean) => void;
  /** The people saved as new contacts by Add As A New Contact (they stay if not saved). */
  onMadeContacts?: (names: string[]) => void;
  onSave: (save: ListEditorSave) => void;
  onCancel: () => void;
  onDelete?: (() => void) | undefined;
  /** "This List Changed On The Server": your changes put on the newer version, or dropped. */
  onApplyNewer: () => void;
  onDiscardMine: () => void;
  /** A question is shown over the editor (the phone's Back is the question's then). */
  paused?: boolean;
  /** Tests: the pause before the search runs. */
  searchDelayMs?: number;
}

/** One choice under Add A Member. */
type Option =
  | { kind: "contact"; c: ContactSummaryWire; why: string | null }
  | { kind: "new"; name: string; address: string }
  | { kind: "address"; name: string; address: string };

type Results =
  | { state: "idle" }
  | { state: "loading"; q: string }
  | { state: "ready"; q: string; items: ContactSummaryWire[] }
  | { state: "failed"; q: string; message: string };

const startAdded = (start: ContactSummaryWire[]): AddedMember[] =>
  start.map((c, i) => ({
    id: `s:${String(i)}`,
    request: { contactId: c.id },
    name: c.name || c.email || "No Name",
    address: c.email ?? null,
    contactId: c.id,
  }));

/**
 * Edit List and New List (B2–B5): the name, the members with Remove, and Add A Member,
 * which finds people of the list's own address book or takes a typed address (Add As A
 * New Contact first, Address Only second). One Save sends the whole change. Every name
 * and address comes from the mail server or the person and is shown as text only.
 */
export function ListEditor({
  client,
  list,
  choices,
  bookId: startBook,
  bookLine,
  start = [],
  phone,
  online,
  busy,
  trouble,
  onDirty,
  onMadeContacts,
  onSave,
  onCancel,
  onDelete,
  onApplyNewer,
  onDiscardMine,
  paused = false,
  searchDelayMs = 200,
}: ListEditorProps) {
  const id = useId();
  const f = (s: string) => `${id}-${s}`;
  const isNew = list === null;
  const startName = list?.summary.name ?? "";
  const [name, setName] = useState(startName);
  const [bookId, setBookId] = useState<string | null>(
    list?.summary.bookId ?? start[0]?.bookId ?? startBook,
  );
  const [removed, setRemoved] = useState<Set<string>>(() => new Set());
  const [added, setAdded] = useState<AddedMember[]>(() => startAdded(start));
  const [text, setText] = useState("");
  const [results, setResults] = useState<Results>({ state: "idle" });
  const [active, setActive] = useState(-1);
  const [open, setOpen] = useState(false);
  const [tried, setTried] = useState(false);
  const [adding, setAdding] = useState(false);
  const [addError, setAddError] = useState<string | null>(null);
  const [said, setSaid] = useState("");
  const [madeNote, setMadeNote] = useState<string | null>(null);
  const [focusAsk, setFocusAsk] = useState<{ sel: string; n: number } | null>({
    sel: isNew ? `#${CSS.escape(f("name"))}` : `#${CSS.escape(f("add"))}`,
    n: 0,
  });
  const root = useRef<HTMLElement | null>(null);
  const setRoot = (el: HTMLElement | null) => {
    root.current = el;
  };
  const nextId = useRef(0);

  const off = !online;
  const members = shownMembers(list, removed);
  const more = list?.list?.more ?? 0;
  const notFound = list?.list?.notFound ?? 0;
  const nested = list?.list?.nested ?? 0;
  // Past 1,000 members a list can be renamed only (the server refuses member changes).
  const nameOnly = renameOnly(list);
  const total = membersAfter(list, removed, added.length);
  const limit = nameOnly ? null : limitProblem(total, added.length);
  const nameProblem = tried && name.trim() === "" ? "Give the list a name." : null;
  const dirty = name !== startName || removed.size > 0 || added.length > 0;
  useEffect(() => {
    onDirty(dirty);
  }, [dirty, onDirty]);
  const madeKey = added
    .filter((a) => a.savedContact)
    .map((a) => a.name || a.address || "")
    .join("\n");
  useEffect(() => {
    onMadeContacts?.(madeKey === "" ? [] : madeKey.split("\n"));
  }, [madeKey, onMadeContacts]);

  useLayoutEffect(() => {
    if (!focusAsk) return;
    root.current?.querySelector<HTMLElement>(focusAsk.sel)?.focus();
  }, [focusAsk]);
  const ask = (sel: string) => {
    setFocusAsk((a) => ({ sel, n: (a?.n ?? 0) + 1 }));
  };

  useBackStep(phone && !paused, onCancel);

  // Add A Member: the people of this book that match, a moment after typing stops.
  const q = text.trim();
  useEffect(() => {
    if (q === "" || bookId === null) return;
    let live = true;
    const t = window.setTimeout(() => {
      setResults({ state: "loading", q });
      client.queryContacts({ q, bookId, sort: "first_name", offset: 0, limit: 8 }).then(
        (p) => {
          if (live) setResults({ state: "ready", q, items: p.items });
        },
        (e: unknown) => {
          if (live)
            setResults({
              state: "failed",
              q,
              message: e instanceof Error ? e.message : String(e),
            });
        },
      );
    }, searchDelayMs);
    return () => {
      live = false;
      window.clearTimeout(t);
    };
  }, [client, q, bookId, searchDelayMs]);

  const inList = (c: ContactSummaryWire) =>
    members.some((m) => m.contactId === c.id) || added.some((a) => a.contactId === c.id);
  const addressInList = (address: string) => {
    const a = address.toLowerCase();
    return (
      members.some((m) => m.address?.toLowerCase() === a) ||
      added.some((x) => x.address?.toLowerCase() === a)
    );
  };

  const typed = typedAddress(text);
  const found = results.state === "ready" && results.q === q ? results.items : [];
  const options: Option[] = [
    ...found.map((c): Option => ({
      kind: "contact",
      c,
      why: c.list
        ? "A list cannot be put inside a list"
        : inList(c)
          ? "Already in this list"
          : null,
    })),
    ...(typed &&
    results.state === "ready" &&
    results.q === q &&
    !found.some((c) => !c.list && c.email?.toLowerCase() === typed.address.toLowerCase())
      ? [
          { kind: "new" as const, name: typed.name, address: typed.address },
          { kind: "address" as const, name: typed.name, address: typed.address },
        ]
      : []),
  ];
  const usable = (o: Option | undefined) => !!o && (o.kind !== "contact" || o.why === null);
  const shownOpen = open && q !== "";

  const typing = (value: string) => {
    setText(value);
    setOpen(value.trim() !== "");
    setActive(-1);
    setAddError(null);
    if (value.trim() === "") setResults({ state: "idle" });
  };

  const pushAdded = (m: Omit<AddedMember, "id">) => {
    nextId.current += 1;
    setAdded((a) => [...a, { ...m, id: `n:${String(nextId.current)}` }]);
    setSaid(`${m.name || m.address || "The member"} added. Save the list to keep it.`);
    setText("");
    setOpen(false);
    setActive(-1);
    setResults({ state: "idle" });
    ask(`#${CSS.escape(f("add"))}`);
  };

  const choose = async (o: Option) => {
    if (adding || !usable(o)) return;
    if (o.kind === "contact") {
      pushAdded({
        request: { contactId: o.c.id },
        name: o.c.name || o.c.email || "No Name",
        address: o.c.email ?? null,
        contactId: o.c.id,
      });
      return;
    }
    if (addressInList(o.address)) {
      setAddError(`${o.address} is already in this list.`);
      return;
    }
    if (o.kind === "address") {
      pushAdded({
        request: o.name ? { address: o.address, name: o.name } : { address: o.address },
        name: o.name,
        address: o.address,
        contactId: null,
      });
      return;
    }
    // Add As A New Contact: saved in this book on the mail server now, then a member.
    if (bookId === null || off) return;
    setAdding(true);
    setAddError(null);
    try {
      const r = await client.createContact(bookId, {
        ...blankFields(),
        ...splitName(o.name),
        emails: [{ label: { kind: "other" }, value: o.address }],
      });
      if (r.outcome !== "saved") {
        setAddError("The address book is no longer on the mail server. Nothing was added.");
        return;
      }
      const cid = r.contact.summary.id;
      if (cid === "") {
        // Saved, not kept here yet: the list names the address until the next sync.
        pushAdded({
          request: o.name ? { address: o.address, name: o.name } : { address: o.address },
          name: o.name,
          address: o.address,
          contactId: null,
          savedContact: true,
        });
      } else {
        pushAdded({
          request: { contactId: cid },
          name: r.contact.summary.name || o.address,
          address: o.address,
          contactId: cid,
          savedContact: true,
        });
      }
      const who = o.name || o.address;
      const book = bookName?.name ?? (list?.bookName || "the address book");
      setSaid(`${who} saved as a new contact in ${book}. Save the list to put them in the list.`);
      setMadeNote(
        `${who} was saved as a new contact in ${book}, and stays there even if you do not save the list.`,
      );
    } catch (e) {
      setAddError(e instanceof Error ? e.message : String(e));
    } finally {
      setAdding(false);
    }
  };

  const onAddKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      if (options.length === 0) return;
      e.preventDefault();
      setOpen(true);
      const step = e.key === "ArrowDown" ? 1 : -1;
      setActive((a) => {
        let i = a;
        for (let n = 0; n < options.length; n += 1) {
          i = (i + step + options.length) % options.length;
          if (usable(options[i])) return i;
        }
        return a;
      });
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (!shownOpen) return;
      const pick = usable(options[active]) ? options[active] : options.find((o) => usable(o));
      if (pick) void choose(pick);
    } else if (e.key === "Escape" && (shownOpen || text !== "")) {
      e.preventDefault();
      e.stopPropagation();
      if (shownOpen) setOpen(false);
      else typing("");
    }
  };

  /** Remove: the member goes, and the focus moves to the next Remove (or the box). */
  const removeAt = (key: string, label: string, kind: "old" | "new") => {
    const rows = Array.from(root.current?.querySelectorAll<HTMLElement>("[data-remove]") ?? []).map(
      (b) => b.dataset.remove ?? "",
    );
    const at = rows.indexOf(key);
    const next = rows[at + 1] ?? rows[at - 1];
    if (kind === "old") setRemoved((r) => new Set(r).add(key));
    else setAdded((a) => a.filter((x) => x.id !== key));
    setSaid(`${label} removed. Save the list to keep the change.`);
    ask(next ? `[data-remove="${CSS.escape(next)}"]` : `#${CSS.escape(f("add"))}`);
  };

  const save = () => {
    if (busy) return;
    setTried(true);
    if (name.trim() === "") {
      ask(`#${CSS.escape(f("name"))}`);
      return;
    }
    if (limit || bookId === null) return;
    onSave({
      bookId,
      name: name.trim(),
      nameChanged: name.trim() !== startName.trim() || isNew,
      add: added.map((a) => a.request),
      remove: [...removed],
    });
  };

  const bookName = (() => {
    for (const c of choices) {
      const b = c.books.find((x) => x.id === bookId);
      if (b) return { name: b.name, email: c.email };
    }
    return null;
  })();
  const where = isNew
    ? bookName
      ? `${bookName.name}${bookName.email ? ` · ${bookName.email}` : ""}`
      : ""
    : bookLine;
  const help = isNew
    ? "Saved as a list in the address book you choose, on its mail server, where SOGo and other apps that sync that book can read it (not every phone app shows lists). Members come from that book, or are typed addresses."
    : `Saved to ${where || "its address book"} on the mail server, where SOGo and other apps that sync this book can read the change (not every phone app shows lists).`;
  const title = isNew ? "New List" : "Edit List";
  const saveWhy = off
    ? "Needs A Connection"
    : bookId === null
      ? "No Address Book To Save In"
      : (limit ?? undefined);
  const saveDisabled = busy || off || bookId === null || limit !== null;
  /** Why Save is off, as visible text (the limit has its own message by the members). */
  const saveOffText = off
    ? "Saving needs a connection to the mail server. Your changes stay here."
    : bookId === null
      ? "There is no address book of yours to save the list in."
      : null;
  const saveOffNote = saveOffText && (
    <p className="c-help" id={f("save-why")}>
      {saveOffText}
    </p>
  );
  const lockBook = added.some((a) => a.contactId !== null);
  const flatBooks = choices.flatMap((c) => c.books.map((b) => ({ b, email: c.email })));

  const memberRow = (
    m: { name: string; address: string | null; contactId: string | null; savedContact?: boolean },
    key: string | null,
    kind: "old" | "new",
  ) => {
    const label = m.name || m.address || "No Name";
    const removable = kind === "new" || !nameOnly;
    return (
      <li key={`${kind}-${key ?? label}`} className="c-member">
        <span className="avatar c-avatar c-member-pic" aria-hidden="true">
          {m.contactId === null ? "@" : initialsOf(label)}
        </span>
        <span className="c-member-main">
          <span className="c-member-name">{label}</span>
          <span className="c-member-sub">
            {[
              m.name && m.address ? m.address : "",
              m.address === null ? "No email address: left out when sending" : "",
              m.contactId === null && m.address !== null && !m.savedContact ? "Address Only" : "",
              kind === "new"
                ? m.savedContact
                  ? "Saved As A Contact · Not In The List Yet"
                  : "Not Saved Yet"
                : "",
            ]
              .filter(Boolean)
              .join(" · ") || " "}
          </span>
        </span>
        {removable && key !== null ? (
          <button
            type="button"
            className="btn btn-ghost c-member-remove"
            data-remove={key}
            aria-label={`Remove ${label}`}
            onClick={() => {
              removeAt(key, label, kind);
            }}
          >
            Remove
          </button>
        ) : nameOnly ? null : (
          <span className="c-member-sub">Kept: WeMailIt cannot name it to the server</span>
        )}
      </li>
    );
  };

  const optionText = (o: Option) =>
    o.kind === "contact"
      ? o.c.name || o.c.email || "No Name"
      : o.kind === "new"
        ? `Add ${o.name || o.address} As A New Contact`
        : "Add As An Address Only";
  const listboxId = f("results");
  const firstExtra = options.findIndex((o) => o.kind !== "contact");

  const form = (
    <form
      className="c-ed c-list-ed"
      noValidate
      aria-labelledby={f("h")}
      onKeyDown={(e) => {
        if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
          e.preventDefault();
          e.stopPropagation();
          save();
        }
      }}
      onSubmit={(e) => {
        e.preventDefault();
        save();
      }}
    >
      {!phone && (
        <div className="c-ed-head">
          <h2 id={f("h")} tabIndex={-1}>
            {title}
          </h2>
          <p className="help">{help}</p>
        </div>
      )}
      {phone && <p className="help c-ed-help">{help}</p>}

      {trouble?.kind === "error" && (
        <div className="callout bad c-ed-sum" role="alert">
          <Icon name="alert" />
          <div>
            <b>The List Was Not Saved</b>
            <p>{trouble.message}</p>
            {trouble.problems && trouble.problems.length > 0 && (
              <ul>
                {trouble.problems.map((p, i) => (
                  <li key={i}>{p}</li>
                ))}
              </ul>
            )}
            <p>Your changes are still here. Try again.</p>
          </div>
        </div>
      )}
      {trouble?.kind === "changed" && (
        <div className="callout bad c-ed-sum" role="alert">
          <Icon name="alert" />
          <div>
            <b>This List Changed On The Server</b>
            <p>
              Someone changed this list in SOGo or another app after you started. Nothing was saved.{" "}
              {changedText(list, trouble.newer)} Your changes name members one by one, so they can
              be put on the new version.
            </p>
            <div className="c-ed-sum-acts">
              <button
                type="button"
                className="btn btn-primary"
                disabled={busy || off}
                onClick={onApplyNewer}
              >
                {busy && <Icon name="loader" size="sm" />}
                Apply My Changes To The New Version
              </button>
              <button type="button" className="btn btn-secondary" onClick={onDiscardMine}>
                Discard My Changes
              </button>
            </div>
          </div>
        </div>
      )}

      <section className="c-ed-sec" aria-labelledby={f("s-name")}>
        <h3 id={f("s-name")} className="visually-hidden">
          Name
        </h3>
        <div className="field">
          <label htmlFor={f("name")}>List Name</label>
          <input
            className="input"
            id={f("name")}
            value={name}
            maxLength={255}
            autoComplete="off"
            aria-invalid={nameProblem ? true : undefined}
            aria-describedby={nameProblem ? f("name-err") : undefined}
            onChange={(e) => {
              setName(e.target.value);
            }}
          />
          {nameProblem && (
            <p className="error" id={f("name-err")}>
              {nameProblem}
            </p>
          )}
        </div>
        {isNew &&
          (flatBooks.length > 1 ? (
            <div className="field">
              <label htmlFor={f("book")}>Save In</label>
              <select
                className="select c-book-select"
                id={f("book")}
                value={bookId ?? ""}
                disabled={lockBook}
                aria-describedby={lockBook ? f("book-h") : undefined}
                onChange={(e) => {
                  setBookId(e.target.value);
                  setResults({ state: "idle" });
                }}
              >
                {choices.map((c) => (
                  <optgroup key={c.accountId} label={c.email || "Mail Account"}>
                    {c.books.map((b) => (
                      <option key={b.id} value={b.id}>
                        {b.name}
                      </option>
                    ))}
                  </optgroup>
                ))}
              </select>
              {lockBook && (
                <p className="help" id={f("book-h")}>
                  The members come from this address book, so it stays while they are in the list.
                </p>
              )}
            </div>
          ) : (
            bookName && (
              <p className="c-save-in">
                <Icon name="contacts" size="sm" />
                <span>Saved in {where}</span>
              </p>
            )
          ))}
      </section>

      <section className="c-ed-sec" aria-labelledby={f("s-members")}>
        <h3 id={f("s-members")}>Members</h3>
        <p className="help" id={f("count")}>
          {countLine([...members, ...added], more)}
        </p>
        {nameOnly && (
          <p className="c-note" role="note">
            <Icon name="info" size="sm" />
            <span>
              This list has more than {LIST_MAX_MEMBERS.toLocaleString("en-US")} members, more than
              WeMailIt changes one by one. You can rename it here; members cannot be added or
              removed in WeMailIt. Change them in SOGo.
            </span>
          </p>
        )}
        <div className="c-add-member" hidden={nameOnly}>
          <label htmlFor={f("add")}>Add A Member</label>
          <span className="c-search">
            <Icon name={adding ? "loader" : "search"} size="sm" />
            <input
              id={f("add")}
              className="c-search-input"
              type="text"
              role="combobox"
              autoComplete="off"
              maxLength={300}
              placeholder="A name or an email address"
              aria-expanded={shownOpen}
              aria-controls={listboxId}
              aria-autocomplete="list"
              aria-activedescendant={
                shownOpen && active >= 0 ? f(`opt-${String(active)}`) : undefined
              }
              aria-describedby={f("add-h")}
              value={text}
              disabled={bookId === null}
              onChange={(e) => {
                typing(e.target.value);
              }}
              onKeyDown={onAddKey}
              onBlur={(e) => {
                if (!root.current?.contains(e.relatedTarget)) setOpen(false);
              }}
            />
          </span>
          <p className="help" id={f("add-h")}>
            Down moves into the results, Enter adds, Escape closes them.
          </p>
          {shownOpen && (
            <div className="c-add-results">
              {results.state === "idle" || results.state === "loading" || results.q !== q ? (
                <p className="c-help" role="status">
                  Looking In {bookName?.name ?? (where || "This Address Book")}…
                </p>
              ) : results.state === "failed" ? (
                <p className="c-help" role="alert">
                  {results.message}
                </p>
              ) : null}
              <ul id={listboxId} role="listbox" aria-label="Members To Add" className="c-options">
                {options.map((o, i) => {
                  const heading =
                    i === 0 && o.kind === "contact"
                      ? `In ${bookName?.name ?? (list?.bookName || "This Address Book")}`
                      : i === firstExtra
                        ? "Not In This Address Book"
                        : null;
                  return (
                    <li key={o.kind === "contact" ? o.c.id : o.kind} role="presentation">
                      {heading && (
                        <span className="c-options-head" aria-hidden="true">
                          {heading}
                        </span>
                      )}
                      <div
                        id={f(`opt-${String(i)}`)}
                        role="option"
                        aria-selected={i === active}
                        aria-disabled={usable(o) ? undefined : true}
                        className={i === active ? "c-option c-option--active" : "c-option"}
                        onMouseDown={(e) => {
                          // Keeps the focus in the box.
                          e.preventDefault();
                        }}
                        onClick={() => {
                          void choose(o);
                        }}
                      >
                        <span className="c-option-main">
                          <span className="c-member-name">{optionText(o)}</span>
                          <span className="c-member-sub">
                            {o.kind === "contact"
                              ? (o.why ?? (o.c.list ? "" : (o.c.email ?? "No email address")))
                              : o.kind === "new"
                                ? `${o.address} · saved in ${bookName?.name ?? (list?.bookName || "this address book")} too`
                                : o.name
                                  ? `${o.address} · not saved as a contact; some lists keep only the address, not the name`
                                  : `${o.address} · not saved as a contact`}
                          </span>
                        </span>
                        {o.kind === "new" && i === firstExtra && (
                          <span className="c-member-sub" aria-hidden="true">
                            Enter
                          </span>
                        )}
                      </div>
                    </li>
                  );
                })}
              </ul>
              {results.state === "ready" && results.q === q && options.length === 0 && (
                <p className="c-help" role="status">
                  No one in this address book matches. Type a whole email address to add it.
                </p>
              )}
            </div>
          )}
          {addError && (
            <p className="error" role="alert">
              {addError}
            </p>
          )}
          {madeNote && (
            <p className="c-note" role="note">
              <Icon name="info" size="sm" />
              <span>{madeNote}</span>
            </p>
          )}
        </div>

        {members.length + added.length === 0 ? (
          <p className="c-help">No members yet. Add people from the box above.</p>
        ) : (
          <ul className="c-members" aria-label="Members">
            {members.map((m: ListMemberWire) => memberRow(m, m.key ?? null, "old"))}
            {added.map((a) => memberRow(a, a.id, "new"))}
          </ul>
        )}
        {more > 0 && (
          <p className="c-note" role="note">
            <Icon name="info" size="sm" />
            <span>
              This list has {String(more)} more members than WeMailIt shows. They stay in the list
              when you save.
            </span>
          </p>
        )}
        {notFound + nested > 0 && (
          <p className="c-note" role="note">
            <Icon name="info" size="sm" />
            <span>
              {[
                notFound > 0
                  ? `${notFound === 1 ? "1 member was" : `${String(notFound)} members were`} not found in this address book`
                  : "",
                nested > 0
                  ? nested === 1
                    ? "1 member is a list"
                    : `${String(nested)} members are lists`
                  : "",
              ]
                .filter(Boolean)
                .join(", and ")}
              . They are not shown here and stay in the list when you save.
            </span>
          </p>
        )}
        {limit && (
          <p className="error" role="alert">
            {limit}
          </p>
        )}
      </section>

      {!phone && (
        <div className="form-foot c-ed-foot">
          {!isNew && onDelete && (
            <button
              type="button"
              className="btn btn-ghost danger"
              disabled={off}
              title={off ? "Needs A Connection" : undefined}
              onClick={onDelete}
            >
              <Icon name="trash" size="sm" />
              Delete List…
            </button>
          )}
          <span className="spacer" />
          <button type="button" className="btn btn-secondary" onClick={onCancel}>
            Cancel
          </button>
          <button
            type="submit"
            className="btn btn-primary"
            title={saveWhy ?? "Save List (Ctrl+S)"}
            disabled={saveDisabled}
            aria-describedby={saveOffText ? f("save-why") : undefined}
          >
            <Icon name={busy ? "loader" : "check"} size="sm" />
            {busy ? "Saving…" : "Save List"}
          </button>
        </div>
      )}
      {saveOffNote}
      {phone && !isNew && onDelete && (
        <div className="c-ed-phone-delete">
          <button
            type="button"
            className="btn btn-ghost danger c-block"
            disabled={off}
            onClick={onDelete}
          >
            <Icon name="trash" size="sm" />
            Delete List…
          </button>
        </div>
      )}
      <div className="visually-hidden" role="status" aria-live="polite">
        {said}
      </div>
    </form>
  );

  if (phone)
    return (
      <div
        ref={setRoot}
        className="c-card c-card--phone c-ed-page"
        role="dialog"
        aria-modal="true"
        aria-labelledby={f("h")}
      >
        <header className="appbar c-ed-bar">
          <button type="button" className="btn btn-ghost tap" onClick={onCancel}>
            Cancel
          </button>
          <h2 className="appbar-name c-ed-bar-title" id={f("h")} tabIndex={-1}>
            {title}
          </h2>
          <button
            type="button"
            className="btn btn-primary"
            disabled={saveDisabled}
            title={saveWhy}
            aria-describedby={saveOffText ? f("save-why") : undefined}
            onClick={save}
          >
            {busy ? "Saving…" : "Save"}
          </button>
        </header>
        <div className="c-card-scroll">{form}</div>
      </div>
    );

  return (
    <section ref={setRoot} className="c-card c-ed-pane" aria-label="List Editor">
      <div className="c-card-scroll">{form}</div>
    </section>
  );
}
