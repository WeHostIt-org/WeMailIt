/**
 * The rule editor of Settings → Filters (design/mockups/filters.html, view 2): a page
 * with the rule's name, its conditions (All Of These / Any Of These), what to do, Stop
 * Processing More Rules and the rule in plain words. Save Rule checks the form first: a
 * summary at the top links to each problem and gets the focus; the problems clear as
 * they are fixed. Saving itself (and the server's answer) is the page's.
 *
 * Show Sieve Code shows, read-only and as plain text, what WeMailIt stores on the server
 * for this rule (its own section of the script), as last saved.
 */

import {
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react";

import type { MailFolderWire } from "../api/types.ts";
import { Icon, type IconName } from "../ui/Icon.tsx";
import {
  ACTIONS,
  FIELDS,
  MATCHERS,
  headerNameBad,
  SIZE_OPS,
  UNITS,
  newAction,
  missingFolder,
  newCondition,
  problemLabel,
  summary,
  validate,
  type ActDraft,
  type ActKind,
  type CondDraft,
  type CondField,
  type Problems,
  type RuleDraft,
  type SaveProblem,
  type ValidateContext,
  type Words,
} from "./filtersModel.ts";

/** The plain words of a rule, with what was typed or chosen in bold. */
export function PlainWords({ words }: { words: Words[] }) {
  return (
    <>
      {words.map((w, i) =>
        w.arrow ? (
          <span key={i} className="flt-arrow" aria-label="then" role="img">
            →
          </span>
        ) : w.strong ? (
          <b key={i}>{w.text}</b>
        ) : (
          <span key={i}>{w.text}</span>
        ),
      )}
    </>
  );
}

function ErrorLine({ id, text }: { id: string; text: string }) {
  return (
    <p className="error flt-error" id={id}>
      <Icon name="alert" size="sm" />
      <span>{text}</span>
    </p>
  );
}

const ROLE_ICON: Record<string, IconName> = {
  inbox: "inbox",
  sent: "send",
  drafts: "draft",
  archive: "archive",
  junk: "spam",
  trash: "trash",
};

/**
 * The folder picker of a Move To / Copy To row (as the mail window's Move To picker): a
 * filter box and the folders; Up and Down choose, Enter picks, Escape closes and gives
 * the focus back to the folder button.
 */
function FolderPicker({
  title,
  email,
  folders: given,
  failed,
  onRetry,
  onChoose,
  onClose,
}: {
  title: string;
  email: string;
  /** Null while they are read, or when reading them failed (`failed`). */
  folders: MailFolderWire[] | null;
  failed: boolean;
  onRetry: () => void;
  onChoose: (name: string) => void;
  onClose: () => void;
}) {
  const folders = given ?? [];
  const box = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const listId = useId();
  const [filter, setFilter] = useState("");
  const [active, setActive] = useState(0);
  const q = filter.trim().toLowerCase();
  const shown = folders.filter((f) => f.selectable && (!q || f.name.toLowerCase().includes(q)));
  const at = Math.min(active, Math.max(0, shown.length - 1));

  useLayoutEffect(() => {
    input.current?.focus();
  }, []);
  const close = useRef(onClose);
  useEffect(() => {
    close.current = onClose;
  });
  useEffect(() => {
    const down = (e: MouseEvent) => {
      if (box.current && e.target instanceof Node && !box.current.contains(e.target))
        close.current();
    };
    document.addEventListener("mousedown", down);
    return () => {
      document.removeEventListener("mousedown", down);
    };
  }, []);

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (!shown.length) return;
      const step = e.key === "ArrowDown" ? 1 : shown.length - 1;
      setActive((at + step) % shown.length);
    } else if (e.key === "Enter") {
      e.preventDefault();
      const f = shown[at];
      if (f) onChoose(f.name);
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onClose();
    }
  };

  return (
    <div className="flt-picker" role="dialog" aria-label={title} ref={box}>
      <div className="picker-h">
        {title}
        <span>{email}</span>
      </div>
      <div className="picker-filter">
        <Icon name="search" size="sm" />
        <input
          ref={input}
          type="text"
          role="combobox"
          aria-label="Filter Folders"
          placeholder="Filter Folders"
          aria-expanded="true"
          aria-controls={listId}
          aria-activedescendant={shown.length ? `${listId}-${String(at)}` : undefined}
          value={filter}
          autoComplete="off"
          spellCheck={false}
          onChange={(e) => {
            setFilter(e.target.value);
            setActive(0);
          }}
          onKeyDown={onKeyDown}
        />
      </div>
      <div className="picker-list" id={listId} role="listbox" aria-label="Folders">
        {shown.length ? (
          shown.map((f, i) => {
            const nested = !q && f.delimiter && f.name.includes(f.delimiter);
            const label =
              nested && f.delimiter ? (f.name.split(f.delimiter).pop() ?? f.name) : f.name;
            return (
              <button
                type="button"
                role="option"
                key={f.id}
                id={`${listId}-${String(i)}`}
                tabIndex={-1}
                aria-selected={i === at}
                className={`picker-opt${nested ? " flt-indent" : ""}`}
                onClick={() => {
                  onChoose(f.name);
                }}
              >
                <Icon name={ROLE_ICON[f.role ?? ""] ?? "folder"} />
                <span className="nm">{label}</span>
                {f.role === "trash" && <span className="flt-hint">Use Delete</span>}
              </button>
            );
          })
        ) : (
          <div className="flt-picker-empty" role="status">
            {failed ? (
              <>
                The folders of this account could not be loaded.
                <span className="flt-acts-row">
                  <button type="button" className="btn btn-secondary btn-sm" onClick={onRetry}>
                    <Icon name="refresh" size="sm" />
                    Try Again
                  </button>
                </span>
              </>
            ) : given === null ? (
              "Loading the folders…"
            ) : folders.length ? (
              <>
                No folder matches “{filter}”.
                <br />
                Check the spelling, or clear the filter.
              </>
            ) : (
              "This account has no folders to choose."
            )}
          </div>
        )}
      </div>
      <div className="flt-picker-foot" aria-hidden="true">
        <span>↑↓ Choose</span>
        <span>Enter Pick</span>
        <span>Esc Close</span>
      </div>
    </div>
  );
}

