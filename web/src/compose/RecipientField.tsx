import {
  forwardRef,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";

import type { CompletionWire, RecipientsWire } from "../api/types.ts";
import { initialsOf, labelText, wordsStart } from "../contacts/names.ts";
import { dayMonth } from "../mail/format.ts";
import { Icon } from "../ui/Icon.tsx";
import { parseRecipient, type Recipient, sameAddress, splitRecipients } from "./addresses.ts";
import { addedText, lookupFailure, mergeMembers, recipientsOf } from "./listRecipients.ts";
import type { KnownPerson } from "./peopleBook.ts";

export interface RecipientFieldHandle {
  /** Turns typed text into chips; returns the field's recipients afterwards. */
  commit: () => Recipient[];
  focus: () => void;
  /** Focuses the first incomplete chip. */
  focusBad: () => void;
}

/** Address completion from contacts and Recently Written To (the server's). */
export interface Completion {
  completeAddresses: (q: string, limit?: number) => Promise<CompletionWire>;
  forgetRecent: (address: string | null) => Promise<number>;
  /** Round three: a picked list becomes its members. Left out, no lists are suggested. */
  contactRecipients?: (ids: string[]) => Promise<RecipientsWire>;
}

/** Suggestions are asked for after typing pauses this long. */
export const COMPLETION_DELAY_MS = 150;
/** The server takes at most 200 characters. */
const MAX_QUERY_CHARS = 200;
/** At most this many of each group are shown (design/mockups/contacts.html, view 3). */
export const MAX_CONTACT_SUGGESTIONS = 5;
export const MAX_RECENT_SUGGESTIONS = 3;
export const MAX_LIST_SUGGESTIONS = 2;

const count = (n: number, one: string, many: string) => `${String(n)} ${n === 1 ? one : many}`;
const noneMine = () => false;

/** The server's answer for the words it was asked about, or that it could not answer. */
type Answer = { query: string; result: CompletionWire } | { query: string; failed: true };

interface RecipientFieldProps {
  id: string;
  label: string;
  recipients: Recipient[];
  onChange: (recipients: Recipient[]) => void;
  disabled: boolean;
  /** How many more recipients the message may have (all fields together). */
  room: number;
  onTooMany: () => void;
  error: string | null;
  placeholder?: string;
  /** Suggestions from the person's own loaded mail (used when there is no `completion`). */
  suggest: (query: string, exclude: (address: string) => boolean) => KnownPerson[];
  /** Everyone already on the message (and the person's own addresses), left out of suggestions. */
  present: (address: string) => boolean;
  /** The person's own addresses: never added from a list (told apart in the announcement). */
  mine?: (address: string) => boolean;
  /** Contacts and Recently Written To; null: suggestions from the person's own mail. */
  completion?: Completion | null;
  tools?: ReactNode;
  help?: ReactNode;
  hidden?: boolean;
}

/** One suggestion. Every text in it comes from the server or the mail: shown as text only. */
interface Option {
  kind: "contact" | "recent" | "mail" | "list";
  name: string;
  address: string;
  /** The address's label, when the contact has several. */
  detail: string | null;
  /** Its address book. */
  source: string | null;
  /** A list: its contact id and how many members it has (`address` is empty). */
  list?: { contactId: string; members: number };
}

interface Group {
  key: string;
  label: string;
  options: Option[];
}

/**
 * The suggestion groups of an answer. `narrow`: the words typed since it was asked for;
 * the older answer is shown filtered by them until the new one arrives.
 */
function groupsOf(
  answer: CompletionWire,
  exclude: (address: string) => boolean,
  narrow: string | null,
  lists: boolean,
): Group[] {
  const groups: Group[] = [];
  const fits = (name: string, address: string) =>
    narrow === null || wordsStart(`${name} ${address}`, narrow);
  const now = new Date();
  const contacts = answer.contacts
    .filter((c) => !exclude(c.address) && fits(c.name, c.address))
    .slice(0, MAX_CONTACT_SUGGESTIONS)
    .map((c): Option => ({
      kind: "contact",
      name: c.name,
      address: c.address,
      detail: labelText(c.label),
      source: c.bookName || null,
    }));
  if (contacts.length > 0) groups.push({ key: "c", label: "Contacts", options: contacts });
  // Lists (view 3): after Contacts, before Recently Written To; picked, each member is added.
  const listed = lists
    ? answer.lists
        .filter((l) => narrow === null || wordsStart(l.name, narrow))
        .slice(0, MAX_LIST_SUGGESTIONS)
        .map((l): Option => ({
          kind: "list",
          name: l.name,
          address: "",
          detail: null,
          source: l.bookName || null,
          list: { contactId: l.contactId, members: l.members },
        }))
    : [];
  if (listed.length > 0) groups.push({ key: "l", label: "Lists", options: listed });
  const recent = answer.recent
    .filter((r) => !exclude(r.address) && fits(r.name ?? "", r.address))
    .slice(0, MAX_RECENT_SUGGESTIONS)
    .map((r): Option => ({
      kind: "recent",
      name: r.name?.trim() ?? "",
      address: r.address,
      detail: null,
      source: `Last Written ${dayMonth(new Date(r.lastSentAt * 1000), now)}`,
    }));
  if (recent.length > 0) groups.push({ key: "r", label: "Recently Written To", options: recent });
  return groups;
}

/** One recipient row: chips, a text field, suggestions from contacts or the person's mail. */
export const RecipientField = forwardRef<RecipientFieldHandle, RecipientFieldProps>(
  function RecipientField(
    {
      id,
      label,
      recipients,
      onChange,
      disabled,
      room,
      onTooMany,
      error,
      placeholder,
      suggest,
      present,
      mine = noneMine,
      completion,
      tools,
      help,
      hidden,
    },
    ref,
  ) {
    const [text, setText] = useState("");
    const [active, setActive] = useState(0);
    const [dismissed, setDismissed] = useState(false);
    // The last answer of the server, for the words it was asked about.
    const [answer, setAnswer] = useState<Answer | null>(null);
    const [status, setStatus] = useState("");
    const asked = useRef(0);
    // Enter or Tab pressed on words that are not a whole address while their suggestions
    // were still coming: the first suggestion is added once they come.
    const waiting = useRef<string | null>(null);
    const input = useRef<HTMLInputElement>(null);
    const row = useRef<HTMLDivElement>(null);
    const listId = `${id}-suggest`;
    const errorId = `${id}-err`;

    const query = text.trim();
    const withLists = !!completion?.contactRecipients;
    // How many picked lists are being turned into their members.
    const [expanding, setExpanding] = useState(0);
    // The field as it is now (not as it was when a list was picked): a list's members are
    // merged into it when they arrive, so nothing typed, added or removed meanwhile is lost
    // or brought back. Kept current after every render and every change made here.
    const latest = useRef({ recipients, room, present, mine, onChange, onTooMany, text });
    useLayoutEffect(() => {
      latest.current = { recipients, room, present, mine, onChange, onTooMany, text };
    });
    /** Changes the field's recipients (based on `latest`, never on an older render's). */
    const emit = (next: Recipient[]) => {
      const l = latest.current;
      latest.current = {
        ...l,
        recipients: next,
        room: l.room - (next.length - l.recipients.length),
      };
      l.onChange(next);
    };
    const askable =
      !!completion &&
      !disabled &&
      !dismissed &&
      query !== "" &&
      Array.from(query).length <= MAX_QUERY_CHARS;

    useEffect(() => {
      if (!askable) return;
      const n = ++asked.current;
      const timer = window.setTimeout(() => {
        completion.completeAddresses(query).then(
          (result) => {
            // Only the answer to the latest words is shown.
            if (n !== asked.current) return;
            setAnswer({ query, result });
            if (waiting.current === query) {
              waiting.current = null;
              settle.current(result);
            }
          },
          () => {
            // Not "nothing found": the suggestions could not be loaded.
            if (n !== asked.current) return;
            setAnswer({ query, failed: true });
            if (waiting.current === query) {
              waiting.current = null;
              settle.current(null);
            }
          },
        );
      }, COMPLETION_DELAY_MS);
      return () => {
        window.clearTimeout(timer);
      };
    }, [askable, completion, query]);

    let groups: Group[] = [];
    let answered = false;
    let failed = false;
    // Asked (or about to be) and not answered yet.
    const pending = askable && answer?.query !== query;
    if (completion) {
      if (askable && answer?.query === query) {
        if ("failed" in answer) failed = true;
        else {
          answered = true;
          groups = groupsOf(answer.result, present, null, withLists);
        }
      } else if (askable && answer && !("failed" in answer)) {
        // The last answer, narrowed to what is typed now, until the new one comes.
        groups = groupsOf(answer.result, present, query, withLists);
      }
    } else if (!disabled && !dismissed) {
      const hits = suggest(text, present);
      if (hits.length > 0)
        groups = [
          {
            key: "m",
            label: "From Your Mail",
            options: hits.map((p) => ({
              kind: "mail",
              name: p.name,
              address: p.address,
              detail: null,
              source: null,
            })),
          },
        ];
    }
    const options = groups.flatMap((g) => g.options);
    const open = options.length > 0;
    const current = open ? Math.min(active, options.length - 1) : 0;
    const noneFound = answered && !open;
    // The highlighted suggestion stays in view.
    useEffect(() => {
      if (!open) return;
      // (Not every environment has it: the tests' document does not.)
      const el = document.getElementById(`${listId}-${String(current)}`) as {
        scrollIntoView?: (options: ScrollIntoViewOptions) => void;
      } | null;
      el?.scrollIntoView?.({ block: "nearest" });
    }, [open, current, listId]);

    /** Typed or picked one by one: the same address only once in this field. */
    const add = (more: Recipient[]): Recipient[] => {
      const l = latest.current;
      const next = [...l.recipients];
      let left = l.room;
      for (const r of more) {
        // The same address only once (an incomplete one too, as typed).
        if (next.some((x) => !x.bad === !r.bad && sameAddress(x.address, r.address))) continue;
        if (left <= 0) {
          l.onTooMany();
          break;
        }
        next.push(r);
        left -= 1;
      }
      return next;
    };

    const commitText = (value: string): Recipient[] => {
      const parsed = splitRecipients(value)
        .map(parseRecipient)
        .filter((r): r is Recipient => r !== null);
      setText("");
      latest.current.text = "";
      setActive(0);
      if (parsed.length === 0) return latest.current.recipients;
      const next = add(parsed);
      emit(next);
      return next;
    };

    /**
     * Enter or Tab on words that are not a whole address: the highlighted suggestion; while
     * its suggestions are still coming, waits for them.
     */
    const settle = useRef<(result: CompletionWire | null) => void>(() => undefined);
    useEffect(() => {
      settle.current = (result) => {
        const first = result
          ? groupsOf(result, present, null, withLists).flatMap((g) => g.options)[0]
          : null;
        if (first) pick(first);
        else if (result) commitText(text);
        else setStatus("Suggestions cannot be loaded now. Type the whole address.");
      };
    });

    /**
     * A picked list: its members are asked for and merged into the field as it is when they
     * arrive. Another list may be picked meanwhile; each is applied when its answer comes.
     * Members already on the message (any field) or the person's own address are not added
     * again, nor any past the recipient limit; the announcement says how many and why.
     */
    const pickList = (option: Option, list: { contactId: string; members: number }) => {
      const expand = completion?.contactRecipients;
      if (!expand) return;
      const typed = text;
      setExpanding((n) => n + 1);
      setText("");
      latest.current.text = "";
      setActive(0);
      setStatus(`Adding ${option.name}…`);
      expand([list.contactId])
        .then(
          (r) => {
            const l = latest.current;
            const m = mergeMembers(l.recipients, recipientsOf(r), {
              present: l.present,
              mine: l.mine,
              room: l.room,
            });
            if (m.added > 0) emit(m.next);
            if (m.overLimit > 0) l.onTooMany();
            setStatus(addedText(option.name, m.added, { ...m, ...r }));
          },
          (e: unknown) => {
            // What was typed before the pick comes back, unless something was typed since.
            if (latest.current.text === "" && typed.trim() !== "") {
              setText(typed);
              latest.current.text = typed;
            }
            setStatus(`${option.name} could not be added: ${lookupFailure(e)}`);
          },
        )
        .finally(() => {
          setExpanding((n) => n - 1);
        });
      input.current?.focus();
    };

    const pick = (option: Option) => {
      if (option.list) {
        pickList(option, option.list);
        return;
      }
      const r: Recipient = option.name
        ? { name: option.name, address: option.address }
        : { address: option.address };
      emit(add([r]));
      setText("");
      latest.current.text = "";
      setActive(0);
      setStatus(
        option.name ? `${option.name}, ${option.address}, added.` : `${option.address} added.`,
      );
      input.current?.focus();
    };

    const forget = (option: Option) => {
      if (!completion || option.kind !== "recent") return;
      const shown = option.name || option.address;
      completion.forgetRecent(option.address).then(
        () => {
          setAnswer((a) =>
            a && !("failed" in a)
              ? {
                  query: a.query,
                  result: {
                    ...a.result,
                    recent: a.result.recent.filter((r) => !sameAddress(r.address, option.address)),
                  },
                }
              : a,
          );
          setActive(0);
          setStatus(`${shown} forgotten. It is no longer suggested.`);
        },
        (e: unknown) => {
          setStatus(
            `${shown} could not be forgotten: ${e instanceof Error ? e.message : String(e)}`,
          );
        },
      );
    };

    useImperativeHandle(ref, () => ({
      commit: () => (text.trim() ? commitText(text) : latest.current.recipients),
      focus: () => input.current?.focus(),
      focusBad: () => row.current?.querySelector<HTMLElement>(".rchip.bad .lbl")?.focus(),
    }));

    const remove = (index: number) => {
      emit(latest.current.recipients.filter((_, i) => i !== index));
      input.current?.focus();
    };

    const editBad = (index: number) => {
      const chip = latest.current.recipients[index];
      if (!chip) return;
      emit(latest.current.recipients.filter((_, i) => i !== index));
      const typed = chip.name ? `${chip.name} <${chip.address}>` : chip.address;
      setText(typed);
      latest.current.text = typed;
      input.current?.focus();
    };

    const hasRecent = groups.some((g) => g.key === "r");
    let index = 0;

    return (
      <div className={error ? "frow err" : "frow"} ref={row} hidden={hidden}>
        <label htmlFor={id}>{label}</label>
        <div className="chipbox">
          {recipients.map((r, i) =>
            r.bad ? (
              <span key={`${r.address}-${String(i)}`} className="rchip bad">
                <Icon name="alert" size="sm" className="warn-i" />
                <span
                  className="lbl"
                  tabIndex={disabled ? -1 : 0}
                  role="button"
                  title="Not a complete address. Select it to edit it."
                  onClick={() => {
                    if (!disabled) editBad(i);
                  }}
                  onKeyDown={(e) => {
                    if (!disabled && (e.key === "Enter" || e.key === " ")) {
                      e.preventDefault();
                      editBad(i);
                    }
                  }}
                >
                  {r.address}
                </span>
                {!disabled && (
                  <button
                    type="button"
                    className="x"
                    aria-label={`Remove ${r.address}`}
                    title="Remove"
                    onClick={() => {
                      remove(i);
                    }}
                  >
                    <Icon name="x" size="sm" />
                  </button>
                )}
              </span>
            ) : (
              <span key={`${r.address}-${String(i)}`} className="rchip">
                <span className="lbl" title={r.address}>
                  {r.name ?? r.address}
                  {r.name && <span className="visually-hidden"> {r.address}</span>}
                </span>
                {!disabled && (
                  <button
                    type="button"
                    className="x"
                    aria-label={`Remove ${r.name ?? r.address}`}
                    title="Remove"
                    onClick={() => {
                      remove(i);
                    }}
                  >
                    <Icon name="x" size="sm" />
                  </button>
                )}
              </span>
            ),
          )}
          {!disabled && (
            <input
              ref={input}
              id={id}
              type="text"
              role="combobox"
              aria-autocomplete="list"
              aria-expanded={open}
              {...(open
                ? {
                    "aria-controls": listId,
                    "aria-activedescendant": `${listId}-${String(current)}`,
                  }
                : {})}
              {...(error ? { "aria-invalid": true, "aria-describedby": errorId } : {})}
              aria-busy={expanding > 0 || undefined}
              autoComplete="off"
              spellCheck={false}
              placeholder={recipients.length === 0 ? placeholder : undefined}
              value={text}
              onChange={(e) => {
                waiting.current = null;
                const value = e.target.value;
                if (/[,;\n]$/.test(value)) commitText(value);
                else {
                  setText(value);
                  latest.current.text = value;
                  setActive(0);
                  setDismissed(false);
                }
              }}
              onPaste={(e) => {
                const pasted = e.clipboardData.getData("text/plain");
                if (/[,;\n]/.test(pasted)) {
                  e.preventDefault();
                  commitText(text + pasted);
                }
              }}
              onKeyDown={(e) => {
                // Typing with an input method (Japanese, Chinese…): its keys are its own.
                if (e.nativeEvent.isComposing || e.key === "Process") return;
                const hit = open ? options[current] : undefined;
                const whole = parseRecipient(text)?.bad === false;
                // Words that are not a whole address, their suggestions still coming: wait.
                if (
                  (e.key === "Enter" || (e.key === "Tab" && !e.shiftKey)) &&
                  !e.ctrlKey &&
                  !e.metaKey &&
                  pending &&
                  !whole
                ) {
                  e.preventDefault();
                  waiting.current = query;
                  return;
                }
                if (e.key === "ArrowDown" && open) {
                  e.preventDefault();
                  setActive((current + 1) % options.length);
                } else if (e.key === "ArrowUp" && open) {
                  e.preventDefault();
                  setActive((current - 1 + options.length) % options.length);
                } else if (e.key === "Delete" && e.shiftKey && hit?.kind === "recent") {
                  e.preventDefault();
                  forget(hit);
                } else if (e.key === "Enter" && !e.ctrlKey && !e.metaKey) {
                  if (hit) {
                    e.preventDefault();
                    pick(hit);
                  } else if (text.trim()) {
                    e.preventDefault();
                    commitText(text);
                  }
                } else if (e.key === "Tab" && !e.shiftKey && hit) {
                  e.preventDefault();
                  pick(hit);
                } else if (e.key === "Tab" && text.trim()) {
                  commitText(text);
                } else if (e.key === "Escape" && (open || noneFound || failed)) {
                  e.stopPropagation();
                  setDismissed(true);
                } else if (e.key === "Backspace" && text === "" && recipients.length > 0) {
                  emit(latest.current.recipients.slice(0, -1));
                }
              }}
              onBlur={() => {
                if (text.trim()) commitText(text);
              }}
            />
          )}
          {open && (
            <div className="menu suggest">
              <div role="listbox" id={listId} aria-label="Suggested Recipients">
                {groups.map((g) => {
                  const headingId = `${listId}-g${g.key}`;
                  return (
                    <div key={g.key} role="group" aria-labelledby={headingId}>
                      <div className="menu-cap" id={headingId} role="presentation">
                        {g.label}
                      </div>
                      {g.options.map((o) => {
                        const i = index++;
                        const who = o.name || o.address;
                        const sub = o.list
                          ? `${count(o.list.members, "member", "members")}, each added`
                          : o.kind === "recent" && !o.name
                            ? "Not in your contacts"
                            : o.name
                              ? o.address + (o.detail ? ` (${o.detail})` : "")
                              : o.detail;
                        return (
                          <div
                            key={`${g.key}-${o.list?.contactId ?? o.address}`}
                            id={`${listId}-${String(i)}`}
                            className={i === current ? "opt active" : "opt"}
                            role="option"
                            aria-selected={i === current}
                            onMouseDown={(e) => {
                              e.preventDefault();
                              pick(o);
                            }}
                          >
                            <span className="avatar sm" aria-hidden="true">
                              {o.list ? <Icon name="list" size="sm" /> : initialsOf(who)}
                            </span>
                            <span className="sg-main">
                              {who}
                              {sub && <span className="sub2">{sub}</span>}
                            </span>
                            {o.source && <span className="sg-src">{o.source}</span>}
                          </div>
                        );
                      })}
                    </div>
                  );
                })}
              </div>
              <div className="foot" aria-hidden="true">
                ↑ ↓ Choose · Enter Add · Esc Close
                {hasRecent && " · Shift+Delete Forget A Recent Address"}
              </div>
            </div>
          )}
          {noneFound && (
            <div className="menu suggest">
              <p className="sg-empty">
                No contact or recent address starts with “{query}”. Type the whole address and press
                Enter.
              </p>
            </div>
          )}
          {failed && !dismissed && (
            <div className="menu suggest">
              <p className="sg-empty">
                Suggestions cannot be loaded now. Type the whole address and press Enter.
              </p>
            </div>
          )}
        </div>
        {tools ?? <span />}
        {help}
        {error && (
          <p className="frow-error error" id={errorId}>
            <Icon name="alert" size="sm" />
            <span>{error}</span>
          </p>
        )}
        <span className="visually-hidden" aria-live="polite">
          {status}
        </span>
      </div>
    );
  },
);
