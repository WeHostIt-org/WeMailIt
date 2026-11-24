/**
 * Create Rule From This Message (design/mockups/filters.html, view 3): the short dialog
 * the mail window opens from the reading pane's More menu or the right-click menu. It is
 * filled in from the message (its sender and subject) and saves a rule that moves such
 * mail to a folder, as the last rule, switched on.
 *
 * Saving reads the filters again and saves on top of exactly that version (read, compare,
 * write), so a change made meanwhile elsewhere is never overwritten. When the filters
 * cannot be changed here (made elsewhere, the filter service cannot be reached, or it
 * refused the sign-in) the dialog says so and saves nothing. With Also Move…, the
 * Apply To Mail Already Here dialog follows (it counts first, nothing changes before it
 * is confirmed).
 */

import { useEffect, useId, useRef, useState } from "react";

import {
  FieldsError,
  type FilterRuleWire,
  type FiltersWire,
  type MailFolderWire,
} from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { ApplyRuleDialog } from "./ApplyRuleDialog.tsx";
import { newRuleId, outcomeProblem, type FiltersClient, type SaveProblem } from "./filtersModel.ts";

/** What the dialog is filled in from. */
export interface RuleSource {
  accountId: string;
  /** The account's address (the rule is for its new mail). */
  accountEmail: string;
  /** The sender of the newest message, and their name if known. */
  fromAddress: string;
  fromName: string;
  subject: string;
}

type Load =
  | { kind: "loading" }
  | { kind: "ready"; view: FiltersWire; folders: MailFolderWire[] }
  | { kind: "blocked"; problem: SaveProblem }
  | { kind: "error"; text: string };

const message = (err: unknown) =>
  err instanceof Error ? err.message : "The server did not answer.";

/** Why the filters of this account cannot be changed here, or null. */
function blockedBy(view: FiltersWire): SaveProblem | null {
  if (view.status === "unavailable")
    return {
      title: "Filters Are Not Available On This Server",
      text: `WeMailIt could not reach the filter service (ManageSieve) on ${view.host} port ${String(view.port)}. Nothing was saved.`,
    };
  if (view.status === "sign_in_refused")
    return {
      title: "The Mail Server Refused The Sign-In For Filters",
      text: `${view.host} did not accept your password for its filter service, although mail works with it. Nothing was saved. Settings → Filters says more.`,
    };
  if (!view.editable)
    return {
      title: "These Filters Are Made Elsewhere",
      text: `The active filter script on ${view.host} was made by another program, and WeMailIt never changes rules made elsewhere. Nothing was saved.`,
    };
  if (view.rules.length >= view.limits.maxRules)
    return {
      title: "There Are Too Many Rules",
      text: `This account has ${String(view.rules.length)} rules, the most WeMailIt keeps. Delete one in Settings → Filters first. Nothing was saved.`,
    };
  return null;
}

/** At most `max` characters (whole characters, not bytes). */
function clip(text: string, max: number): string {
  const chars = Array.from(text.trim());
  return chars.length > max ? chars.slice(0, max).join("").trim() : chars.join("");
}

/** At most `max` bytes of UTF-8, cut at a character. */
function clipBytes(text: string, max: number): string {
  const enc = new TextEncoder();
  let out = "";
  for (const c of text.trim()) {
    if (enc.encode(out + c).length > max) break;
    out += c;
  }
  return out;
}

