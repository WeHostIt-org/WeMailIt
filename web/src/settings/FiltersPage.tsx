/**
 * Settings → Filters (design/mockups/filters.html): the rules that sort new mail as the
 * mail server delivers it, for one of the person's accounts. They are kept on the mail
 * server (one Sieve script, over ManageSieve), so they run while WeMailIt is closed.
 *
 * Every change to the list (on or off, order, duplicate, delete) is saved at once, the
 * whole list on top of the version loaded; the line under the title says so. One save
 * runs at a time: while it runs, Move Up and Move Down wait and are saved together after
 * it, and the other list actions (marked unavailable) do nothing. The rule editor
 * (`RuleEditor`) has its own Save Rule, which puts the rule back by its id. A failed
 * list change is taken back. After each save the page shows the rules as the server now
 * has them (and its new version). Rules made elsewhere (SOGo, a script editor) are only
 * shown, never changed.
 *
 * A rule can be moved by dragging its handle (a mouse, a pen or a finger) or with
 * Alt+Up / Alt+Down on the handle; both go through the same save (`move`). Apply To Mail
 * Already Here (the row menu, or the editor's box after Save Rule) carries a rule out
 * once on the mail already in Inbox (`ApplyRuleDialog`).
 */

import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from "react";

import {
  ApiError,
  FieldsError,
  type ElsewhereReason,
  type FilterRuleWire,
  type FiltersSaveResultWire,
  type FiltersWire,
  type MailAccountWire,
  type MailFolderWire,
  type SessionMethod,
} from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { ApplyRuleDialog } from "./ApplyRuleDialog.tsx";
import { DeleteRuleDialog, DiscardDialog, ForwardDialog } from "./FilterDialogs.tsx";
import {
  appliesHere,
  draftOf,
  forwardOf,
  missingFolder,
  newRule,
  newRuleId,
  outcomeProblem,
  sameRule,
  serverProblems,
  summary,
  wireOf,
  type FiltersClient,
  type Problems,
  type RuleDraft,
  type SaveProblem,
  type ValidateContext,
} from "./filtersModel.ts";
import { PlainWords, RuleEditor } from "./RuleEditor.tsx";

/** How long the first read may take before the page says it could not reach the server. */
export const READ_TIMEOUT_MS = 20_000;

export interface FiltersPageProps {
  client: FiltersClient;
  /** How the person signed in (web): a recovery sign-in gets its own words. */
  session?: SessionMethod | undefined;
  /** Whether the rule editor holds unsaved changes (the Settings frame asks before leaving). */
  onDirtyChange?: ((dirty: boolean) => void) | undefined;
  /** Web: closing or reloading the browser tab with unsaved changes asks first. */
  guardUnload?: boolean | undefined;
  /**
   * Desktop: enter a new mail password for the account with this address (the filter
   * service refused the sign-in); `after` reads the filters again once it is saved.
   */
  onChangePassword?: ((email: string, after: () => void) => void) | undefined;
  /**
   * Desktop: Server Settings for the account with this address (its filter host and
   * port); `after` reads the filters again once they are saved. Without it (the web) the
   * page says to ask the mail administrator.
   */
  onServerSettings?: ((email: string, after: () => void) => void) | undefined;
  /** Tests: the read's time limit (default 20 seconds). */
  readTimeoutMs?: number | undefined;
}

type Load =
  | { kind: "loading" }
  | { kind: "ready"; view: FiltersWire }
  | { kind: "error"; error: Error }
  /** Nothing answered in time; a late answer is ignored (Try Again asks again). */
  | { kind: "timeout" };

interface Editing {
  /** A rule that is not in the list yet (Add Rule); it is added at the end. */
  isNew: boolean;
  draft: RuleDraft;
  original: RuleDraft;
  serverErrors: Problems;
  notice: SaveProblem | null;
  focusKey: number;
  /** Also Apply To Mail Already In Inbox: after Save Rule, the apply dialog opens. */
  applyAfter: boolean;
}

type Dialog =
  | { kind: "delete"; id: string; fromEditor: boolean }
  | { kind: "forward"; name: string; address: string; fromEditor: boolean; then: () => void }
  | { kind: "discard"; then: () => void };

type SaveState = "none" | "saving" | "saved" | "failed";

const message = (err: unknown) =>
  err instanceof Error ? err.message : "The server did not answer.";

const isForbidden = (err: unknown) =>
  err instanceof ApiError && err.status === 403 && err.code === "forbidden";

/** Why a script made elsewhere cannot be edited here, in plain words. */
function reasonText(reason: ElsewhereReason, format: number | null | undefined): string {
  const n = typeof format === "number" ? ` (format ${String(format)})` : "";
  switch (reason) {
    case "not_wemailit":
      return "It was made by another program, such as SOGo, or by hand, so WeMailIt cannot show its rules in the form.";
    case "changed":
      return "It is WeMailIt’s own script, but it was changed, renamed or copied by hand or by another program after WeMailIt saved it, so WeMailIt no longer edits it.";
    case "newer_format":
      return `It was saved by a newer version of WeMailIt${n}. Update WeMailIt to edit these rules here.`;
    case "older_format":
      return `It was saved by an older version of WeMailIt${n} that this version cannot read.`;
    case "too_large":
      return "It is too large for WeMailIt to read or show.";
    case "not_utf8":
      return "It is not plain text WeMailIt can read, so it cannot be shown.";
  }
}

/** What the person can do about a script made elsewhere, for each reason. */
function whatToDo(reason: ElsewhereReason): string {
  switch (reason) {
    case "not_wemailit":
    case "too_large":
    case "not_utf8":
      return "WeMailIt shows these exactly as they are on the server and never changes or removes them. Change them where they were made, for example in SOGo or a Sieve script editor.";
    case "changed":
      return "WeMailIt shows the script exactly as it is on the server and never changes or removes it, so the change made to it is kept. Whoever changed it can change it again the same way; WeMailIt cannot take the script over again yet.";
    case "newer_format":
      return "WeMailIt shows the script exactly as it is on the server and never changes or removes it. The newer WeMailIt that saved it can still edit it.";
    case "older_format":
      return "WeMailIt shows the script exactly as it is on the server and never changes or removes it. The rules in it keep working as they are.";
  }
}

function hasForward(rule: FilterRuleWire): boolean {
  return rule.actions.some((a) => a.action === "forward_to");
}

function forwardAddress(rule: FilterRuleWire): string {
  const a = rule.actions.find((x) => x.action === "forward_to");
  return a?.action === "forward_to" ? a.address : "";
}

function accountLabel(a: MailAccountWire): string {
  return a.displayName && a.displayName !== a.email ? `${a.email} (${a.displayName})` : a.email;
}

/** The script where WeMailIt keeps the version before its last save. */
const PREVIOUS = "wemailit-previous";

/** `rules` in the order of `ids`; rules `ids` does not name stay after, in their order. */
function inOrder(rules: FilterRuleWire[], ids: string[]): FilterRuleWire[] {
  const at = new Map(ids.map((id, i) => [id, i]));
  return rules
    .map((r, i) => ({ r, k: at.get(r.id) ?? ids.length + i }))
    .sort((a, b) => a.k - b.k)
    .map((x) => x.r);
}