export interface RuleEditorProps {
  draft: RuleDraft;
  onChange: (draft: RuleDraft) => void;
  isNew: boolean;
  /** The account's address. */
  email: string;
  folders: MailFolderWire[] | null;
  /** Reading the account's folders failed: the folder picker says so and offers Try Again. */
  foldersFailed: boolean;
  onRetryFolders: () => void;
  ctx: ValidateContext;
  /** The server's problems with this rule (`422`), shown like the form's own. */
  serverErrors: Problems;
  /** Why the last save changed nothing. */
  notice: SaveProblem | null;
  /** Changed elsewhere: read the new version (the rule stays here). */
  onReload: () => void;
  reloading: boolean;
  saving: boolean;
  /** Bumped by the page after a failed save: the notice or the summary gets the focus. */
  focusKey: number;
  /** The form is valid: save it. */
  onSave: () => void;
  onCancel: () => void;
  onDelete: () => void;
  /**
   * Show Sieve Code: the rule's code as stored on the server; null for a rule that is not
   * saved yet.
   */
  storedCode?: string | null | undefined;
  /** Also Apply To Mail Already In Inbox can be offered (the client can). */
  canApply?: boolean | undefined;
  applyAfter?: boolean | undefined;
  onApplyAfter?: ((on: boolean) => void) | undefined;
}