export function CreateRuleDialog({
  client,
  from,
  onClose,
  onCreated,
}: {
  client: FiltersClient;
  from: RuleSource;
  /** Cancel, or Close after a problem: nothing was saved. */
  onClose: () => void;
  /**
   * The rule was saved; `changed`: how many messages already in Inbox were changed
   * (Also Move…), 0 when none or not asked.
   */
  onCreated: (rule: FilterRuleWire, host: string, changed: number) => void;
}) {
  const uid = useId();
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [attempt, setAttempt] = useState(0);
  const [name, setName] = useState(`From ${from.fromName || from.fromAddress}`);
  const [useFrom, setUseFrom] = useState(true);
  const [useSubject, setUseSubject] = useState(false);
  const [subject, setSubject] = useState(from.subject);
  const [folder, setFolder] = useState("");
  const [markRead, setMarkRead] = useState(false);
  const [applyAfter, setApplyAfter] = useState(false);
  const [tried, setTried] = useState(false);
  const [saving, setSaving] = useState(false);
  const [problem, setProblem] = useState<SaveProblem | null>(null);
  const [saved, setSaved] = useState<{ rule: FilterRuleWire; host: string } | null>(null);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  useEffect(() => {
    let live = true;
    Promise.all([client.filters(from.accountId), client.folders(from.accountId)]).then(
      ([view, folders]) => {
        if (!live) return;
        const blocked = blockedBy(view);
        setLoad(blocked ? { kind: "blocked", problem: blocked } : { kind: "ready", view, folders });
      },
      (err: unknown) => {
        if (live) setLoad({ kind: "error", text: message(err) });
      },
    );
    return () => {
      live = false;
    };
  }, [client, from.accountId, attempt]);

  if (saved) {
    // Also Move…: the rule is saved; the matching mail already here is counted first.
    if (!client.applyFilter) return null;
    return (
      <ApplyRuleDialog
        client={{ applyFilter: client.applyFilter }}
        accountId={from.accountId}
        rule={saved.rule}
        onClose={(changed) => {
          onCreated(saved.rule, saved.host, changed);
        }}
      />
    );
  }

  const limits = load.kind === "ready" ? load.view.limits : null;
  const subjectText = limits ? clipBytes(subject, limits.maxValueBytes) : subject.trim();
  const errors = {
    name: name.trim() === "" ? "Enter a name for the rule." : null,
    when:
      !useFrom && !(useSubject && subjectText !== "")
        ? "Tick at least one, with some subject text."
        : null,
    folder: folder === "" ? "Choose a folder." : null,
  };
  const shown = tried ? errors : { name: null, when: null, folder: null };
  const choices =
    load.kind === "ready"
      ? load.folders.filter((f) => f.selectable && f.role !== "inbox" && f.role !== "trash")
      : [];

  const create = () => {
    setTried(true);
    if (saving || load.kind !== "ready" || errors.name || errors.when || errors.folder) return;
    const max = load.view.limits;
    setSaving(true);
    setProblem(null);
    // Read, compare, write: the rule goes on top of the version on the server now.
    client
      .filters(from.accountId)
      .then(async (fresh) => {
        const blocked = blockedBy(fresh);
        if (blocked) return { problem: blocked };
        const rule: FilterRuleWire = {
          id: newRuleId(fresh.rules.map((r) => r.id)),
          name: clip(name, max.maxNameChars),
          enabled: true,
          match: "all",
          conditions: [
            ...(useFrom
              ? [{ field: "from" as const, op: "is" as const, value: from.fromAddress }]
              : []),
            ...(useSubject && subjectText !== ""
              ? [{ field: "subject" as const, op: "contains" as const, value: subjectText }]
              : []),
          ],
          actions: [
            { action: "move_to", folder },
            ...(markRead ? [{ action: "mark_read" as const }] : []),
          ],
          stop: false,
        };
        const result = await client.saveFilters(from.accountId, {
          version: fresh.version ?? "",
          rules: [...fresh.rules, rule],
        });
        if (result.outcome === "saved" && result.filters) {
          const kept = result.filters.rules.find((r) => r.id === rule.id) ?? rule;
          return { rule: kept, host: result.filters.host };
        }
        return {
          problem: outcomeProblem(result, fresh.host) ?? {
            title: "The Rule Was Not Saved",
            text: "Nothing was changed.",
          },
        };
      })
      .then(
        (done) => {
          if (!alive.current) return;
          setSaving(false);
          if ("problem" in done) {
            setProblem(
              done.problem.reload
                ? {
                    title: done.problem.title,
                    text: `${done.problem.text} Choose Create Rule again to save it on top of the new version.`,
                  }
                : done.problem,
            );
            return;
          }
          if (applyAfter && client.applyFilter) setSaved(done);
          else onCreated(done.rule, done.host, 0);
        },
        (err: unknown) => {
          if (!alive.current) return;
          setSaving(false);
          const field = err instanceof FieldsError ? err.fields[0]?.message : undefined;
          setProblem({ title: "The Rule Was Not Saved", text: field ?? message(err) });
        },
      );
  };

  const title = (
    <h2 className="dlg-title flt-dlg-title" id={`${uid}-title`} tabIndex={-1}>
      Create Rule From This Message
    </h2>
  );

  if (load.kind !== "ready") {
    return (
      <Modal titleId={`${uid}-title`} wide onClose={onClose}>
        {title}
        {load.kind === "loading" ? (
          <p className="dlg-meta" role="status">
            <Icon name="loader" size="sm" className="spin" />
            <span>Reading the filters of {from.accountEmail}…</span>
          </p>
        ) : (
          <div className={`callout ${load.kind === "blocked" ? "warn" : "bad"}`} role="alert">
            <Icon name="alert" />
            <div>
              <p>
                <strong>
                  {load.kind === "blocked" ? load.problem.title : "The Filters Could Not Be Read"}
                </strong>
              </p>
              <p>
                {load.kind === "blocked" ? load.problem.text : `${load.text} Nothing was saved.`}
              </p>
            </div>
          </div>
        )}
        <div className="acts">
          {load.kind === "error" && (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                setLoad({ kind: "loading" });
                setAttempt((n) => n + 1);
              }}
            >
              <Icon name="refresh" size="sm" />
              Try Again
            </button>
          )}
          <button type="button" className="btn btn-primary" data-autofocus onClick={onClose}>
            {load.kind === "loading" ? "Cancel" : "Close"}
          </button>
        </div>
      </Modal>
    );
  }

  const err = (id: string, text: string | null) =>
    text ? (
      <p className="error flt-error" id={id}>
        <Icon name="alert" size="sm" />
        <span>{text}</span>
      </p>
    ) : null;
  const invalid = (id: string, text: string | null) =>
    text ? { "aria-invalid": true as const, "aria-describedby": id } : {};

  return (
    <Modal titleId={`${uid}-title`} wide onClose={saving ? () => undefined : onClose}>
      {title}
      <p className="dlg-text">
        For new mail to {from.accountEmail}. It is saved on the mail server as your last rule,
        switched on.
      </p>
      {problem && (
        <div className="callout bad" role="alert">
          <Icon name="alert" />
          <div>
            <p>
              <strong>{problem.title}</strong>
            </p>
            <p>{problem.text}</p>
          </div>
        </div>
      )}
      <div className="dlg-body flt-quick">
        <div className="field">
          <label htmlFor={`${uid}-name`}>Rule Name</label>
          <input
            className="input"
            id={`${uid}-name`}
            value={name}
            disabled={saving}
            onChange={(e) => {
              setName(e.target.value);
            }}
            {...invalid(`${uid}-name-err`, shown.name)}
          />
          {err(`${uid}-name-err`, shown.name)}
        </div>
        <div className="flt-quick-cond" role="group" aria-labelledby={`${uid}-when`}>
          <span className="field-l" id={`${uid}-when`}>
            When A New Message
          </span>
          <div className="check">
            <input
              type="checkbox"
              id={`${uid}-from`}
              checked={useFrom}
              disabled={saving}
              onChange={(e) => {
                setUseFrom(e.target.checked);
              }}
            />
            <label htmlFor={`${uid}-from`}>
              Is From <span className="mono">{from.fromAddress}</span>
            </label>
          </div>
          <div className="check flt-quick-subj">
            <input
              type="checkbox"
              id={`${uid}-subj`}
              checked={useSubject}
              disabled={saving}
              onChange={(e) => {
                setUseSubject(e.target.checked);
              }}
            />
            <label htmlFor={`${uid}-subj`}>Has A Subject Containing</label>
            <input
              className="input"
              aria-label="Subject Text"
              value={subject}
              disabled={!useSubject || saving}
              onChange={(e) => {
                setSubject(e.target.value);
              }}
            />
          </div>
          {err(`${uid}-when-err`, shown.when)}
        </div>
        <div className="field">
          <label htmlFor={`${uid}-folder`}>Move It To</label>
          <select
            className="select"
            id={`${uid}-folder`}
            value={folder}
            disabled={saving}
            onChange={(e) => {
              setFolder(e.target.value);
            }}
            {...invalid(`${uid}-folder-err`, shown.folder)}
          >
            <option value="">Choose A Folder</option>
            {choices.map((f) => (
              <option key={f.id} value={f.name}>
                {f.name}
              </option>
            ))}
          </select>
          {err(`${uid}-folder-err`, shown.folder)}
        </div>
        <div className="check">
          <input
            type="checkbox"
            id={`${uid}-read`}
            checked={markRead}
            disabled={saving}
            onChange={(e) => {
              setMarkRead(e.target.checked);
            }}
          />
          <label htmlFor={`${uid}-read`}>Also Mark It Read</label>
        </div>
        {client.applyFilter && (
          <div className="check">
            <input
              type="checkbox"
              id={`${uid}-exist`}
              checked={applyAfter}
              disabled={saving}
              aria-describedby={`${uid}-exist-help`}
              onChange={(e) => {
                setApplyAfter(e.target.checked);
              }}
            />
            <label htmlFor={`${uid}-exist`}>Also Move Such Messages Already In Inbox</label>
            <p className="help" id={`${uid}-exist-help`}>
              After saving, WeMailIt counts them and asks before it moves any.
            </p>
          </div>
        )}
      </div>
      <div className="acts">
        <button type="button" className="btn btn-secondary" disabled={saving} onClick={onClose}>
          Cancel
        </button>
        <button type="button" className="btn btn-primary" disabled={saving} onClick={create}>
          <Icon name={saving ? "loader" : "check"} size="sm" className={saving ? "spin" : ""} />
          Create Rule
        </button>
      </div>
    </Modal>
  );
}