/** The "…" menu of a rule: Up and Down move between its items, Escape closes it. */
type RowAct = "edit" | "dup" | "apply" | "up" | "down" | "delete";

function RowMenu({
  name,
  first,
  last,
  busy,
  apply,
  onAct,
  onClose,
}: {
  name: string;
  first: boolean;
  last: boolean;
  /** A save is under way: only Move Up and Move Down (queued) can be used. */
  busy: boolean;
  /**
   * Apply To Mail Already Here: shown when the client can, greyed when the rule only
   * forwards or copies (never done to mail already here).
   */
  apply: "on" | "greyed" | "none";
  onAct: (act: RowAct) => void;
  onClose: (focusBack: boolean) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  useEffect(() => {
    close.current = onClose;
  });
  useEffect(() => {
    ref.current?.querySelector<HTMLElement>(".menu-item:not(:disabled)")?.focus();
    const down = (e: MouseEvent) => {
      if (ref.current && e.target instanceof Node && !ref.current.contains(e.target))
        close.current(false);
    };
    document.addEventListener("mousedown", down);
    return () => {
      document.removeEventListener("mousedown", down);
    };
  }, []);
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const items = Array.from(
      ref.current?.querySelectorAll<HTMLElement>(".menu-item:not(:disabled)") ?? [],
    );
    const at = items.findIndex((x) => x === document.activeElement);
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const step = e.key === "ArrowDown" ? 1 : items.length - 1;
      items[(at + step) % items.length]?.focus();
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onClose(true);
    } else if (e.key === "Tab") onClose(false);
  };
  const item = (
    act: RowAct,
    icon: Parameters<typeof Icon>[0]["name"],
    label: string,
    opts: { disabled?: boolean; waits?: boolean; danger?: boolean; kbd?: string } = {},
  ) => (
    <button
      type="button"
      role="menuitem"
      className={`menu-item${opts.danger ? " danger" : ""}`}
      disabled={opts.disabled}
      aria-disabled={opts.waits ? true : undefined}
      onClick={() => {
        if (!opts.waits) onAct(act);
      }}
    >
      <Icon name={icon} />
      <span className="flt-menu-label">{label}</span>
      {opts.kbd && <span className="menu-kbd">{opts.kbd}</span>}
    </button>
  );
  return (
    <div
      className="menu flt-row-menu"
      role="menu"
      aria-label={`Actions For ${name}`}
      ref={ref}
      onKeyDown={onKeyDown}
    >
      {item("edit", "pen", "Edit", { waits: busy })}
      {item("dup", "copy", "Duplicate", { waits: busy })}
      {apply !== "none" &&
        item("apply", "folderMove", "Apply To Mail Already Here…", {
          disabled: apply === "greyed",
          waits: busy,
        })}
      <div className="menu-sep" role="separator" />
      {item("up", "arrowUp", "Move Up", { disabled: first, kbd: "Alt+↑" })}
      {item("down", "arrowDown", "Move Down", { disabled: last, kbd: "Alt+↓" })}
      <div className="menu-sep" role="separator" />
      {item("delete", "trash", "Delete…", { danger: true, waits: busy })}
    </div>
  );
}

function ProblemBox({
  tone,
  icon,
  title,
  children,
  onRetry,
  more,
}: {
  tone: "" | "warn" | "bad";
  icon: Parameters<typeof Icon>[0]["name"];
  title: string;
  children: ReactNode;
  onRetry?: (() => void) | undefined;
  /** Buttons after Try Again. */
  more?: ReactNode;
}) {
  return (
    <section className="set-card">
      <div className="flt-empty">
        <span className={`flt-empty-icon${tone ? ` ${tone}` : ""}`}>
          <Icon name={icon} size="lg" />
        </span>
        <h2>{title}</h2>
        {children}
        {(onRetry ?? more) && (
          <div className="flt-acts-row">
            {onRetry && (
              <button type="button" className="btn btn-primary" onClick={onRetry}>
                <Icon name="refresh" size="sm" />
                Try Again
              </button>
            )}
            {more}
          </div>
        )}
      </div>
    </section>
  );
}