export function RuleEditor({
  draft,
  onChange,
  isNew,
  email,
  folders,
  foldersFailed,
  onRetryFolders,
  ctx,
  serverErrors,
  notice,
  onReload,
  reloading,
  saving,
  focusKey,
  onSave,
  onCancel,
  onDelete,
  storedCode = null,
  canApply = false,
  applyAfter = false,
  onApplyAfter,
}: RuleEditorProps) {
  const id = useId();
  const [showCode, setShowCode] = useState(false);
  // A rule whose folder is gone shows that problem at once (the mockup's Folder Missing).
  const [tried, setTried] = useState(
    () => Object.keys(serverErrors).length > 0 || missingFolder(draft, ctx.folders) !== null,
  );
  const [picker, setPicker] = useState<number | null>(null);
  const [localFocus, setLocalFocus] = useState(0);
  const title = useRef<HTMLHeadingElement>(null);
  const summaryRef = useRef<HTMLDivElement>(null);
  const noticeRef = useRef<HTMLDivElement>(null);
  const form = useRef<HTMLDivElement>(null);
  const nameRef = useRef<HTMLInputElement>(null);

  const local = tried ? validate(draft, ctx) : {};
  // Nothing of the rule can be done to mail already here (it only forwards or copies).
  const onlyElsewhere =
    draft.actions.length > 0 &&
    draft.actions.every((a) => a.action === "forward_to" || a.action === "copy_to");
  const errors: Problems = { ...serverErrors, ...local };
  const keys = Object.keys(errors);

  useLayoutEffect(() => {
    title.current?.focus();
  }, []);
  useEffect(() => {
    if (focusKey === 0) return;
    (noticeRef.current ?? summaryRef.current)?.focus();
  }, [focusKey]);
  useEffect(() => {
    if (localFocus > 0) summaryRef.current?.focus();
  }, [localFocus]);

  const set = (patch: Partial<RuleDraft>) => {
    onChange({ ...draft, ...patch });
  };
  const setCond = (i: number, patch: Partial<CondDraft>) => {
    set({ conditions: draft.conditions.map((c, j) => (j === i ? { ...c, ...patch } : c)) });
  };
  const setAct = (i: number, patch: Partial<ActDraft>) => {
    set({ actions: draft.actions.map((a, j) => (j === i ? { ...a, ...patch } : a)) });
  };
  const focusIn = (selector: string) => {
    requestAnimationFrame(() => {
      form.current?.querySelector<HTMLElement>(selector)?.focus();
    });
  };

  const save = () => {
    setTried(true);
    if (Object.keys(validate(draft, ctx)).length) {
      setLocalFocus((n) => n + 1);
      return;
    }
    onSave();
  };

  const goTo = (key: string) => {
    const root = form.current;
    if (!root) return;
    const target =
      key === "name"
        ? nameRef.current
        : key === "rules"
          ? summaryRef.current
          : // The control with the problem, else the row's first control, else Add.
            (root.querySelector<HTMLElement>(`[data-row="${key}"] [aria-invalid="true"]`) ??
            root.querySelector<HTMLElement>(
              `[data-row="${key}"] input, [data-row="${key}"] .flt-pick-btn, [data-row="${key}"] select`,
            ) ??
            root.querySelector<HTMLElement>(`[data-add="${key === "conds" ? "cond" : "act"}"]`));
    target?.focus();
  };

  const folderNames = ctx.folders;
  const nameErr = errors.name;
  const fieldId = (key: string) => `${id}-e-${key}`;
  const invalid = (key: string) =>
    errors[key] ? { "aria-invalid": true as const, "aria-describedby": fieldId(key) } : {};

  const condRow = (c: CondDraft, i: number): ReactNode => {
    const key = `c${String(i)}`;
    const n = String(i + 1);
    const err = errors[key];
    const headerBad = headerNameBad(c, ctx.limits);
    return (
      <div className="flt-erow" data-row={key} key={i}>
        <span className="flt-join" aria-hidden="true">
          {i === 0 ? "If" : draft.match === "all" ? "And" : "Or"}
        </span>
        <div className="flt-erow-body">
          <div className="flt-erow-ctl">
            <select
              className="select flt-f"
              aria-label={`Condition ${n}: What To Check`}
              value={c.field}
              onChange={(e) => {
                setCond(i, { field: e.target.value as CondField });
              }}
            >
              {FIELDS.map((f) => (
                <option
                  key={f.value}
                  value={f.value}
                  disabled={f.value === "has_attachment" && !ctx.attachments}
                >
                  {f.label}
                </option>
              ))}
            </select>
            {c.field === "header" && (
              <input
                className="input mono flt-h"
                aria-label={`Condition ${n}: Header Name`}
                placeholder="List-Id"
                value={c.header}
                spellCheck={false}
                onChange={(e) => {
                  setCond(i, { header: e.target.value });
                }}
                {...(err && headerBad ? invalid(key) : {})}
              />
            )}
            {c.field === "size" ? (
              <>
                <select
                  className="select flt-m"
                  aria-label={`Condition ${n}: Larger Or Smaller`}
                  value={c.sizeOp}
                  onChange={(e) => {
                    setCond(i, { sizeOp: e.target.value as CondDraft["sizeOp"] });
                  }}
                >
                  {SIZE_OPS.map((o) => (
                    <option key={o.value} value={o.value}>
                      {o.label}
                    </option>
                  ))}
                </select>
                <input
                  className="input flt-num"
                  inputMode="numeric"
                  aria-label={`Condition ${n}: Size`}
                  value={c.amount}
                  onChange={(e) => {
                    setCond(i, { amount: e.target.value.trim() });
                  }}
                  {...invalid(key)}
                />
                <select
                  className="select flt-unit"
                  aria-label={`Condition ${n}: Unit`}
                  value={c.unit}
                  onChange={(e) => {
                    setCond(i, { unit: e.target.value as CondDraft["unit"] });
                  }}
                >
                  {UNITS.map((u) => (
                    <option key={u.value} value={u.value}>
                      {u.label}
                    </option>
                  ))}
                </select>
              </>
            ) : c.field === "has_attachment" ? (
              <span className="flt-fixed">Any file attached to the message</span>
            ) : (
              <>
                <select
                  className="select flt-m"
                  aria-label={`Condition ${n}: How To Match`}
                  value={c.op}
                  onChange={(e) => {
                    setCond(i, { op: e.target.value as CondDraft["op"] });
                  }}
                >
                  {MATCHERS.map((m) => (
                    <option key={m.value} value={m.value}>
                      {m.label}
                    </option>
                  ))}
                </select>
                <input
                  className={`input flt-v${c.field === "subject" ? "" : " mono"}`}
                  aria-label={`Condition ${n}: Text`}
                  placeholder={
                    c.field === "subject"
                      ? "Invoice"
                      : c.field === "header"
                        ? "news.example.net"
                        : "name@example.com"
                  }
                  value={c.value}
                  spellCheck={false}
                  onChange={(e) => {
                    setCond(i, { value: e.target.value });
                  }}
                  {...(err && !headerBad ? invalid(key) : {})}
                />
              </>
            )}
            <button
              type="button"
              className="icon-btn flt-rm"
              aria-label={`Remove Condition ${n}`}
              title="Remove Condition"
              onClick={() => {
                set({ conditions: draft.conditions.filter((_, j) => j !== i) });
                focusIn('[data-add="cond"]');
              }}
            >
              <Icon name="x" size="sm" />
            </button>
          </div>
          {c.op === "matches_pattern" && c.field !== "size" && c.field !== "has_attachment" && (
            <p className="help">
              * stands for any text, ? for one character. Example: *@*.example.com
            </p>
          )}
          {c.field === "has_attachment" && ctx.attachments && (
            <p className="help">
              This server can check for attachments (it offers the Sieve “mime” extension). Mail
              with only inline pictures may not count.
            </p>
          )}
          {err && <ErrorLine id={fieldId(key)} text={err} />}
        </div>
      </div>
    );
  };

  const actRow = (a: ActDraft, i: number): ReactNode => {
    const key = `a${String(i)}`;
    const n = String(i + 1);
    const err = errors[key];
    const fwd = a.action === "forward_to";
    const missing = a.folder && folderNames && !folderNames.has(a.folder);
    return (
      <div className={`flt-erow${fwd ? " flt-erow--fwd" : ""}`} data-row={key} key={i}>
        <span className="flt-join" aria-hidden="true">
          {i === 0 ? "Then" : "And"}
        </span>
        <div className="flt-erow-body">
          <div className="flt-erow-ctl">
            <select
              className="select flt-a"
              aria-label={`Action ${n}`}
              value={a.action}
              onChange={(e) => {
                const action = e.target.value as ActKind;
                const keep =
                  (action === "move_to" || action === "copy_to") &&
                  (a.action === "move_to" || a.action === "copy_to");
                setAct(i, { action, folder: keep ? a.folder : "" });
                setPicker(null);
              }}
            >
              {ACTIONS.map((x) => (
                <option key={x.value} value={x.value}>
                  {x.label}
                </option>
              ))}
            </select>
            {(a.action === "move_to" || a.action === "copy_to") && (
              <span className="flt-pick">
                <button
                  type="button"
                  className="flt-pick-btn"
                  aria-haspopup="dialog"
                  aria-expanded={picker === i}
                  aria-label={`Action ${n}: Folder, ${a.folder || "None Chosen"}`}
                  onClick={() => {
                    setPicker(picker === i ? null : i);
                  }}
                  {...invalid(key)}
                >
                  <Icon name={missing ? "folderX" : "folder"} />
                  <span className={`nm${a.folder ? "" : " ph"}`}>
                    {a.folder || "Choose A Folder"}
                  </span>
                  <Icon name="chevronDown" size="sm" />
                </button>
                {picker === i && (
                  <FolderPicker
                    title={a.action === "copy_to" ? "Copy To Folder" : "Move To Folder"}
                    email={email}
                    folders={folders}
                    failed={foldersFailed}
                    onRetry={onRetryFolders}
                    onChoose={(folder) => {
                      setAct(i, { folder });
                      setPicker(null);
                      focusIn(`[data-row="${key}"] .flt-pick-btn`);
                    }}
                    onClose={() => {
                      setPicker(null);
                      focusIn(`[data-row="${key}"] .flt-pick-btn`);
                    }}
                  />
                )}
              </span>
            )}
            {fwd && (
              <input
                className="input mono flt-v"
                type="email"
                aria-label={`Action ${n}: Forward To Address`}
                placeholder="name@example.net"
                value={a.address}
                spellCheck={false}
                onChange={(e) => {
                  setAct(i, { address: e.target.value });
                }}
                {...invalid(key)}
              />
            )}
            {a.action === "move_to_trash" && (
              <span className="flt-fixed">Moves it to Trash. Nothing is deleted for good.</span>
            )}
            <button
              type="button"
              className="icon-btn flt-rm"
              aria-label={`Remove Action ${n}`}
              title="Remove Action"
              onClick={() => {
                set({ actions: draft.actions.filter((_, j) => j !== i) });
                setPicker(null);
                focusIn('[data-add="act"]');
              }}
            >
              <Icon name="x" size="sm" />
            </button>
          </div>
          {fwd && (
            <p className="help">
              <Icon name="alert" size="sm" /> Forwarded mail leaves this server, and a copy always
              stays here. Saving a new or changed address asks you to confirm it. A forward you did
              not make is a sign someone else has your password.
            </p>
          )}
          {err && <ErrorLine id={fieldId(key)} text={err} />}
        </div>
      </div>
    );
  };

  const matchKeys = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(e.key)) return;
    e.preventDefault();
    const next = draft.match === "all" ? "any" : "all";
    set({ match: next });
    focusIn(`[data-match="${next}"]`);
  };

  return (
    <div ref={form}>
      <p className="crumbs flt-crumbs">
        <button type="button" className="link-btn" onClick={onCancel}>
          Settings · Filters
        </button>
        <span aria-hidden="true">›</span>
        <span>{email}</span>
      </p>
      <div className="page-head">
        <div>
          <h1 className="page-title" tabIndex={-1} ref={title}>
            {isNew ? "New Rule" : "Edit Rule"}
          </h1>
          <p className="lede">Acts on new mail as the mail server delivers it to {email}.</p>
        </div>
      </div>
      <div className="page-sections">
        <section className="set-card flt-editor" aria-label={isNew ? "New Rule" : "Edit Rule"}>
          <div className="flt-card-body">
            {notice && (
              <div
                className={`callout ${notice.reload ? "warn" : "bad"} flt-err-sum`}
                role="alert"
                tabIndex={-1}
                ref={noticeRef}
              >
                <Icon name={notice.reload ? "refresh" : "alert"} />
                <div>
                  <p>
                    <strong>{notice.title}</strong>
                  </p>
                  <p>{notice.text}</p>
                  {notice.reload && (
                    <>
                      <p>
                        Load the new version: your rule stays here, and you can save it again on top
                        of it.
                      </p>
                      <div className="flt-acts-row">
                        <button
                          type="button"
                          className="btn btn-primary"
                          disabled={reloading}
                          onClick={onReload}
                        >
                          <Icon name="refresh" size="sm" />
                          Load The New Version
                        </button>
                      </div>
                    </>
                  )}
                </div>
              </div>
            )}
            {keys.length > 0 && (
              <div className="callout bad flt-err-sum" role="alert" tabIndex={-1} ref={summaryRef}>
                <Icon name="alert" />
                <div>
                  <p>
                    <strong>
                      Fix {keys.length === 1 ? "1 Thing" : `${String(keys.length)} Things`} To Save
                      This Rule
                    </strong>
                  </p>
                  <ul>
                    {keys.map((k) => (
                      <li key={k}>
                        <button
                          type="button"
                          className="link-btn"
                          onClick={() => {
                            goTo(k);
                          }}
                        >
                          {problemLabel(k)}
                        </button>
                        : {errors[k]}
                      </li>
                    ))}
                  </ul>
                </div>
              </div>
            )}

            <div className="flt-sec">
              <div className="field narrow">
                <label htmlFor={`${id}-name`}>Rule Name</label>
                <input
                  className="input"
                  id={`${id}-name`}
                  ref={nameRef}
                  value={draft.name}
                  placeholder="Invoices"
                  onChange={(e) => {
                    set({ name: e.target.value });
                  }}
                  {...invalid("name")}
                />
                {nameErr && <ErrorLine id={fieldId("name")} text={nameErr} />}
              </div>
            </div>

            <div className="flt-sec" role="group" aria-labelledby={`${id}-when`}>
              <div className="flt-sec-h">
                <h2 id={`${id}-when`}>When A New Message Matches</h2>
                <span className="flt-spacer" />
                <div
                  className="segmented"
                  role="radiogroup"
                  aria-label="Which Conditions Must Match"
                >
                  {(["all", "any"] as const).map((m) => (
                    <button
                      key={m}
                      type="button"
                      role="radio"
                      data-match={m}
                      aria-checked={draft.match === m}
                      tabIndex={draft.match === m ? 0 : -1}
                      onClick={() => {
                        set({ match: m });
                      }}
                      onKeyDown={matchKeys}
                    >
                      {m === "all" ? "All Of These" : "Any Of These"}
                    </button>
                  ))}
                </div>
              </div>
              <div className="flt-rows">{draft.conditions.map(condRow)}</div>
              {errors.conds && <ErrorLine id={fieldId("conds")} text={errors.conds} />}
              <button
                type="button"
                className="btn btn-ghost flt-add-row"
                data-add="cond"
                onClick={() => {
                  set({ conditions: [...draft.conditions, newCondition()] });
                  focusIn(
                    `[data-row="c${String(draft.conditions.length)}"] input, [data-row="c${String(draft.conditions.length)}"] select`,
                  );
                }}
              >
                <Icon name="plus" size="sm" />
                Add Condition
              </button>
            </div>

            <div className="flt-sec" role="group" aria-labelledby={`${id}-do`}>
              <div className="flt-sec-h">
                <h2 id={`${id}-do`}>Do This</h2>
              </div>
              <div className="flt-rows">{draft.actions.map(actRow)}</div>
              {errors.acts && <ErrorLine id={fieldId("acts")} text={errors.acts} />}
              <button
                type="button"
                className="btn btn-ghost flt-add-row"
                data-add="act"
                onClick={() => {
                  set({ actions: [...draft.actions, newAction("mark_read")] });
                  focusIn(`[data-row="a${String(draft.actions.length)}"] select`);
                }}
              >
                <Icon name="plus" size="sm" />
                Add Action
              </button>
              <div className="check">
                <input
                  type="checkbox"
                  id={`${id}-stop`}
                  checked={draft.stop}
                  aria-describedby={`${id}-stop-help`}
                  onChange={(e) => {
                    set({ stop: e.target.checked });
                  }}
                />
                <label htmlFor={`${id}-stop`}>Stop Processing More Rules</label>
                <p className="help" id={`${id}-stop-help`}>
                  Rules below this one are skipped for messages this rule matches.
                </p>
              </div>
            </div>

            {canApply && (
              <div className="flt-sec">
                <div className="flt-sec-h">
                  <h2>Mail Already Here</h2>
                </div>
                <div className="check">
                  <input
                    type="checkbox"
                    id={`${id}-exist`}
                    checked={applyAfter && !onlyElsewhere}
                    disabled={onlyElsewhere}
                    aria-describedby={`${id}-exist-help`}
                    onChange={(e) => {
                      onApplyAfter?.(e.target.checked);
                    }}
                  />
                  <label htmlFor={`${id}-exist`}>Also Apply To Mail Already In Inbox</label>
                  <p className="help" id={`${id}-exist-help`}>
                    {onlyElsewhere
                      ? "Forward To and Copy To are never applied to mail already here."
                      : "The mail server only acts on new mail. With this ticked, WeMailIt also goes through Inbox once after saving and shows how many messages match before changing them. Forward To is never applied to old mail."}
                  </p>
                </div>
              </div>
            )}

            <div className="flt-sec">
              <div className="flt-sec-h">
                <h2>In Plain Words</h2>
                <span className="flt-spacer" />
                <button
                  type="button"
                  className="btn btn-ghost"
                  aria-expanded={showCode}
                  aria-controls={`${id}-code`}
                  onClick={() => {
                    setShowCode((o) => !o);
                  }}
                >
                  <Icon name="code" size="sm" />
                  {showCode ? "Hide Sieve Code" : "Show Sieve Code"}
                </button>
              </div>
              <p className="flt-plain-words">
                <PlainWords words={summary(draft)} />
              </p>
              <div id={`${id}-code`} hidden={!showCode}>
                {!showCode ? null : storedCode === null ? (
                  <p className="help">
                    This rule is not on the server yet. Its code is shown here once it is saved.
                  </p>
                ) : (
                  <>
                    <p className="help">
                      What WeMailIt stores on the server for this rule, inside its own section of
                      the script, as last saved. Read only.
                    </p>
                    {/* Text only: the code is never read as HTML. */}
                    <pre className="flt-script flt-code" tabIndex={0} aria-label="Sieve Code">
                      {storedCode}
                    </pre>
                  </>
                )}
              </div>
            </div>

            <div className="flt-form-foot">
              {!isNew && (
                <button
                  type="button"
                  className="btn btn-ghost danger"
                  disabled={saving}
                  onClick={onDelete}
                >
                  <Icon name="trash" size="sm" />
                  Delete Rule
                </button>
              )}
              <span className="flt-spacer" />
              <button type="button" className="btn btn-secondary" onClick={onCancel}>
                Cancel
              </button>
              <button type="button" className="btn btn-primary" disabled={saving} onClick={save}>
                {saving ? (
                  <Icon name="loader" size="sm" className="spin" />
                ) : (
                  <Icon name="check" size="sm" />
                )}
                Save Rule
              </button>
            </div>
          </div>
        </section>
      </div>
    </div>
  );
}
