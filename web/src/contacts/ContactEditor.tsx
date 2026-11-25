import {
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react";

import type { AddressBookWire, ContactFieldsWire, ContactLabelWire } from "../api/types.ts";
import { useBackStep } from "../layout/hooks.ts";
import { Icon } from "../ui/Icon.tsx";
import { Sheet, SheetItem } from "../ui/Sheet.tsx";
import { ContactPicture } from "./ContactCard.tsx";
import {
  ADDRESS_LABELS,
  draftOf,
  EMAIL_LABELS,
  fieldsOfDraft,
  labelFromValue,
  labelValue,
  MAX,
  MONTHS,
  nameOfFields,
  PHONE_LABELS,
  rowKey,
  sameFields,
  validate,
  type Draft,
  type Problem,
} from "./contactEdit.ts";
import { labelText, plural } from "./contactsModel.ts";

/** The writable address books of one account, for Save In. */
export interface BookChoice {
  accountId: string;
  email: string;
  books: AddressBookWire[];
}

export interface ContactEditorProps {
  isNew: boolean;
  /** What the editor starts from (an empty contact, or the card as the server read it). */
  base: ContactFieldsWire;
  /** What the inputs start with when not `base` (a new contact from a message). */
  start?: ContactFieldsWire | undefined;
  /** The card's values pass the checks as they are (an existing contact). */
  fromCard: boolean;
  /** New contact: the books it may be saved in, and the one chosen first. */
  choices?: BookChoice[];
  bookId?: string | null;
  /** Existing contact: "Personal · dana@example.com". */
  bookLine?: string;
  /** Existing contact: the account the book belongs to. */
  accountEmail?: string;
  photo?: string | null | undefined;
  /** Fields of the card WeMailIt cannot show (kept as they are). */
  keptCount: number;
  phone: boolean;
  online: boolean;
  busy: boolean;
  /** The server's problems with the last save (shown like the editor's own). */
  problems: Problem[] | null;
  /** Another failure of the last save, as text. */
  error: string | null;
  /** The editor has changes (true) or none (false). */
  onDirty: (dirty: boolean) => void;
  onSave: (draft: Draft, bookId: string | null) => void;
  onCancel: () => void;
  onDelete?: (() => void) | undefined;
  /** A question is shown over the editor (the phone's Back is not the editor's then). */
  paused?: boolean;
  /**
   * Fields shown read-only and sent back as they are (the server's `lockedFields`: longer
   * than WeMailIt edits, or with characters it does not write).
   */
  locked?: readonly string[];
}

const NONE: readonly string[] = [];

const TEXT_LABELS: Record<string, string> = {
  work: "Work",
  home: "Home",
  mobile: "Mobile",
  fax: "Fax",
  other: "Other",
};

/** The label choices of a row: the fixed ones, and the row's own label from the card. */
function labelOptions(fixed: readonly string[], cur: ContactLabelWire) {
  const out = fixed.map((k) => ({ value: k, text: TEXT_LABELS[k] ?? k }));
  if (cur.kind === "custom")
    out.push({ value: labelValue(cur), text: `${cur.custom ?? ""} (From The Card)` });
  else if (!fixed.includes(cur.kind))
    out.push({ value: cur.kind, text: TEXT_LABELS[cur.kind] ?? "Other" });
  return out;
}

/**
 * The contact editor (view 2): in the card pane on a computer, a full-screen page with
 * Cancel and Save in its top bar on a phone. Everything shown came from the mail server
 * or the person and is text only.
 */
export function ContactEditor({
  isNew,
  base,
  start,
  fromCard,
  choices = [],
  bookId: startBook = null,
  bookLine = "",
  accountEmail = "",
  photo,
  keptCount,
  phone,
  online,
  busy,
  problems: fromServer,
  error,
  onDirty,
  onSave,
  onCancel,
  onDelete,
  paused = false,
  locked = NONE,
}: ContactEditorProps) {
  const isLocked = (key: string) => locked.includes(key);
  const id = useId();
  const f = (name: string) => `${id}-${name}`;
  const [draft, setDraft] = useState<Draft>(() => draftOf(start ?? base));
  const [bookId, setBookId] = useState<string | null>(
    startBook ?? choices[0]?.books[0]?.id ?? null,
  );
  const [tried, setTried] = useState(false);
  const [moreNames, setMoreNames] = useState(
    () => (start ?? base).additional !== "" || (start ?? base).nickname !== "",
  );
  const [server, setServer] = useState<Problem[] | null>(fromServer);
  const [labelSheet, setLabelSheet] = useState<{
    list: "emails" | "phones" | "addresses";
    i: number;
  } | null>(null);
  const formRef = useRef<HTMLFormElement>(null);
  const summaryRef = useRef<HTMLDivElement>(null);
  const [focusAsk, setFocusAsk] = useState<{ sel: string; n: number } | null>({
    sel: `#${CSS.escape(f("given"))}`,
    n: 0,
  });

  // The server's problems come with each failed save.
  const [seenServer, setSeenServer] = useState(fromServer);
  if (fromServer !== seenServer) {
    setSeenServer(fromServer);
    setServer(fromServer);
    if (fromServer && fromServer.length > 0) {
      setTried(true);
      setFocusAsk((a) => ({ sel: "[data-errsum]", n: (a?.n ?? 0) + 1 }));
    }
  }

  const dirty = !sameFields(fieldsOfDraft(draft).fields, base);
  useEffect(() => {
    onDirty(dirty);
  }, [dirty, onDirty]);

  useLayoutEffect(() => {
    if (!focusAsk) return;
    formRef.current?.querySelector<HTMLElement>(focusAsk.sel)?.focus();
  }, [focusAsk]);

  const ask = (sel: string) => {
    setFocusAsk((a) => ({ sel, n: (a?.n ?? 0) + 1 }));
  };

  const local = tried ? validate(draft, fromCard ? base : null) : [];
  const problems: Problem[] = [...local];
  for (const p of server ?? []) if (!problems.some((x) => x.key === p.key)) problems.push(p);
  const problemOf = (key: string) => problems.find((p) => p.key === key) ?? null;
  const errId = (key: string) => f(`err-${key.replace(/\./g, "-")}`);

  const change = (next: (d: Draft) => Draft) => {
    setDraft(next);
    // A server's problem is about what was sent; a change makes it stale.
    if (server) setServer(null);
  };
  const set = <K extends keyof Draft>(key: K, value: Draft[K]) => {
    change((d) => ({ ...d, [key]: value }));
  };

  const save = () => {
    if (busy) return;
    setTried(true);
    setServer(null);
    if (validate(draft, fromCard ? base : null).length > 0) {
      ask("[data-errsum]");
      return;
    }
    onSave(draft, isNew ? bookId : null);
  };

  const fieldSelector = (key: string): string => {
    const [head, i] = key.split(".");
    if (head === "name") return `#${CSS.escape(f("given"))}`;
    if (head === "bday") return `#${CSS.escape(f("bday-d"))}`;
    if (head === "web") return `#${CSS.escape(f("web"))}`;
    if (head === "emails" || head === "phones") return `#${CSS.escape(f(`${head}-${i ?? "0"}`))}`;
    if (head === "addresses") return `#${CSS.escape(f(`addresses-${i ?? "0"}-street`))}`;
    return `#${CSS.escape(f(head ?? ""))}`;
  };

  const onKeyDown = (e: KeyboardEvent<HTMLFormElement>) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
      e.preventDefault();
      e.stopPropagation();
      save();
    }
  };

  // The phone's Back asks when there are changes (the parent shows the question; while it
  // is shown the step is given back, and taken again when the person keeps editing).
  useBackStep(phone && !paused, onCancel);

  const invalid = (key: string) =>
    problemOf(key) ? { "aria-invalid": true as const, "aria-describedby": errId(key) } : {};
  const errorLine = (key: string) => {
    const p = problemOf(key);
    return p ? (
      <p className="error" id={errId(key)}>
        <Icon name="alert" size="sm" />
        <span>{p.message}</span>
      </p>
    ) : null;
  };

  const name = nameOfFields(fieldsOfDraft(draft).fields);
  const off = !online;

  const textField = (
    key: "given" | "family" | "additional" | "nickname" | "company" | "title",
    label: string,
    errKey?: string,
  ) => (
    <div className="field">
      <label htmlFor={f(key)}>{label}</label>
      {isLocked(key) ? (
        <>
          <input
            className="input"
            id={f(key)}
            value={draft[key]}
            readOnly
            aria-describedby={f(`${key}-locked`)}
          />
          <p className="help" id={f(`${key}-locked`)}>
            This field is longer than WeMailIt edits; it stays as it is.
          </p>
        </>
      ) : (
        <input
          className="input"
          id={f(key)}
          value={draft[key]}
          maxLength={MAX.text}
          autoComplete="off"
          onChange={(e) => {
            set(key, e.target.value);
          }}
          {...(errKey ? invalid(errKey) : invalid(key))}
        />
      )}
      {!errKey && errorLine(key)}
    </div>
  );

  const labelControl = (
    list: "emails" | "phones" | "addresses",
    i: number,
    cur: ContactLabelWire,
    what: string,
  ) => {
    const fixed =
      list === "phones" ? PHONE_LABELS : list === "emails" ? EMAIL_LABELS : ADDRESS_LABELS;
    if (phone)
      return (
        <button
          type="button"
          className="c-label-btn"
          aria-haspopup="dialog"
          aria-label={`Label: ${labelText(cur)}. Change`}
          onClick={() => {
            setLabelSheet({ list, i });
          }}
        >
          {labelText(cur)}
          <Icon name="chevronDown" size="sm" />
        </button>
      );
    return (
      <>
        <label className="visually-hidden" htmlFor={f(`${list}-${String(i)}-l`)}>
          {what} Label
        </label>
        <select
          className="select c-label-select"
          id={f(`${list}-${String(i)}-l`)}
          value={labelValue(cur)}
          onChange={(e) => {
            setLabel(list, i, labelFromValue(e.target.value));
          }}
        >
          {labelOptions(fixed, cur).map((o) => (
            <option key={o.value} value={o.value}>
              {o.text}
            </option>
          ))}
        </select>
      </>
    );
  };

  const setLabel = (
    list: "emails" | "phones" | "addresses",
    i: number,
    label: ContactLabelWire,
  ) => {
    change((d) => ({
      ...d,
      [list]: (d[list] as { label: ContactLabelWire }[]).map((r, j) =>
        j === i ? { ...r, label } : r,
      ),
    }));
  };

  const rowsOf = (list: "emails" | "phones") => {
    const one = list === "emails" ? "Email Address" : "Phone Number";
    return draft[list].map((r, i) => {
      const n = `${one} ${String(i + 1)}`;
      const key = `${list}.${String(i)}`;
      return (
        <div className="c-mrow" key={r.key}>
          {labelControl(list, i, r.label, n)}
          <label className="visually-hidden" htmlFor={f(`${list}-${String(i)}`)}>
            {n}
          </label>
          <input
            className="input"
            type={list === "emails" ? "email" : "tel"}
            id={f(`${list}-${String(i)}`)}
            value={r.value}
            maxLength={list === "emails" ? MAX.email : MAX.phone}
            autoComplete="off"
            onChange={(e) => {
              const v = e.target.value;
              change((d) => ({
                ...d,
                [list]: d[list].map((x, j) => (j === i ? { ...x, value: v } : x)),
              }));
            }}
            {...invalid(key)}
          />
          <button
            type="button"
            className="icon-btn"
            aria-label={`Remove ${n}`}
            title="Remove"
            onClick={() => {
              change((d) => ({ ...d, [list]: d[list].filter((_, j) => j !== i) }));
              ask(`[data-add="${list}"]`);
            }}
          >
            <Icon name="x" />
          </button>
          {errorLine(key)}
        </div>
      );
    });
  };

  const addButton = (list: "emails" | "phones" | "addresses", text: string) => (
    <button
      type="button"
      className="btn btn-ghost c-add-btn"
      data-add={list}
      disabled={draft[list].length >= MAX.rows}
      onClick={() => {
        const n = draft[list].length;
        change((d) =>
          list === "addresses"
            ? {
                ...d,
                addresses: [
                  ...d.addresses,
                  {
                    key: rowKey(),
                    label: { kind: "home" },
                    street: "",
                    locality: "",
                    region: "",
                    code: "",
                    country: "",
                  },
                ],
              }
            : {
                ...d,
                [list]: [
                  ...d[list],
                  {
                    key: rowKey(),
                    label: { kind: list === "emails" ? "home" : "mobile" },
                    value: "",
                  },
                ],
              },
        );
        ask(
          list === "addresses"
            ? `#${CSS.escape(f(`addresses-${String(n)}-street`))}`
            : `#${CSS.escape(f(`${list}-${String(n)}`))}`,
        );
      }}
    >
      <Icon name="plus" size="sm" />
      {text}
    </button>
  );

  const section = (key: string, title: string, children: ReactNode) => (
    <section className="c-ed-sec" aria-labelledby={f(`s-${key}`)}>
      <h3 id={f(`s-${key}`)}>{title}</h3>
      {children}
    </section>
  );

  const days = Array.from({ length: 31 }, (_, i) => String(i + 1));
  const bookName = (() => {
    for (const c of choices) {
      const b = c.books.find((x) => x.id === bookId);
      if (b) return { name: b.name, email: c.email };
    }
    return null;
  })();
  const help = isNew
    ? "Saved in the address book you choose at the end, on its mail server, so it also shows in SOGo and on phones that sync that book."
    : `Saved to ${bookLine || "its address book"}${accountEmail ? ` on the mail server of ${accountEmail}` : " on the mail server"}, so the change also shows in SOGo and on phones that sync this book.`;
  const title = isNew ? "New Contact" : "Edit Contact";
  const saveDisabled = busy || off || (isNew && bookId === null);
  const saveWhy = off
    ? "Needs A Connection"
    : isNew && bookId === null
      ? "No Address Book To Save In"
      : undefined;

  const form = (
    <form
      ref={formRef}
      className="c-ed"
      noValidate
      aria-labelledby={f("h")}
      onKeyDown={onKeyDown}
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
      {problems.length > 0 && (
        <div
          className="callout bad c-ed-sum"
          role="alert"
          tabIndex={-1}
          data-errsum
          ref={summaryRef}
        >
          <Icon name="alert" />
          <div>
            <strong>
              {problems.length === 1
                ? "One thing to fix before saving"
                : `${String(problems.length)} things to fix before saving`}
            </strong>
            <ul>
              {problems.map((p) => (
                <li key={p.key}>
                  {p.key === "card" ? (
                    p.message
                  ) : (
                    <button
                      type="button"
                      className="link-btn"
                      onClick={() => {
                        ask(fieldSelector(p.key));
                      }}
                    >
                      {p.message}
                    </button>
                  )}
                </li>
              ))}
            </ul>
          </div>
        </div>
      )}
      {error && (
        <div className="callout bad c-ed-sum" role="alert">
          <Icon name="alert" />
          <div>{error}</div>
        </div>
      )}

      {section(
        "name",
        "Name",
        <>
          <div className="c-photo-row">
            <ContactPicture name={name} photo={photo} size="xl" />
            <div>
              <button
                type="button"
                className="btn btn-secondary"
                aria-disabled="true"
                aria-describedby={f("photo-help")}
                onClick={(e) => {
                  e.preventDefault();
                }}
              >
                <Icon name="image" size="sm" />
                Add Photo
              </button>
              <p className="help" id={f("photo-help")}>
                Photos on a card are shown; adding or changing one comes later.
              </p>
            </div>
          </div>
          <div className="c-grid2">
            {textField("given", "First Name", "name")}
            {textField("family", "Last Name", "name")}
          </div>
          {errorLine("name")}
          {moreNames ? (
            <div className="c-grid2">
              {textField("additional", "Middle Name")}
              {textField("nickname", "Nickname")}
            </div>
          ) : (
            <button
              type="button"
              className="btn btn-ghost c-add-btn"
              onClick={() => {
                setMoreNames(true);
                ask(`#${CSS.escape(f("additional"))}`);
              }}
            >
              <Icon name="plus" size="sm" />
              More Name Fields
            </button>
          )}
          <div className="c-grid2">
            {textField("company", "Company", "name")}
            {textField("title", "Job Title")}
          </div>
        </>,
      )}

      {section(
        "emails",
        "Email",
        <>
          {rowsOf("emails")}
          {addButton("emails", "Add Email Address")}
        </>,
      )}
      {section(
        "phones",
        "Phone",
        <>
          {rowsOf("phones")}
          {addButton("phones", "Add Phone Number")}
        </>,
      )}
      {section(
        "addresses",
        "Postal Address",
        <>
          {draft.addresses.map((a, i) => {
            const p = `addresses-${String(i)}`;
            const n = `Postal Address ${String(i + 1)}`;
            const setPart = (
              part: "street" | "locality" | "region" | "code" | "country",
              v: string,
            ) => {
              change((d) => ({
                ...d,
                addresses: d.addresses.map((x, j) => (j === i ? { ...x, [part]: v } : x)),
              }));
            };
            const input = (part: "locality" | "region" | "code" | "country", label: ReactNode) => (
              <div className="field">
                <label htmlFor={f(`${p}-${part}`)}>{label}</label>
                <input
                  className="input"
                  id={f(`${p}-${part}`)}
                  value={a[part]}
                  maxLength={MAX.text}
                  autoComplete="off"
                  onChange={(e) => {
                    setPart(part, e.target.value);
                  }}
                />
              </div>
            );
            return (
              <fieldset className="c-arow" key={a.key}>
                <legend className="visually-hidden">{n}</legend>
                <div className="c-arow-head">
                  {labelControl("addresses", i, a.label, n)}
                  <span className="spacer" />
                  <button
                    type="button"
                    className="icon-btn"
                    aria-label={`Remove ${n}`}
                    title="Remove"
                    onClick={() => {
                      change((d) => ({ ...d, addresses: d.addresses.filter((_, j) => j !== i) }));
                      ask(`[data-add="addresses"]`);
                    }}
                  >
                    <Icon name="x" />
                  </button>
                </div>
                <div className="c-addr-grid">
                  <div className="field c-wide-field">
                    <label htmlFor={f(`${p}-street`)}>Street</label>
                    <textarea
                      className="input"
                      rows={2}
                      id={f(`${p}-street`)}
                      value={a.street}
                      maxLength={MAX.text}
                      onChange={(e) => {
                        setPart("street", e.target.value);
                      }}
                    />
                  </div>
                  {input("locality", "City")}
                  {input("code", "Postal Code")}
                  {input(
                    "region",
                    <>
                      Region <span className="opt">(Optional)</span>
                    </>,
                  )}
                  {input("country", "Country")}
                </div>
                {errorLine(`addresses.${String(i)}`)}
              </fieldset>
            );
          })}
          {addButton("addresses", "Add Postal Address")}
        </>,
      )}

      {section(
        "more",
        "More",
        <>
          <fieldset className="c-bday-set">
            <legend>
              Birthday <span className="opt">(the year is optional)</span>
            </legend>
            <div className="c-bday">
              <label className="visually-hidden" htmlFor={f("bday-d")}>
                Birthday Day
              </label>
              <select
                className="select"
                id={f("bday-d")}
                value={draft.bday.d}
                onChange={(e) => {
                  const v = e.target.value;
                  change((d) => ({ ...d, bday: { ...d.bday, d: v } }));
                }}
                {...invalid("bday")}
              >
                <option value="">Day</option>
                {days.map((d) => (
                  <option key={d} value={d}>
                    {d}
                  </option>
                ))}
              </select>
              <label className="visually-hidden" htmlFor={f("bday-m")}>
                Birthday Month
              </label>
              <select
                className="select"
                id={f("bday-m")}
                value={draft.bday.m}
                onChange={(e) => {
                  const v = e.target.value;
                  change((d) => ({ ...d, bday: { ...d.bday, m: v } }));
                }}
                {...invalid("bday")}
              >
                <option value="">Month</option>
                {MONTHS.map((m, i) => (
                  <option key={m} value={String(i + 1)}>
                    {m}
                  </option>
                ))}
              </select>
              <label className="visually-hidden" htmlFor={f("bday-y")}>
                Birthday Year
              </label>
              <input
                className="input c-bday-y"
                id={f("bday-y")}
                inputMode="numeric"
                placeholder="Year"
                maxLength={4}
                value={draft.bday.y}
                onChange={(e) => {
                  const v = e.target.value;
                  change((d) => ({ ...d, bday: { ...d.bday, y: v } }));
                }}
                {...invalid("bday")}
              />
            </div>
            {errorLine("bday")}
          </fieldset>
          <div className="field">
            <label htmlFor={f("web")}>Website</label>
            <input
              className="input"
              type="url"
              id={f("web")}
              placeholder="https://"
              value={draft.website}
              maxLength={MAX.url}
              onChange={(e) => {
                set("website", e.target.value);
              }}
              {...invalid("web")}
            />
            {errorLine("web")}
          </div>
          <div className="field">
            <label htmlFor={f("note")}>Notes</label>
            {isLocked("note") ? (
              <>
                <textarea
                  className="input"
                  rows={3}
                  id={f("note")}
                  value={draft.note}
                  readOnly
                  aria-describedby={f("note-locked")}
                />
                <p className="help" id={f("note-locked")}>
                  This note is longer than WeMailIt edits, or holds characters it does not write; it
                  stays as it is. Change it in SOGo.
                </p>
              </>
            ) : (
              // No maxLength: a longer note (pasted, say) is never cut silently; the check
              // on Save says the limit instead.
              <textarea
                className="input"
                rows={3}
                id={f("note")}
                value={draft.note}
                onChange={(e) => {
                  set("note", e.target.value);
                }}
                {...invalid("note")}
              />
            )}
            {errorLine("note")}
          </div>
        </>,
      )}

      {section(
        "book",
        "Address Book",
        isNew ? (
          <div className="field">
            <label htmlFor={f("book")}>Save In</label>
            <select
              className="select c-book-select"
              id={f("book")}
              value={bookId ?? ""}
              onChange={(e) => {
                setBookId(e.target.value);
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
            <p className="help">
              Only your own address books are offered; shared books and the directory are read-only.
            </p>
          </div>
        ) : (
          <>
            <p className="c-save-in">
              <Icon name="contacts" size="sm" />
              {bookLine}
            </p>
            <p className="help">Moving a contact to another address book comes later.</p>
          </>
        ),
      )}
      {keptCount > 0 && (
        <div className="c-kept" role="note">
          <Icon name="info" size="sm" />
          <span>
            This card has {plural(keptCount, "more field", "more fields")} that WeMailIt cannot
            show. Saving keeps{" "}
            {keptCount === 1 ? "it exactly as it is" : "them exactly as they are"}.
          </span>
        </div>
      )}

      {phone ? (
        !isNew &&
        onDelete && (
          <div className="c-ed-phone-delete">
            <button
              type="button"
              className="btn btn-ghost danger c-block"
              disabled={off}
              title={off ? "Needs A Connection" : undefined}
              onClick={onDelete}
            >
              <Icon name="trash" size="sm" />
              Delete Contact…
            </button>
          </div>
        )
      ) : (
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
              Delete Contact…
            </button>
          )}
          <span className="spacer" />
          <button type="button" className="btn btn-secondary" onClick={onCancel}>
            Cancel
          </button>
          <button
            type="submit"
            className="btn btn-primary"
            title={saveWhy ?? "Save Contact (Ctrl+S)"}
            disabled={saveDisabled}
          >
            <Icon name={busy ? "loader" : "check"} size="sm" />
            {busy ? "Saving…" : "Save Contact"}
          </button>
        </div>
      )}
      {isNew && bookName === null && choices.length === 0 && (
        <p className="help">There is no address book of your own to save in.</p>
      )}
    </form>
  );

  const sheetRow = labelSheet
    ? (draft[labelSheet.list][labelSheet.i] as { label: ContactLabelWire } | undefined)
    : undefined;
  const labelPicker =
    labelSheet && sheetRow ? (
      <Sheet
        title="Label"
        onClose={() => {
          setLabelSheet(null);
        }}
      >
        <div className="sheet-list">
          {labelOptions(
            labelSheet.list === "phones"
              ? PHONE_LABELS
              : labelSheet.list === "emails"
                ? EMAIL_LABELS
                : ADDRESS_LABELS,
            sheetRow.label,
          ).map((o) => (
            <SheetItem
              key={o.value}
              icon={o.value === labelValue(sheetRow.label) ? "check" : "tag"}
              label={o.text}
              onClick={() => {
                setLabel(labelSheet.list, labelSheet.i, labelFromValue(o.value));
                setLabelSheet(null);
              }}
            />
          ))}
        </div>
      </Sheet>
    ) : null;

  if (phone)
    return (
      <div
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
            onClick={save}
          >
            {busy ? "Saving…" : "Save"}
          </button>
        </header>
        <div className="c-card-scroll">{form}</div>
        {labelPicker}
      </div>
    );

  return (
    <section className="c-card c-ed-pane" aria-label="Contact Editor">
      <div className="c-card-scroll">{form}</div>
    </section>
  );
}