export function FiltersPage({
  client,
  session,
  onDirtyChange,
  guardUnload = false,
  onChangePassword,
  onServerSettings,
  readTimeoutMs = READ_TIMEOUT_MS,
}: FiltersPageProps) {
  const uid = useId();
  const root = useRef<HTMLDivElement>(null);
  const [accounts, setAccounts] = useState<MailAccountWire[] | null>(null);
  const [accountsError, setAccountsError] = useState<Error | null>(null);
  const [accountsAttempt, setAccountsAttempt] = useState(0);
  const [accountId, setAccountId] = useState<string | null>(null);
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [attempt, setAttempt] = useState(0);
  const [folders, setFolders] = useState<MailFolderWire[] | null>(null);
  const [foldersFailed, setFoldersFailed] = useState(false);
  const [foldersAttempt, setFoldersAttempt] = useState(0);
  const [save, setSave] = useState<SaveState>("none");
  const [warned, setWarned] = useState(false);
  const [listProblem, setListProblem] = useState<SaveProblem | null>(null);
  const [editing, setEditing] = useState<Editing | null>(null);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  /** Apply To Mail Already Here: the rule, and where the focus goes afterwards. */
  const [applying, setApplying] = useState<{ rule: FilterRuleWire; back: string } | null>(null);
  const [menu, setMenu] = useState<string | null>(null);
  const [scriptOpen, setScriptOpen] = useState(false);
  const [reloading, setReloading] = useState(false);
  const [live, setLive] = useState({ n: 0, text: "" });
  const [flash, setFlash] = useState<string | null>(null);
  const [focusAfter, setFocusAfter] = useState<{ selector: string; n: number } | null>(null);
  const [lastHost, setLastHost] = useState<string | null>(null);
  const account = useRef<string | null>(null);
  // In the commit, before the page can be clicked: a passive effect runs a moment after
  // the list is drawn, and a click in between found no account and saved nothing.
  useLayoutEffect(() => {
    account.current = accountId;
  }, [accountId]);
  /** Bumped when the account changes: answers to an older account's requests are dropped. */
  const generation = useRef(0);
  /** A save (of the list or of the editor) is under way: one at a time. */
  const saving = useRef(false);
  /** The order asked for with Move Up and Move Down while a save ran (saved after it). */
  const queued = useRef<string[] | null>(null);

  /** Reads the filters (and folders) again from scratch: the skeleton shows meanwhile. */
  const reread = useCallback(() => {
    setLoad({ kind: "loading" });
    setFolders(null);
    setFoldersFailed(false);
    setAttempt((x) => x + 1);
  }, []);

  const announce = useCallback((text: string) => {
    setLive((l) => ({ n: l.n + 1, text }));
  }, []);
  const focusLater = useCallback((selector: string) => {
    setFocusAfter((f) => ({ selector, n: (f?.n ?? 0) + 1 }));
  }, []);
  useEffect(() => {
    if (!focusAfter) return;
    root.current?.querySelector<HTMLElement>(focusAfter.selector)?.focus();
  }, [focusAfter]);
  useEffect(() => {
    if (flash === null) return;
    const t = setTimeout(() => {
      setFlash(null);
    }, 900);
    return () => {
      clearTimeout(t);
    };
  }, [flash]);

  // Unsaved changes in the editor: the Settings frame (and, on the web, the browser) asks
  // before the page goes away.
  const dirty = editing !== null && !sameRule(editing.draft, editing.original);
  const tellDirty = useRef(onDirtyChange);
  useEffect(() => {
    tellDirty.current = onDirtyChange;
  });
  useEffect(() => {
    tellDirty.current?.(dirty);
  }, [dirty]);
  useEffect(
    () => () => {
      tellDirty.current?.(false);
    },
    [],
  );
  useEffect(() => {
    if (!dirty || !guardUnload) return;
    const ask = (e: BeforeUnloadEvent) => {
      e.preventDefault();
    };
    window.addEventListener("beforeunload", ask);
    return () => {
      window.removeEventListener("beforeunload", ask);
    };
  }, [dirty, guardUnload]);

  // The person's mail accounts; the first is chosen.
  useEffect(() => {
    let live = true;
    client.accounts().then(
      (list) => {
        if (!live) return;
        setAccounts(list);
        setAccountsError(null);
        setAccountId((id) =>
          id !== null && list.some((a) => a.id === id) ? id : (list[0]?.id ?? null),
        );
      },
      (err: unknown) => {
        if (live) setAccountsError(err instanceof Error ? err : new Error(message(err)));
      },
    );
    return () => {
      live = false;
    };
  }, [client, accountsAttempt]);

  // The chosen account's filters. Nothing in 20 seconds: "Could not reach…", and a
  // later answer is dropped.
  useEffect(() => {
    if (accountId === null) return;
    let live = true;
    const timer = setTimeout(() => {
      if (!live) return;
      live = false;
      setLoad({ kind: "timeout" });
    }, readTimeoutMs);
    client.filters(accountId).then(
      (view) => {
        if (!live) return;
        clearTimeout(timer);
        setLastHost(view.host);
        setLoad({ kind: "ready", view });
        setSave(view.status === "ready" && view.editable ? "saved" : "none");
      },
      (err: unknown) => {
        if (!live) return;
        clearTimeout(timer);
        setLoad({ kind: "error", error: err instanceof Error ? err : new Error(message(err)) });
      },
    );
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [client, accountId, attempt, readTimeoutMs]);

  // The chosen account's folders (for the folder picker and Folder Missing).
  useEffect(() => {
    if (accountId === null) return;
    let live = true;
    client.folders(accountId).then(
      (list) => {
        if (!live) return;
        setFolders(list);
        setFoldersFailed(false);
      },
      () => {
        if (!live) return;
        setFolders(null);
        setFoldersFailed(true);
      },
    );
    return () => {
      live = false;
    };
  }, [client, accountId, attempt, foldersAttempt]);

  const view = load.kind === "ready" ? load.view : null;
  const viewRef = useRef(view);
  // In the commit too (see `account`): the list shown is the list a click changes.
  useLayoutEffect(() => {
    viewRef.current = view;
  }, [view]);
  const host = view?.host ?? lastHost;
  const current = accounts?.find((a) => a.id === accountId) ?? null;
  const email = current?.email ?? "";
  const folderNames = useMemo(
    () => (folders ? new Set(folders.map((f) => f.name)) : null),
    [folders],
  );
  const trash = folders?.find((f) => f.role === "trash")?.name ?? "";
  const ctx: ValidateContext | null = view
    ? {
        limits: view.limits,
        folders: folderNames,
        attachments: view.attachments,
        ownAddresses: new Set((accounts ?? []).map((a) => a.email.toLowerCase())),
        // Folders not known (not loaded yet, or reading them failed): the server decides.
        hasTrash: folders === null || trash !== "",
      }
    : null;
  const busy = save === "saving";

  /** Shows `next` as the list now (also to the handlers of this same render). */
  const show = (next: FiltersWire) => {
    viewRef.current = next;
    setLoad({ kind: "ready", view: next });
  };

  /** Reads the filters again in place (the editor stays open). */
  const reloadView = async (): Promise<FiltersWire | null> => {
    const id = account.current;
    const gen = generation.current;
    if (id === null) return null;
    setReloading(true);
    try {
      const fresh = await client.filters(id);
      if (generation.current !== gen) return null;
      show(fresh);
      return fresh;
    } catch (err) {
      if (generation.current === gen)
        setLoad({ kind: "error", error: err instanceof Error ? err : new Error(message(err)) });
      return null;
    } finally {
      if (generation.current === gen) setReloading(false);
    }
  };

  /**
   * Saves the whole list at once; a failure takes the change back. False when nothing
   * was started (a save is under way already, or nothing is loaded).
   */
  const commit = (next: FilterRuleWire[]): boolean => {
    const before = viewRef.current;
    const id = account.current;
    if (!before || id === null || saving.current) return false;
    const gen = generation.current;
    saving.current = true;
    show({ ...before, rules: next });
    setSave("saving");
    setListProblem(null);
    setWarned(false);
    client.saveFilters(id, { version: before.version ?? "", rules: next }).then(
      (result: FiltersSaveResultWire) => {
        if (generation.current !== gen) return;
        saving.current = false;
        const order = queued.current;
        queued.current = null;
        if (result.outcome === "saved" && result.filters) {
          show(result.filters);
          setWarned(result.warnings);
          // Moves made meanwhile: one more save, on top of the version just saved.
          const moved = order ? inOrder(result.filters.rules, order) : null;
          if (moved && moved.some((r, i) => r.id !== result.filters?.rules[i]?.id)) {
            if (commit(moved)) return;
          }
          setSave("saved");
          announce(`Saved on ${result.filters.host}.`);
          return;
        }
        show(before);
        setSave("failed");
        setListProblem(outcomeProblem(result, before.host));
        if (result.outcome === "read_only") void reloadView();
      },
      (err: unknown) => {
        if (generation.current !== gen) return;
        saving.current = false;
        queued.current = null;
        show(before);
        setSave("failed");
        // A rule the server refused (too many forwards, say): its own words, not "some
        // rules need attention".
        const field = err instanceof FieldsError ? err.fields[0]?.message : undefined;
        setListProblem({ title: "The Change Was Not Saved", text: field ?? message(err) });
      },
    );
    return true;
  };

  // ---------- List actions ----------
  const rules = view?.rules ?? [];
  const n = rules.length;
  /** The list as it is now (handlers may run before the next render). */
  const listNow = () => viewRef.current?.rules ?? [];

  const move = (id: string, to: number) => {
    const list = listNow();
    const i = list.findIndex((r) => r.id === id);
    const rule = list[i];
    if (!rule || to < 0 || to >= list.length || to === i) return;
    const next = [...list];
    next.splice(i, 1);
    next.splice(to, 0, rule);
    const where = `${rule.name} moved to position ${String(to + 1)} of ${String(list.length)}.`;
    if (saving.current) {
      // Waits for the save under way, then all such moves are saved together.
      const shown = viewRef.current;
      if (!shown) return;
      queued.current = next.map((r) => r.id);
      show({ ...shown, rules: next });
      setMenu(null);
      setFlash(id);
      announce(`${where} It is saved after the change being saved now.`);
      focusLater(`[data-handle="${id}"]`);
      return;
    }
    if (!commit(next)) return;
    setMenu(null);
    setFlash(id);
    announce(where);
    focusLater(`[data-handle="${id}"]`);
  };

  const toggle = (id: string) => {
    const rule = listNow().find((r) => r.id === id);
    if (!rule || saving.current) return;
    const flip = () => {
      if (!commit(listNow().map((r) => (r.id === id ? { ...r, enabled: !r.enabled } : r)))) return;
      announce(`${rule.name} turned ${rule.enabled ? "off" : "on"}.`);
      focusLater(`[data-switch="${id}"]`);
    };
    if (!rule.enabled && hasForward(rule))
      setDialog({
        kind: "forward",
        name: rule.name,
        address: forwardAddress(rule),
        fromEditor: false,
        then: flip,
      });
    else flip();
  };

  const duplicate = (id: string) => {
    const list = listNow();
    const i = list.findIndex((r) => r.id === id);
    const rule = list[i];
    if (!rule || saving.current) return;
    // A copy is off: a copy of a forward is not switched on without asking.
    const copy: FilterRuleWire = {
      ...structuredClone(rule),
      id: newRuleId(list.map((r) => r.id)),
      name: `${rule.name} (Copy)`,
      enabled: false,
    };
    const next = [...list];
    next.splice(i + 1, 0, copy);
    if (!commit(next)) return;
    setMenu(null);
    announce(`${copy.name} added below, turned off.`);
    focusLater(`[data-edit="${copy.id}"]`);
  };

  /** Deletes a rule; false when nothing was started (a save is under way). */
  const remove = (id: string): boolean => {
    const list = listNow();
    const rule = list.find((r) => r.id === id);
    if (!rule || saving.current) return false;
    if (!commit(list.filter((r) => r.id !== id))) return false;
    announce(`${rule.name} deleted.`);
    focusLater(".page-title");
    return true;
  };

  // The editor opens only between saves, so the list it saves into is the server's.
  const edit = (id: string) => {
    const rule = listNow().find((r) => r.id === id);
    if (!rule || saving.current) return;
    setMenu(null);
    const draft = draftOf(rule);
    setEditing({
      isNew: false,
      draft,
      original: draft,
      serverErrors: {},
      notice: null,
      focusKey: 0,
      applyAfter: false,
    });
  };

  const add = () => {
    if (saving.current) return;
    const draft = newRule(listNow().map((r) => r.id));
    setMenu(null);
    setEditing({
      isNew: true,
      draft,
      original: draft,
      serverErrors: {},
      notice: null,
      focusKey: 0,
      applyAfter: false,
    });
  };

  /** Apply To Mail Already Here for a rule in the list (between saves). */
  const applyRule = (id: string) => {
    const rule = listNow().find((r) => r.id === id);
    if (!rule || saving.current || !client.applyFilter) return;
    setMenu(null);
    setApplying({ rule, back: `[data-menu-btn="${id}"]` });
  };

  // ---------- Editor ----------
  const closeEditor = (focus: string) => {
    setEditing(null);
    // A failed editor save changed nothing: the list is as the server has it.
    setSave((s) => (s === "failed" && !listProblem ? "saved" : s));
    focusLater(focus);
  };
  const leaveEditor = () => {
    if (!editing) return;
    const back = editing.isNew ? "[data-add-rule]" : `[data-edit="${editing.draft.id}"]`;
    if (sameRule(editing.draft, editing.original)) closeEditor(back);
    else
      setDialog({
        kind: "discard",
        then: () => {
          closeEditor(back);
        },
      });
  };

  const saveEditor = (ed: Editing) => {
    const before = viewRef.current;
    const id = account.current;
    if (!before || id === null || saving.current) return;
    const gen = generation.current;
    const wire = wireOf(ed.draft, trash);
    // The rule goes back where it is now, found by its id; a rule no longer in the list
    // is added at the end.
    const at = before.rules.findIndex((r) => r.id === wire.id);
    const index = at < 0 ? before.rules.length : at;
    const next =
      at < 0 ? [...before.rules, wire] : before.rules.map((r, i) => (i === at ? wire : r));
    saving.current = true;
    setSave("saving");
    setWarned(false);
    client.saveFilters(id, { version: before.version ?? "", rules: next }).then(
      (result) => {
        if (generation.current !== gen) return;
        saving.current = false;
        if (result.outcome === "saved" && result.filters) {
          show(result.filters);
          setSave("saved");
          setWarned(result.warnings);
          setListProblem(null);
          setFlash(wire.id);
          announce(`${wire.name} saved on ${result.filters.host}.`);
          closeEditor(`[data-edit="${wire.id}"]`);
          const saved = result.filters.rules.find((r) => r.id === wire.id) ?? wire;
          if (ed.applyAfter && client.applyFilter && appliesHere(saved))
            setApplying({ rule: saved, back: `[data-edit="${wire.id}"]` });
          return;
        }
        setSave("failed");
        const problem = outcomeProblem(result, before.host);
        if (result.outcome === "read_only") {
          setEditing(null);
          setListProblem(problem);
          void reloadView();
          return;
        }
        setEditing((e) =>
          e ? { ...e, notice: problem, serverErrors: {}, focusKey: e.focusKey + 1 } : e,
        );
      },
      (err: unknown) => {
        if (generation.current !== gen) return;
        saving.current = false;
        setSave("failed");
        if (err instanceof FieldsError) {
          const problems = serverProblems(err.fields, index);
          setEditing((e) =>
            e
              ? {
                  ...e,
                  notice: problems.rules
                    ? { title: "The Rules Were Not Saved", text: problems.rules }
                    : null,
                  serverErrors: Object.fromEntries(
                    Object.entries(problems).filter(([k]) => k !== "rules"),
                  ),
                  focusKey: e.focusKey + 1,
                }
              : e,
          );
          return;
        }
        setEditing((e) =>
          e
            ? {
                ...e,
                notice: { title: "The Rule Was Not Saved", text: message(err) },
                serverErrors: {},
                focusKey: e.focusKey + 1,
              }
            : e,
        );
      },
    );
  };

  const requestSave = () => {
    if (!editing || saving.current) return;
    const ed = editing;
    const to = forwardOf(ed.draft)?.trim() ?? "";
    // Asks for a new or changed address (a rule that is on; a rule that is off asks when
    // it is switched on).
    const was = (ed.isNew ? null : forwardOf(ed.original))?.trim().toLowerCase() ?? null;
    const asks = to !== "" && ed.draft.enabled && was !== to.toLowerCase();
    if (asks)
      setDialog({
        kind: "forward",
        name: ed.draft.name.trim(),
        address: to,
        fromEditor: true,
        then: () => {
          saveEditor(ed);
        },
      });
    else saveEditor(ed);
  };

  const loadNewVersion = async () => {
    const fresh = await reloadView();
    if (!fresh || !editing) return;
    // The edited rule stays: in its place when it is still there, else as a new one.
    const there = fresh.rules.some((r) => r.id === editing.draft.id);
    setEditing((e) => (e ? { ...e, isNew: e.isNew || !there, notice: null, serverErrors: {} } : e));
    setSave("saved");
    announce("The new version is loaded. Your rule is still here: save it again.");
  };

  // ---------- Rendering ----------
  // Not a live region: the outcome of a save is announced once (`announce`), not on
  // every load.
  const empty = view !== null && view.status === "ready" && view.editable && n === 0;
  const saveLine =
    save === "saving" && host ? (
      <span className="flt-save busy">
        <Icon name="loader" size="sm" className="spin" />
        Saving To {host}…
      </span>
    ) : save === "failed" ? (
      <span className="flt-save bad">
        <Icon name="alert" size="sm" />
        Not Saved
      </span>
    ) : save === "saved" && host && !empty ? (
      <span className="flt-save">
        <Icon name="checkCircle" size="sm" />
        Saved On {host}
      </span>
    ) : (
      <span className="flt-save" />
    );

  const liveRegion = (
    <div className="visually-hidden" role="status" aria-live="polite">
      <span key={live.n}>{live.text}</span>
    </div>
  );

  const applyDialog =
    applying && accountId !== null && client.applyFilter ? (
      <ApplyRuleDialog
        client={{ applyFilter: client.applyFilter }}
        accountId={accountId}
        rule={applying.rule}
        onClose={(changed) => {
          const back = applying.back;
          setApplying(null);
          if (changed > 0)
            announce(
              `${applying.rule.name}: ${String(changed)} ${changed === 1 ? "message" : "messages"} in Inbox changed.`,
            );
          focusLater(back);
        }}
      />
    ) : null;

  const dialogs = (() => {
    if (!dialog) return applyDialog;
    if (dialog.kind === "discard")
      return (
        <DiscardDialog
          onKeep={() => {
            setDialog(null);
          }}
          onDiscard={() => {
            setDialog(null);
            dialog.then();
          }}
        />
      );
    if (dialog.kind === "forward")
      return (
        <ForwardDialog
          name={dialog.name}
          address={dialog.address}
          fromEditor={dialog.fromEditor}
          onCancel={() => {
            setDialog(null);
          }}
          onConfirm={() => {
            setDialog(null);
            dialog.then();
          }}
        />
      );
    const rule = rules.find((r) => r.id === dialog.id);
    return (
      <DeleteRuleDialog
        name={rule?.name ?? ""}
        busy={busy}
        onCancel={() => {
          setDialog(null);
          // The menu item that opened it is gone: back to the rule's "…" button.
          if (!dialog.fromEditor) focusLater(`[data-menu-btn="${dialog.id}"]`);
        }}
        onDelete={() => {
          if (saving.current) return;
          if (dialog.fromEditor) {
            if (!remove(dialog.id)) return;
            setDialog(null);
            setEditing(null);
            return;
          }
          setDialog(null);
          if (!remove(dialog.id)) focusLater(`[data-menu-btn="${dialog.id}"]`);
        }}
      />
    );
  })();

  if (editing && view && ctx) {
    const at = view.rules.findIndex((r) => r.id === editing.draft.id);
    const stored = at < 0 || editing.isNew ? null : (view.code[at] ?? "");
    return (
      <div ref={root} className="flt-page flt-page--editor">
        <RuleEditor
          draft={editing.draft}
          onChange={(draft) => {
            setEditing((e) => (e ? { ...e, draft, serverErrors: {} } : e));
          }}
          isNew={editing.isNew}
          email={email}
          folders={folders}
          foldersFailed={foldersFailed}
          onRetryFolders={() => {
            setFoldersFailed(false);
            setFoldersAttempt((x) => x + 1);
          }}
          ctx={ctx}
          serverErrors={editing.serverErrors}
          notice={editing.notice}
          onReload={() => {
            void loadNewVersion();
          }}
          reloading={reloading}
          saving={busy}
          focusKey={editing.focusKey}
          onSave={requestSave}
          onCancel={leaveEditor}
          onDelete={() => {
            setDialog({ kind: "delete", id: editing.draft.id, fromEditor: true });
          }}
          storedCode={stored}
          canApply={client.applyFilter !== undefined}
          applyAfter={editing.applyAfter}
          onApplyAfter={(applyAfter) => {
            setEditing((e) => (e ? { ...e, applyAfter } : e));
          }}
        />
        {liveRegion}
        {dialogs}
      </div>
    );
  }

  const canAdd = view !== null && view.status === "ready" && view.editable;
  const head = (
    <>
      <p className="crumbs">Settings</p>
      <div className="page-head">
        <div>
          <h1 className="page-title" tabIndex={-1}>
            Filters
          </h1>
          <p className="lede">
            Rules that sort new mail as it arrives. They are kept on your mail server, so they keep
            working when WeMailIt is closed.
          </p>
        </div>
        {canAdd && rules.length > 0 && (
          <button
            type="button"
            className="btn btn-primary"
            data-add-rule
            disabled={rules.length >= view.limits.maxRules}
            aria-disabled={busy ? true : undefined}
            onClick={add}
          >
            <Icon name="plus" size="sm" />
            Add Rule
          </button>
        )}
      </div>
      {accounts && accounts.length > 0 && (
        <div className="flt-acct-row">
          <div className="field flt-acct">
            <label htmlFor={`${uid}-acct`}>Account</label>
            <select
              className="select"
              id={`${uid}-acct`}
              value={accountId ?? ""}
              onChange={(e) => {
                // A save under way for the old account is left to finish; its answer
                // (and any moves waiting for it) is dropped.
                generation.current += 1;
                saving.current = false;
                queued.current = null;
                setReloading(false);
                setMenu(null);
                setListProblem(null);
                setWarned(false);
                setSave("none");
                setLoad({ kind: "loading" });
                setFolders(null);
                setFoldersFailed(false);
                setAccountId(e.target.value);
              }}
            >
              {accounts.map((a) => (
                <option key={a.id} value={a.id}>
                  {accountLabel(a)}
                </option>
              ))}
            </select>
          </div>
          {saveLine}
        </div>
      )}
    </>
  );

  const ssoBox = (
    <ProblemBox tone="" icon="key" title="Filters Need Your Mail Account">
      {session === "recovery" ? (
        <p>
          The recovery sign-in cannot open mail, so WeMailIt cannot read or change your filters
          either. Sign out and sign in normally to manage filters.
        </p>
      ) : (
        <>
          <p>
            You signed in with single sign-on. These sessions cannot open mail yet, so WeMailIt
            cannot read or change your filters either.
          </p>
          <p>
            To manage filters now, sign out and sign in with your mail account (Mailbox Login), if
            your administrator allows it.
          </p>
        </>
      )}
    </ProblemBox>
  );

  let body: ReactNode;
  if (accountsError) {
    body = isForbidden(accountsError) ? (
      ssoBox
    ) : (
      <ProblemBox
        tone="bad"
        icon="alert"
        title="Your Mail Accounts Could Not Be Loaded"
        onRetry={() => {
          setAccountsError(null);
          setAccountsAttempt((x) => x + 1);
        }}
      >
        <p>{accountsError.message}</p>
      </ProblemBox>
    );
  } else if (accounts && accounts.length === 0) {
    body = (
      <ProblemBox tone="" icon="filter" title="No Mail Account Yet">
        <p>Filters belong to a mail account. Add one first.</p>
      </ProblemBox>
    );
  } else if (load.kind === "loading" || accounts === null) {
    body = (
      <>
        <p className="flt-save busy" role="status">
          <Icon name="loader" size="sm" className="spin" />
          Reading the filter script from {host ?? "the mail server"}…
        </p>
        <ol className="flt-rules set-card" aria-hidden="true">
          {[0, 1, 2, 3].map((i) => (
            <li className="flt-rule" key={i}>
              <span />
              <span className="switch" />
              <div className="flt-skel">
                <span className="a" />
                <span className="b" />
              </div>
              <span />
            </li>
          ))}
        </ol>
      </>
    );
  } else if (load.kind === "timeout") {
    body = (
      <ProblemBox
        tone="warn"
        icon="server"
        title={`Could Not Reach ${host ?? "The Mail Server"}`}
        onRetry={reread}
      >
        <p>
          WeMailIt asked the filter service (ManageSieve) on{" "}
          <span className="mono">{host ?? "the mail server"}</span> for your rules, and nothing
          answered within 20 seconds. Your mail is not affected.
        </p>
        <p>Try again in a moment. If it keeps happening, ask your mail administrator.</p>
      </ProblemBox>
    );
  } else if (load.kind === "error") {
    body = isForbidden(load.error) ? (
      ssoBox
    ) : (
      <ProblemBox tone="bad" icon="alert" title="The Filters Could Not Be Read" onRetry={reread}>
        <p>{load.error.message}</p>
        <p>Your mail is not affected.</p>
      </ProblemBox>
    );
  } else if (view && view.status === "unavailable") {
    body = (
      <ProblemBox
        tone="warn"
        icon="server"
        title="Filters Are Not Available On This Server"
        onRetry={reread}
        more={
          onServerSettings && email ? (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                onServerSettings(email, reread);
              }}
            >
              <Icon name="server" size="sm" />
              Server Settings
            </button>
          ) : null
        }
      >
        <p>
          WeMailIt could not reach the filter service (ManageSieve) on{" "}
          <span className="mono">{view.host}</span> port {String(view.port)}. Your mail is not
          affected.
        </p>
        {onServerSettings ? (
          <p>
            On a Mailcow server the service is normally on. Ask your mail administrator whether the
            port is open, or set another host or port in Server Settings.
          </p>
        ) : (
          <p>
            On a Mailcow server the service is normally on. Ask your mail administrator whether the
            port is open, or whether the filter service is on another host (the administrator sets
            that for this WeMailIt server).
          </p>
        )}
      </ProblemBox>
    );
  } else if (view && view.status === "sign_in_refused") {
    body = (
      <ProblemBox
        tone="bad"
        icon="lock"
        title="The Mail Server Refused The Sign-In For Filters"
        onRetry={reread}
        more={
          onChangePassword && email ? (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                onChangePassword(email, reread);
              }}
            >
              <Icon name="key" size="sm" />
              Change Password
            </button>
          ) : null
        }
      >
        <p>
          <span className="mono">{view.host}</span> did not accept your password for its filter
          service, although mail works with it. Usually this means:
        </p>
        <p>
          Filter (Sieve) access is switched off for this mailbox in Mailcow, or you signed in with
          an app password that does not allow Sieve. Your mail administrator can change either.
        </p>
      </ProblemBox>
    );
  } else if (view) {
    body = (
      <ReadyView
        view={view}
        email={email}
        folderNames={folderNames}
        flash={flash}
        menu={menu}
        busy={busy}
        warned={warned}
        listProblem={listProblem}
        reloading={reloading}
        scriptOpen={scriptOpen}
        onScriptToggle={() => {
          setScriptOpen((o) => !o);
        }}
        onLoadNew={() => {
          void reloadView().then((fresh) => {
            if (fresh) {
              setListProblem(null);
              setSave("saved");
            }
          });
        }}
        onAdd={add}
        onMenu={(id) => {
          setMenu((m) => (m === id ? null : id));
        }}
        onCloseMenu={(id, back) => {
          setMenu(null);
          if (back) focusLater(`[data-menu-btn="${id}"]`);
        }}
        onToggle={toggle}
        onEdit={edit}
        onMove={move}
        onDuplicate={duplicate}
        onDelete={(id) => {
          if (saving.current) return;
          setMenu(null);
          setDialog({ kind: "delete", id, fromEditor: false });
        }}
        canApply={client.applyFilter !== undefined}
        onApply={applyRule}
        onShowRule={(id) => {
          const li = root.current?.querySelector<HTMLElement>(`[data-rule="${id}"]`);
          li?.scrollIntoView({ block: "center" });
          li?.querySelector<HTMLElement>("[data-switch]")?.focus();
        }}
      />
    );
  }

  return (
    <div ref={root} className="flt-page">
      {head}
      <div className="page-sections">{body}</div>
      {liveRegion}
      {dialogs}
    </div>
  );
}

interface ReadyViewProps {
  view: FiltersWire;
  email: string;
  folderNames: ReadonlySet<string> | null;
  flash: string | null;
  menu: string | null;
  busy: boolean;
  warned: boolean;
  listProblem: SaveProblem | null;
  reloading: boolean;
  scriptOpen: boolean;
  onScriptToggle: () => void;
  onLoadNew: () => void;
  onAdd: () => void;
  onMenu: (id: string) => void;
  onCloseMenu: (id: string, focusBack: boolean) => void;
  onToggle: (id: string) => void;
  onEdit: (id: string) => void;
  onMove: (id: string, to: number) => void;
  onDuplicate: (id: string) => void;
  onDelete: (id: string) => void;
  onShowRule: (id: string) => void;
  /** Apply To Mail Already Here can be offered. */
  canApply: boolean;
  onApply: (id: string) => void;
}

function ReadyView(p: ReadyViewProps) {
  const { view } = p;
  const rules = view.rules;
  const n = rules.length;
  const elsewhere = !view.editable ? (view.madeElsewhere ?? null) : null;
  const forwards = rules.filter(hasForward);
  const drag = useHandleDrag(rules, p.onMove);
  const fwdCount = forwards.length + (elsewhere?.forwardsMail ? 1 : 0);

  const notices = (
    <>
      {p.listProblem && (
        <div className={`callout ${p.listProblem.reload ? "warn" : "bad"}`} role="alert">
          <Icon name={p.listProblem.reload ? "refresh" : "alert"} />
          <div>
            <p>
              <strong>{p.listProblem.title}</strong>
            </p>
            <p>{p.listProblem.text} The list shows the rules as they were.</p>
            {p.listProblem.reload && (
              <div className="flt-acts-row">
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={p.reloading}
                  onClick={p.onLoadNew}
                >
                  <Icon name="refresh" size="sm" />
                  Load The New Version
                </button>
              </div>
            )}
          </div>
        </div>
      )}
      {p.warned && (
        <p className="flt-list-foot" role="status">
          <Icon name="info" size="sm" />
          <span>
            The rules are saved. The mail server accepted them with a warning, or the version before
            could not be kept as “wemailit-previous”.
          </span>
        </p>
      )}
    </>
  );

  const forwardPanel =
    fwdCount > 0 ? (
      <div className="callout warn" role="region" aria-label="Forwarding Rules">
        <Icon name="forward" />
        <div>
          <p>
            <strong>
              {fwdCount === 1
                ? "1 Rule Forwards Mail To Another Address"
                : `${String(fwdCount)} Rules Forward Mail To Other Addresses`}
            </strong>
          </p>
          <ul className="flt-fwd-list">
            {forwards.map((r) => (
              <li key={r.id}>
                <b>{r.name}</b>
                <span>sends to</span>
                <span className="mono">{forwardAddress(r)}</span>
                {r.enabled ? (
                  <span className="tag tag-warn">On</span>
                ) : (
                  <span className="tag tag-neutral">Off</span>
                )}
                <button
                  type="button"
                  className="link-btn"
                  onClick={() => {
                    p.onShowRule(r.id);
                  }}
                >
                  Show Rule
                </button>
              </li>
            ))}
            {elsewhere?.forwardsMail && (
              <li>
                <b>A Rule Made Elsewhere</b>
                <span>seems to send mail to another address</span>
                <span className="tag tag-warn">On</span>
              </li>
            )}
          </ul>
          <p>
            Forwarded mail leaves this server. If you did not set one of these up, turn it off and
            change your mail password.
          </p>
        </div>
      </div>
    ) : null;

  const forwardLimit = view.forwardLimit ? (
    <div className="callout warn" role="note">
      <Icon name="alert" />
      <div>
        <p>
          <strong>Too Many Forwards For One Message</strong>
        </p>
        <p>
          The mail server forwards one message at most {String(view.forwardLimit.maxRedirects)}{" "}
          {view.forwardLimit.maxRedirects === 1 ? "time" : "times"}, and{" "}
          {String(view.forwardLimit.forwardingRules)} rules forward mail. A message that matches
          more of them than that is left in Inbox with no rule applied.
        </p>
      </div>
    </div>
  ) : null;

  // The previous version WeMailIt keeps does not count: one script of its own and its
  // previous version need no table.
  const others = view.scripts.filter((s) => s.name !== PREVIOUS);
  const scripts =
    others.length > 1 ? (
      <section className="set-card" aria-labelledby="flt-scripts-h">
        <div className="flt-card-head">
          <h2 id="flt-scripts-h">Scripts On {view.host}</h2>
          <span className="flt-meta">Only the active script runs</span>
        </div>
        <div className="table-scroll">
          <table className="flt-scripts">
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">State</th>
              </tr>
            </thead>
            <tbody>
              {view.scripts.map((s) => (
                <tr key={s.name}>
                  <td className="nm">
                    {s.name}
                    {s.name === PREVIOUS && (
                      <span className="flt-meta"> Previous Version (Kept By WeMailIt)</span>
                    )}
                  </td>
                  <td>
                    {s.active ? (
                      <span className="tag tag-on">
                        <Icon name="check" size="sm" />
                        Active
                      </span>
                    ) : (
                      <span className="tag tag-neutral">Not Active</span>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <div className="flt-card-body">
          <p className="help">
            WeMailIt keeps its rules in the script “wemailit” and makes it the active one only when
            no script is active. It never deletes a script and never switches off a script another
            program made active; such a script is shown here read-only. The rules in scripts that
            are not active do nothing.
          </p>
        </div>
      </section>
    ) : null;

  if (elsewhere) {
    const text = elsewhere.text ?? null;
    return (
      <>
        {notices}
        {forwardPanel}
        <section className="set-card" aria-labelledby="flt-ext-h">
          <div className="flt-card-head">
            <h2 id="flt-ext-h">Rules Made Elsewhere</h2>
            <span className="tag tag-neutral">
              <Icon name="lock" size="sm" />
              Read Only
            </span>
            <span className="flt-meta">Script “{elsewhere.scriptName}”, active</span>
            <span className="flt-spacer" />
            {text !== null && (
              <button
                type="button"
                className="btn btn-secondary"
                aria-expanded={p.scriptOpen}
                aria-controls="flt-ext-text"
                onClick={p.onScriptToggle}
              >
                <Icon name={p.scriptOpen ? "chevronDown" : "code"} size="sm" />
                {p.scriptOpen ? "Hide Script Text" : "Show Script Text"}
              </button>
            )}
          </div>
          <div className="flt-card-body">
            <p className="help">
              The active filter script on {view.host} was not made by this version of WeMailIt.{" "}
              {reasonText(elsewhere.reason, elsewhere.formatVersion)}
            </p>
            <p className="help">{whatToDo(elsewhere.reason)}</p>
            {text !== null && p.scriptOpen && (
              <pre className="flt-script" id="flt-ext-text" tabIndex={0} aria-label="Script Text">
                {text}
              </pre>
            )}
          </div>
        </section>
        {scripts}
      </>
    );
  }

  if (n === 0) {
    return (
      <>
        {notices}
        <section className="set-card">
          <div className="flt-empty">
            <span className="flt-empty-icon">
              <Icon name="filter" size="lg" />
            </span>
            <h2>No Rules Yet</h2>
            <p>
              Rules can move, copy, flag, mark read, delete or forward new mail for {p.email}. They
              are kept on {view.host} and run even when WeMailIt is closed.
            </p>
            <div className="flt-acts-row">
              <button
                type="button"
                className="btn btn-primary"
                data-add-rule
                aria-disabled={p.busy ? true : undefined}
                onClick={p.onAdd}
              >
                <Icon name="plus" size="sm" />
                Add Rule
              </button>
            </div>
          </div>
        </section>
        {scripts}
      </>
    );
  }

  return (
    <>
      {notices}
      {forwardPanel}
      {forwardLimit}
      <section aria-label="Your Rules">
        <ol className="flt-rules set-card">
          {rules.map((r, i) => {
            const draft = draftOf(r);
            const miss = missingFolder(draft, p.folderNames);
            const fwd = hasForward(r);
            return (
              <li
                key={r.id}
                data-rule={r.id}
                className={`flt-rule${r.enabled ? "" : " off"}${fwd ? " forward" : ""}${p.flash === r.id ? " flash" : ""}${drag.classOf(r.id)}`}
              >
                <button
                  type="button"
                  className="flt-handle"
                  data-handle={r.id}
                  aria-label={`Reorder ${r.name}, position ${String(i + 1)} of ${String(n)}`}
                  title="Drag, or press Alt+Up or Alt+Down"
                  aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown"
                  {...drag.handleProps(r.id)}
                  onKeyDown={(e) => {
                    if (!e.altKey || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return;
                    e.preventDefault();
                    p.onMove(r.id, i + (e.key === "ArrowUp" ? -1 : 1));
                  }}
                >
                  <Icon name="grip" />
                </button>
                <button
                  type="button"
                  className="switch"
                  role="switch"
                  data-switch={r.id}
                  aria-checked={r.enabled}
                  aria-disabled={p.busy ? true : undefined}
                  aria-label={r.name}
                  title={r.enabled ? "On: Turn Off" : "Off: Turn On"}
                  onClick={() => {
                    p.onToggle(r.id);
                  }}
                />
                <div className="flt-rule-main">
                  <div className="flt-rule-line">
                    <span className="flt-rule-pos" aria-hidden="true">
                      {i + 1}
                    </span>
                    <h3 className="flt-rule-name">{r.name}</h3>
                    {!r.enabled && <span className="tag tag-neutral">Off</span>}
                    {fwd && (
                      <span className="tag tag-warn">
                        <Icon name="forward" size="sm" />
                        Forwards Mail
                      </span>
                    )}
                    {miss && (
                      <span className="tag tag-bad">
                        <Icon name="folderX" size="sm" />
                        Folder Missing
                      </span>
                    )}
                    {r.stop && (
                      <span className="tag tag-neutral">
                        <Icon name="stop" size="sm" />
                        Stops Other Rules
                      </span>
                    )}
                  </div>
                  <p className="flt-rule-sum">
                    <PlainWords words={summary(draft)} />
                  </p>
                  {miss && (
                    <p className="flt-rule-warn bad">
                      <Icon name="alert" size="sm" />
                      <span>
                        “{miss}” no longer exists. Until you choose another folder, the mail server
                        puts these messages in Inbox.
                      </span>
                    </p>
                  )}
                </div>
                <div className="flt-rule-acts">
                  <button
                    type="button"
                    className="btn btn-ghost"
                    data-edit={r.id}
                    aria-label={`Edit ${r.name}`}
                    aria-disabled={p.busy ? true : undefined}
                    onClick={() => {
                      p.onEdit(r.id);
                    }}
                  >
                    <Icon name="pen" size="sm" />
                    <span className="flt-edit-l">Edit</span>
                  </button>
                  <button
                    type="button"
                    className="icon-btn"
                    data-menu-btn={r.id}
                    aria-label={`More For ${r.name}`}
                    title="More"
                    aria-haspopup="menu"
                    aria-expanded={p.menu === r.id}
                    onClick={() => {
                      p.onMenu(r.id);
                    }}
                  >
                    <Icon name="more" />
                  </button>
                </div>
                {p.menu === r.id && (
                  <RowMenu
                    name={r.name}
                    first={i === 0}
                    last={i === n - 1}
                    busy={p.busy}
                    apply={!p.canApply ? "none" : appliesHere(r) ? "on" : "greyed"}
                    onClose={(back) => {
                      p.onCloseMenu(r.id, back);
                    }}
                    onAct={(act) => {
                      if (act === "edit") p.onEdit(r.id);
                      else if (act === "dup") p.onDuplicate(r.id);
                      else if (act === "apply") p.onApply(r.id);
                      else if (act === "up") p.onMove(r.id, i - 1);
                      else if (act === "down") p.onMove(r.id, i + 1);
                      else p.onDelete(r.id);
                    }}
                  />
                )}
              </li>
            );
          })}
        </ol>
        <p className="flt-list-foot">
          <Icon name="info" size="sm" />
          <span>
            Rules run from top to bottom on each new message. Mail already in a folder is not
            changed unless you choose Apply To Mail Already Here.
          </span>
        </p>
      </section>
      {scripts}
    </>
  );
}

/**
 * Dragging a rule by its handle (a mouse, a pen or a finger): the row under the pointer
 * shows where it goes (a line above or below it), and letting go moves it there through
 * `onMove`, the same save as Alt+Up and Alt+Down. A press without movement is no drag
 * (the handle keeps its keys); Escape or a cancelled pointer changes nothing.
 */
function useHandleDrag(rules: FilterRuleWire[], onMove: (id: string, to: number) => void) {
  const [state, setState] = useState<{ id: string; over: string; before: boolean } | null>(null);
  const start = useRef<{ id: string; y: number; pointer: number; moved: boolean } | null>(null);
  const ids = rules.map((r) => r.id);

  /** The row under `y` and whether the rule goes above it. */
  const target = (el: HTMLElement, y: number): { over: string; before: boolean } | null => {
    const list = el.closest("ol");
    if (!list) return null;
    const rows = Array.from(list.querySelectorAll<HTMLElement>(":scope > [data-rule]"));
    for (const row of rows) {
      const box = row.getBoundingClientRect();
      if (y < box.top || y > box.bottom) continue;
      const id = row.dataset.rule;
      if (!id) return null;
      return { over: id, before: y < box.top + box.height / 2 };
    }
    // Above the first row or below the last: the ends of the list.
    const first = rows[0];
    const last = rows[rows.length - 1];
    if (first?.dataset.rule && y < first.getBoundingClientRect().top)
      return { over: first.dataset.rule, before: true };
    if (last?.dataset.rule && y > last.getBoundingClientRect().bottom)
      return { over: last.dataset.rule, before: false };
    return null;
  };

  const end = () => {
    start.current = null;
    setState(null);
  };

  const handleProps = (id: string) => ({
    onPointerDown: (e: ReactPointerEvent<HTMLButtonElement>) => {
      if (e.button !== 0) return;
      start.current = { id, y: e.clientY, pointer: e.pointerId, moved: false };
      // The moves keep coming to the handle while the pointer is elsewhere.
      if (typeof e.currentTarget.setPointerCapture === "function")
        try {
          e.currentTarget.setPointerCapture(e.pointerId);
        } catch {
          // Not captured: the moves over the handle still work.
        }
    },
    onPointerMove: (e: ReactPointerEvent<HTMLButtonElement>) => {
      const s = start.current;
      if (!s || s.id !== id) return;
      if (!s.moved && Math.abs(e.clientY - s.y) < DRAG_START_PX) return;
      s.moved = true;
      e.preventDefault();
      const t = target(e.currentTarget, e.clientY);
      setState(t ? { id, ...t } : { id, over: id, before: true });
    },
    onPointerUp: (e: ReactPointerEvent<HTMLButtonElement>) => {
      const s = start.current;
      if (!s || s.id !== id) return;
      const t = s.moved ? target(e.currentTarget, e.clientY) : null;
      end();
      if (!t || t.over === id) return;
      const from = ids.indexOf(id);
      const over = ids.indexOf(t.over);
      if (from < 0 || over < 0) return;
      const slot = over + (t.before ? 0 : 1);
      const to = slot > from ? slot - 1 : slot;
      if (to !== from) onMove(id, to);
    },
    onPointerCancel: end,
    onKeyUp: (e: KeyboardEvent<HTMLButtonElement>) => {
      if (e.key === "Escape" && start.current) end();
    },
  });

  const classOf = (id: string): string => {
    if (!state) return "";
    if (state.id === id) return " dragging";
    if (state.over !== id) return "";
    return state.before ? " drop-before" : " drop-after";
  };

  return { handleProps, classOf };
}

/** How far the pointer must move before a press on the handle becomes a drag. */
const DRAG_START_PX = 4;
