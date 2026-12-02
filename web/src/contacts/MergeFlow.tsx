// Contact merging (design/mockups/contact-lists-and-merge.html, views 3 to 5, decisions 8
// to 17): Find Duplicates, the merge dialog with its steps, and the dialog that says why
// contacts cannot be merged. Every name and value came from the mail server and is shown
// as text only. Nothing is ever deleted for good: the server keeps a copy of every
// contact under Recently Deleted before it writes, and a merge can be undone.

import { useCallback, useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";

import type {
  ContactWire,
  DuplicateGroupWire,
  DuplicatesWire,
  MergePreviewWire,
  MergeResultWire,
  MergeSideWire,
} from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { ContactPicture } from "./ContactCard.tsx";
import type { ContactsClient } from "./contactsClient.ts";
import { labelText, plural } from "./contactsModel.ts";
import {
  asked,
  choicesOf,
  defaultPicks,
  listsText,
  MERGE_FIELDS,
  MERGE_MAX,
  nameOf,
  reasonText,
  resultText,
  stepOk,
  stepText,
  stepWarn,
  undoText,
  valueOf,
  type MergeField,
  type MergePicks,
} from "./mergeModel.ts";
import "./contacts.css";

/** The address book value of Find Duplicates in the left pane. */
export const DUPLICATES_BOOK = "duplicates";

/** Contacts synced longer ago than this are said to be old on the page. */
const STALE_SECONDS = 24 * 3600;

/** What a merge asks the window to open: the contacts, and the one details are copied into. */
export interface MergeAsk {
  ids: string[];
  /** Copy Details Into (decision 12): only this contact changes. */
  copyInto: string | null;
}

/** A finished merge (or copy), for the note with Undo. */
export interface MergeDone {
  mergeId: string;
  contact: ContactWire | null;
  keptName: string;
  others: string[];
  copyOnly: boolean;
  unknownAdded: number;
}

export interface DupAccount {
  accountId: string;
  email: string;
}

const errorText = (e: unknown): string => (e instanceof Error ? e.message : String(e));

/** The contacts that can be changed (the one details are copied into). */
const writable = (c: ContactWire): boolean => !c.summary.readOnly && c.editable !== false;

// -------------------------------------------------------------------- Find Duplicates

/**
 * Find Duplicates (view 3): the possible duplicates of one account, read from the stored
 * copy (decision 9). Nothing is changed until Merge; Not The Same Person is remembered by
 * WeMailIt only (decision 11).
 */
export function DuplicatesPage({
  client,
  accounts,
  online,
  phone,
  rev,
  header,
  onMerge,
  onOpen,
  onSay,
}: {
  client: ContactsClient;
  accounts: DupAccount[];
  online: boolean;
  phone: boolean;
  /** Changes when the contacts may have changed (a sync, a merge): read again. */
  rev: number;
  /** The phone's top bar. */
  header?: ReactNode;
  onMerge: (ask: MergeAsk) => void;
  onOpen: (contactId: string) => void;
  onSay: (text: string) => void;
}) {
  const headingId = useId();
  const [accountId, setAccountId] = useState(accounts[0]?.accountId ?? "");
  const [showHidden, setShowHidden] = useState(false);
  // `at`: when the answer came (Unix seconds), to say how old the stored contacts are.
  const [found, setFound] = useState<{ key: string; view: DuplicatesWire; at: number } | null>(
    null,
  );
  const [error, setError] = useState<{ key: string; message: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [n, setN] = useState(0);
  const account = accounts.find((a) => a.accountId === accountId) ?? accounts[0];
  const shownId = account?.accountId ?? "";
  const key = `${shownId}\n${String(showHidden)}\n${String(rev)}\n${String(n)}`;

  useEffect(() => {
    if (shownId === "") return;
    let live = true;
    client.contactDuplicates(shownId, showHidden).then(
      (view) => {
        if (live) setFound({ key, view, at: Date.now() / 1000 });
      },
      (e: unknown) => {
        if (live) setError({ key, message: errorText(e) });
      },
    );
    return () => {
      live = false;
    };
  }, [client, shownId, showHidden, key]);

  const view = found?.key === key ? found.view : null;
  const failed = error?.key === key ? error.message : null;
  const email = account?.email || "this account";

  const hide = async (group: DuplicateGroupWire, hideIt: boolean) => {
    if (busy) return;
    setBusy(true);
    try {
      await client.hideDuplicates(
        group.contacts.map((c) => c.contact.id),
        hideIt,
      );
      // At most 20 are marked at once (review L10): the rest of a larger group is said, not
      // hidden silently.
      const rest =
        group.more > 0
          ? ` Only the ${String(group.contacts.length)} shown were marked; ${plural(group.more, "other contact", "other contacts")} of the group may still show.`
          : "";
      onSay(
        hideIt
          ? `Marked Not The Same Person. They are not shown here again; Show Hidden brings them back.${rest}`
          : `Shown again as possible duplicates.${rest}`,
      );
      setN((x) => x + 1);
    } catch (e) {
      onSay(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const age = view?.syncedAt && found ? found.at - view.syncedAt : null;
  const stale = !online || (age !== null && age > STALE_SECONDS);
  const days = age !== null ? Math.max(1, Math.floor(age / 86_400)) : 0;
  const blocked = online ? null : "Needs A Connection";

  let body: ReactNode;
  if (failed)
    body = (
      <div className="c-emptybox">
        <span className="c-empty-icon bad">
          <Icon name="alert" size="lg" />
        </span>
        <h2>Duplicates Could Not Be Looked For</h2>
        <p role="alert">{failed}</p>
        <div className="c-acts-row">
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => {
              setN((x) => x + 1);
            }}
          >
            Try Again
          </button>
        </div>
      </div>
    );
  else if (!view)
    body = (
      <div className="c-emptybox" role="status">
        <span className="c-empty-icon">
          <Icon name="loader" size="lg" />
        </span>
        <h2>Looking For Duplicates…</h2>
        <p>
          Comparing names, email addresses and phone numbers of the contacts as last synced; nothing
          is changed.
        </p>
      </div>
    );
  else if (view.groups.length === 0)
    body = (
      <div className="c-emptybox">
        <span className="c-empty-icon ok">
          <Icon name="checkCircle" size="lg" />
        </span>
        <h2>No Duplicates Found</h2>
        <p>
          No two contacts of {email} share an email address, a phone number or a name.
          {view.hidden > 0
            ? ` ${plural(view.hidden, "group you marked Not The Same Person is", "groups you marked Not The Same Person are")} not shown.`
            : ""}
        </p>
        {view.hidden > 0 && (
          <div className="c-acts-row">
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                setShowHidden(true);
              }}
            >
              Show {view.hidden} Hidden
            </button>
          </div>
        )}
      </div>
    );
  else
    body = (
      <>
        <ul className="c-dup-groups" aria-label="Possible Duplicates">
          {view.groups.map((g) => (
            <DuplicateGroup
              key={`${g.hidden ? "h" : "s"}-${g.contacts.map((c) => c.contact.id).join("-")}`}
              group={g}
              busy={busy}
              blocked={blocked}
              onMerge={onMerge}
              onOpen={onOpen}
              onHide={(hideIt) => {
                void hide(g, hideIt);
              }}
            />
          ))}
        </ul>
        <p className="c-help c-dup-foot">
          {plural(view.groups.filter((g) => !g.hidden).length, "group found", "groups found")} among{" "}
          {plural(view.compared, "contact", "contacts")} in{" "}
          {plural(view.books, "address book", "address books")}. Contacts of different mail accounts
          are never grouped.
          {view.notCompared > 0
            ? ` ${plural(view.notCompared, "more contact was", "more contacts were")} not compared (WeMailIt compares at most 5,000).`
            : ""}{" "}
          {view.hidden > 0 && (
            <button
              type="button"
              className="link-btn"
              onClick={() => {
                setShowHidden(!showHidden);
              }}
            >
              {showHidden
                ? "Hide Them Again"
                : `Show ${String(view.hidden)} Hidden (Not The Same Person)`}
            </button>
          )}
        </p>
      </>
    );

  return (
    <section className="c-wide c-dups" aria-labelledby={headingId}>
      {header}
      <div className="c-dups-inner">
        <div className="c-dup-head">
          <div>
            <h1 id={headingId} tabIndex={-1} className={phone ? "visually-hidden" : undefined}>
              Possible Duplicates
            </h1>
            <p>
              Contacts in your address books of <b>{email}</b> that may be the same person. Nothing
              is changed until you merge.
            </p>
          </div>
          {accounts.length > 1 && (
            <div className="segmented" role="group" aria-label="Account">
              {accounts.map((a) => (
                <button
                  key={a.accountId}
                  type="button"
                  aria-pressed={a.accountId === shownId}
                  onClick={() => {
                    setAccountId(a.accountId);
                    setShowHidden(false);
                  }}
                >
                  {a.email || "Mail Account"}
                </button>
              ))}
            </div>
          )}
        </div>
        {view && stale && (
          <div className="callout warn c-dup-stale" role="note">
            <Icon name="alert" />
            <div>
              <b>
                {age !== null && age > STALE_SECONDS
                  ? `Contacts Not Synced For ${plural(days, "Day", "Days")}`
                  : "You Are Offline"}
              </b>
              <p>
                {online
                  ? "The duplicates below are from the contacts as last synced, so they may be out of date. Sync the contacts to look again."
                  : "The duplicates below may be out of date, and merging waits until you are back online."}
              </p>
            </div>
          </div>
        )}
        {body}
      </div>
    </section>
  );
}

function DuplicateGroup({
  group,
  busy,
  blocked,
  onMerge,
  onOpen,
  onHide,
}: {
  group: DuplicateGroupWire;
  busy: boolean;
  blocked: string | null;
  onMerge: (ask: MergeAsk) => void;
  onOpen: (contactId: string) => void;
  onHide: (hide: boolean) => void;
}) {
  const headId = useId();
  const ids = group.contacts.map((c) => c.contact.id);
  const readOnly = group.contacts.some((c) => c.contact.readOnly);
  const target = group.contacts.find((c) => !c.contact.readOnly);
  const targetName = target ? target.contact.name || target.contact.email || "Your Contact" : "";
  const many = ids.length > MERGE_MAX;
  const acts = (
    <GroupActs
      group={group}
      ids={ids}
      readOnly={readOnly}
      target={target}
      targetName={targetName}
      many={many}
      blocked={blocked}
      busy={busy}
      onMerge={onMerge}
      onHide={onHide}
    />
  );
  return (
    <li className="c-dup-group" aria-labelledby={headId}>
      <div className="c-dup-why">
        <h2 id={headId}>
          <b>{reasonText(group)}</b>
          {group.value ? ` · ${group.value}` : ""}
        </h2>
        <span className={group.likely ? "tag c-tag c-tag-accent" : "tag c-tag"}>
          {group.likely ? "Likely" : "Possible"}
        </span>
        {group.hidden && <span className="tag c-tag">Not The Same Person</span>}
      </div>
      {acts}
      <ul className="c-dup-cards">
        {group.contacts.map((c) => {
          const name = c.contact.name || c.contact.email || c.contact.company || "No Name";
          return (
            <li key={c.contact.id}>
              <button
                type="button"
                className="c-dup-card"
                title={`Open ${name}`}
                onClick={() => {
                  onOpen(c.contact.id);
                }}
              >
                <ContactPicture name={name} size="md" />
                <span className="c-dup-lines">
                  <span className="c-dup-name">{name}</span>
                  <span className="c-dup-line">
                    {c.bookName}
                    {c.contact.readOnly && (
                      <span className="tag c-tag">
                        <Icon name="lock" size="sm" />
                        Read Only
                      </span>
                    )}
                  </span>
                  {c.contact.email && (
                    <span className="c-dup-line">
                      {group.reason === "email" ? <b>{c.contact.email}</b> : c.contact.email}
                    </span>
                  )}
                  {c.phone && (
                    <span className="c-dup-line">
                      {group.reason === "phone" ? <b>{c.phone}</b> : c.phone}
                    </span>
                  )}
                  {c.contact.company && <span className="c-dup-line">{c.contact.company}</span>}
                  {c.changed && <span className="c-dup-line">Changed {c.changed}</span>}
                </span>
              </button>
            </li>
          );
        })}
      </ul>
      {group.more > 0 && (
        <p className="c-help">{plural(group.more, "more contact", "more contacts")} not shown.</p>
      )}
    </li>
  );
}

/** A group's actions: before its cards in the tab order, shown under them (CSS `order`). */
function GroupActs({
  group,
  ids,
  readOnly,
  target,
  targetName,
  many,
  blocked,
  busy,
  onMerge,
  onHide,
}: {
  group: DuplicateGroupWire;
  ids: string[];
  readOnly: boolean;
  target: DuplicateGroupWire["contacts"][number] | undefined;
  targetName: string;
  many: boolean;
  blocked: string | null;
  busy: boolean;
  onMerge: (ask: MergeAsk) => void;
  onHide: (hide: boolean) => void;
}) {
  // Writable contacts are merged even when the group also holds a read-only one (review L10);
  // Copy Details is for when fewer than two can be changed.
  const writableIds = group.contacts.filter((c) => !c.contact.readOnly).map((c) => c.contact.id);
  const canMerge = writableIds.length >= 2;
  const mergeIds = readOnly ? writableIds : ids;
  return (
    <div className="c-dup-acts">
      {readOnly && !canMerge ? (
        <>
          <span className="c-help c-dup-ro">
            <Icon name="lock" size="sm" />
            {target
              ? " One is in a book shared with you read only, so they cannot be merged. Copy what you need into your own contact."
              : " They are in books shared with you read only, so WeMailIt cannot change them."}
          </span>
          {target && (
            <button
              type="button"
              className="btn btn-secondary"
              disabled={blocked !== null || busy}
              title={blocked ?? undefined}
              onClick={() => {
                onMerge({ ids: ids.slice(0, MERGE_MAX), copyInto: target.contact.id });
              }}
            >
              <Icon name="copy" size="sm" />
              Copy Details Into {targetName}…
            </button>
          )}
        </>
      ) : (
        <>
          <button
            type="button"
            className={group.likely ? "btn btn-primary" : "btn btn-secondary"}
            disabled={blocked !== null || busy}
            title={
              blocked ??
              (many || mergeIds.length > MERGE_MAX
                ? "Merges the first 5; WeMailIt merges at most 5 at once"
                : undefined)
            }
            onClick={() => {
              onMerge({ ids: mergeIds.slice(0, MERGE_MAX), copyInto: null });
            }}
          >
            <Icon name="merge" size="sm" />
            Merge…
          </button>
          {readOnly && (
            <span className="c-help c-dup-ro">
              <Icon name="lock" size="sm" /> The ones shared with you read only are left as they
              are.
            </span>
          )}
        </>
      )}
      <button
        type="button"
        className="btn btn-ghost"
        disabled={busy}
        onClick={() => {
          onHide(!group.hidden);
        }}
      >
        {group.hidden ? "Show As Possible Duplicates" : "Not The Same Person"}
      </button>
    </div>
  );
}

// -------------------------------------------------------------------- the merge dialog

type Stage =
  | { kind: "loading" }
  | { kind: "failed"; message: string }
  | { kind: "blocked" }
  | { kind: "choose" }
  | { kind: "busy" }
  | { kind: "half"; run: Extract<MergeResultWire, { outcome: "merged" }> }
  /** Merged, but a list could not be changed: said, never ticked (decision 15). */
  | { kind: "warned"; run: Extract<MergeResultWire, { outcome: "merged" }>; done: MergeDone };

/**
 * Merge (view 4): choose the kept contact and the single-value fields, then the server
 * writes in the safe order (decision 16) and says how each step ended. Also Copy Details
 * Into (decision 12), where only the chosen contact changes.
 */
export function MergeDialog({
  client,
  ask,
  phone,
  online,
  accountEmail,
  onClose,
  onDone,
  onUndone,
}: {
  client: ContactsClient;
  ask: MergeAsk;
  phone: boolean;
  online: boolean;
  /** The email address of an account, by id ("" when not known). */
  accountEmail: (accountId: string) => string;
  onClose: () => void;
  onDone: (done: MergeDone) => void;
  onUndone: (text: string) => void;
}) {
  const id = useId();
  const [stage, setStage] = useState<Stage>({ kind: "loading" });
  const [preview, setPreview] = useState<MergePreviewWire | null>(null);
  const [copyOnly, setCopyOnly] = useState(ask.copyInto !== null);
  const [keepId, setKeepId] = useState(ask.copyInto ?? "");
  const [picks, setPicks] = useState<MergePicks>({});
  const [conflict, setConflict] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);

  const start = useCallback((p: MergePreviewWire, keep: string) => {
    setPreview(p);
    setKeepId(keep);
    setPicks(
      defaultPicks(
        p.sides.map((s) => s.contact),
        keep,
      ),
    );
  }, []);

  useEffect(() => {
    let live = true;
    client.mergePreview(ask.ids).then(
      (p) => {
        if (!live) return;
        const copyTarget =
          ask.copyInto ??
          (p.blocked ? (p.sides.find((s) => writable(s.contact))?.contact.summary.id ?? "") : "");
        start(p, ask.copyInto ?? p.keepId);
        if (ask.copyInto === null && p.blocked) {
          setKeepId(copyTarget || p.keepId);
          setStage({ kind: "blocked" });
        } else setStage({ kind: "choose" });
      },
      (e: unknown) => {
        if (live) setStage({ kind: "failed", message: errorText(e) });
      },
    );
    return () => {
      live = false;
    };
  }, [client, ask, start]);

  const sides = useMemo(() => preview?.sides ?? [], [preview]);
  const contacts = sides.map((s) => s.contact);
  const kept = contacts.find((c) => c.summary.id === keepId) ?? contacts[0];
  const keptName = kept ? nameOf(kept) : "";
  const others = contacts.filter((c) => c.summary.id !== kept?.summary.id);
  const blocked = online ? null : "Needs A Connection";

  const finish = (r: MergeResultWire) => {
    if (r.outcome === "changed") {
      // Nothing was merged: the table shows the new versions (decision 16).
      const fresh = new Map(r.changed.map((c) => [c.summary.id, c]));
      const changedNames = sides
        .filter((s) => {
          const now = fresh.get(s.contact.summary.id);
          return now !== undefined && now.revision !== s.contact.revision;
        })
        .map((s) => nameOf(fresh.get(s.contact.summary.id) ?? s.contact));
      const next: MergePreviewWire = {
        sides: sides.map((s) => ({ ...s, contact: fresh.get(s.contact.summary.id) ?? s.contact })),
        keepId: preview?.keepId ?? keepId,
        blocked: preview?.blocked ?? null,
      };
      start(next, keepId);
      setConflict(changedNames.length > 0 ? changedNames : others.map(nameOf));
      setStage({ kind: "choose" });
      return;
    }
    if (r.finished) {
      const done: MergeDone = {
        mergeId: r.mergeId,
        contact: r.contact,
        keptName: r.contact ? nameOf(r.contact) : keptName,
        others: others.map(nameOf),
        copyOnly,
        unknownAdded: r.unknownAdded,
      };
      if (r.steps.some(stepWarn)) setStage({ kind: "warned", run: r, done });
      else onDone(done);
      return;
    }
    setStage({ kind: "half", run: r });
  };

  const merge = async () => {
    if (!kept || blocked || stage.kind === "busy") return;
    setError(null);
    setConflict([]);
    setStage({ kind: "busy" });
    try {
      const r = await client.mergeContacts({
        keepId: kept.summary.id,
        otherIds: others.map((c) => c.summary.id),
        revisions: contacts.map((c) => ({ contactId: c.summary.id, revision: c.revision ?? "" })),
        choices: choicesOf(picks, kept.summary.id),
        copyOnly,
      });
      finish(r);
    } catch (e) {
      setError(errorText(e));
      setStage({ kind: "choose" });
    }
  };

  // One operation at a time: a second click in the same render sees the flag (the server
  // also answers "already in progress" to another window's).
  const running = useRef(false);

  const again = async () => {
    if (stage.kind !== "half" || blocked || running.current) return;
    running.current = true;
    const run = stage.run;
    setError(null);
    setStage({ kind: "busy" });
    try {
      finish(await client.finishMerge(run.mergeId));
    } catch (e) {
      setError(errorText(e));
      setStage({ kind: "half", run });
    } finally {
      running.current = false;
    }
  };

  const undo = async () => {
    if ((stage.kind !== "half" && stage.kind !== "warned") || blocked || running.current) return;
    running.current = true;
    const back = stage;
    setError(null);
    setStage({ kind: "busy" });
    try {
      onUndone(undoText(await client.undoMerge(back.run.mergeId)));
    } catch (e) {
      setError(errorText(e));
      setStage(back);
    } finally {
      running.current = false;
    }
  };

  const close = () => {
    // Never closed while the server writes. A merge left half done stays under Recently
    // Deleted with Try Again and Undo Merge.
    if (stage.kind === "busy") return;
    if (stage.kind === "warned") {
      onDone(stage.done);
      return;
    }
    onClose();
  };

  if (stage.kind === "loading" || stage.kind === "failed")
    return (
      <Modal titleId={`${id}-t`} onClose={close}>
        <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
          {copyOnly ? "Copy Details" : `Merge ${String(ask.ids.length)} Contacts`}
        </h2>
        <p className="dlg-text" role={stage.kind === "failed" ? "alert" : "status"}>
          {stage.kind === "failed" ? stage.message : "Reading the contacts…"}
        </p>
        <div className="acts">
          <button type="button" className="btn btn-secondary" onClick={close}>
            {stage.kind === "failed" ? "Close" : "Cancel"}
          </button>
        </div>
      </Modal>
    );

  if (stage.kind === "blocked") {
    const target = contacts.find((c) => c.summary.id === keepId && writable(c));
    return (
      <Modal titleId={`${id}-t`} onClose={close} role="alertdialog">
        <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
          These Contacts Cannot Be Merged
        </h2>
        <p className="dlg-text">
          {contacts.map((c, i) => (
            <span key={c.summary.id}>
              {i > 0 ? "; " : ""}
              <b>{nameOf(c)}</b> is in {c.bookName}
              {accountEmail(c.summary.accountId) ? ` of ${accountEmail(c.summary.accountId)}` : ""}
              {c.summary.readOnly ? ", shared with you read only" : ""}
            </span>
          ))}
          .{" "}
          {preview?.blocked === "accounts"
            ? "Merging would move a contact from one mail account to another, so WeMailIt does not do it."
            : "WeMailIt cannot change a contact in a book shared with you read only, so it does not merge it."}
        </p>
        <div className="acts">
          {target && (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                setCopyOnly(true);
                setStage({ kind: "choose" });
              }}
            >
              Copy Details Into {nameOf(target)}…
            </button>
          )}
          <button type="button" className="btn btn-primary" data-autofocus onClick={close}>
            Close
          </button>
        </div>
      </Modal>
    );
  }

  if (stage.kind === "busy" || stage.kind === "half" || stage.kind === "warned") {
    const run = stage.kind === "busy" ? null : stage.run;
    const warned = stage.kind === "warned";
    return (
      <Modal titleId={`${id}-t`} onClose={close} wide>
        <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
          {run
            ? warned
              ? "Merged, But Some Lists Were Not Changed"
              : run.steps.some((s) => s.kind === "save" && s.state === "done")
                ? "Merged, But One Step Did Not Finish"
                : "The Merge Did Not Finish"
            : copyOnly
              ? "Copying Details…"
              : "Merging…"}
        </h2>
        {/* One status region for the whole run, there from the start, so the outcome is
            announced when the steps come back (the server runs them in one request). */}
        <p className="visually-hidden" role="status">
          {run
            ? `${plural(run.steps.filter(stepOk).length, "step", "steps")} of ${String(run.steps.length)} done. ${run.steps
                .filter((s) => !stepOk(s))
                .map((s) => stepText(s, keptName))
                .join(" ")}`
            : ""}
        </p>
        {run ? (
          <ol className="c-steps">
            {run.steps.map((s, i) => (
              <li
                key={`${s.kind}-${String(i)}`}
                className={stepOk(s) ? "done" : stepWarn(s) ? "warn" : "bad"}
              >
                <Icon name={stepOk(s) ? "checkCircle" : "alert"} size="sm" />
                <span>{stepText(s, keptName)}</span>
              </li>
            ))}
          </ol>
        ) : (
          <p className="dlg-text c-steps-now">
            <Icon name="loader" size="sm" />
            Keeping copies of every contact under Recently Deleted, then saving {keptName}
            {copyOnly ? "." : ", pointing lists to it and moving the others to Recently Deleted."}
          </p>
        )}
        {run && (
          <div className="callout" role="note">
            <Icon name="info" />
            <div>
              <p>
                {warned
                  ? "The lists above still name the merged-away contact; change them by hand if you want. Copies of every contact as it was are kept under Recently Deleted."
                  : "Copies of every contact as it was are kept under Recently Deleted until the merge is finished or undone. You may see both contacts until the last step works; the merge stays under Recently Deleted with Try Again and Undo Merge if you close this."}
              </p>
            </div>
          </div>
        )}
        {error && (
          <p className="dlg-text c-error" role="alert">
            {error}
          </p>
        )}
        {run && (
          <div className="acts">
            <button
              type="button"
              className="btn btn-secondary"
              disabled={blocked !== null}
              title={blocked ?? undefined}
              onClick={() => {
                void undo();
              }}
            >
              Undo The Merge
            </button>
            {warned ? (
              <button type="button" className="btn btn-primary" data-autofocus onClick={close}>
                Done
              </button>
            ) : (
              <button
                type="button"
                className="btn btn-primary"
                disabled={blocked !== null}
                title={blocked ?? undefined}
                onClick={() => {
                  void again();
                }}
              >
                Try The Last Step Again
              </button>
            )}
          </div>
        )}
      </Modal>
    );
  }

  const fields = MERGE_FIELDS.filter(({ field }) => contacts.some((c) => valueOf(c, field) !== ""));
  const unknown = others.filter((c) => (c.card?.unknownCount ?? 0) > 0);
  const title = copyOnly
    ? `Copy Details Into ${keptName}`
    : `Merge ${String(contacts.length)} Contacts`;
  const pick = (field: MergeField, value: string) => {
    setPicks((p) => ({ ...p, [field]: value }));
  };
  // Keep This Contact keeps what the person chose (review L14): a choice names a contact, not
  // "the kept one", so it stays right; only fields not chosen yet get their starting choice.
  const choose = (keep: string) => {
    setKeepId(keep);
    setPicks((was) => ({ ...defaultPicks(contacts, keep), ...was }));
  };
  const canKeep = (c: ContactWire) => !copyOnly && writable(c);

  return (
    <Modal titleId={`${id}-t`} onClose={close} wide>
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        {title}
      </h2>
      <p className="dlg-text" id={`${id}-d`}>
        {copyOnly ? (
          <>
            Choose what <b>{keptName}</b> takes from the others. Their email addresses, phone
            numbers, postal addresses and websites are added; for the rest, choose one. Only{" "}
            {keptName} changes: the others stay as they are.
          </>
        ) : (
          <>
            Choose what the one contact keeps.{" "}
            <b>Email addresses, phone numbers, postal addresses and websites from all are kept</b>;
            for the rest, choose one. The {others.length === 1 ? "other contact goes" : "others go"}{" "}
            to Recently Deleted for 30 days.
          </>
        )}
      </p>
      {conflict.length > 0 && (
        <div className="callout warn" role="alert">
          <Icon name="alert" />
          <div>
            <b>
              {conflict.length === 1
                ? `${conflict[0] ?? "A Contact"} Changed On The Server`
                : "Contacts Changed On The Server"}
            </b>
            <p>
              {conflict.length === 1 ? "It was" : "They were"} changed after this window opened
              (perhaps on your phone). Nothing has been merged. The choices now show the new
              version; check them and {copyOnly ? "copy" : "merge"} again.
            </p>
          </div>
        </div>
      )}
      {phone ? (
        <PhoneChoices
          id={id}
          sides={sides}
          fields={fields.map((f) => f.field)}
          picks={picks}
          keepId={kept?.summary.id ?? ""}
          canKeep={canKeep}
          onKeep={choose}
          onPick={pick}
        />
      ) : (
        <div className="c-mg-wrap">
          <table className="c-mg" aria-describedby={`${id}-d`}>
            <thead>
              <tr>
                <th scope="col">
                  <span className="visually-hidden">Field</span>
                </th>
                {contacts.map((c) => (
                  <th scope="col" key={c.summary.id}>
                    {nameOf(c)}
                    <span className="c-mg-book">{c.bookName}</span>
                    {canKeep(c) && (
                      <label className="c-mg-keep">
                        <input
                          type="radio"
                          name={`${id}-keep`}
                          checked={c.summary.id === kept?.summary.id}
                          onChange={() => {
                            choose(c.summary.id);
                          }}
                        />{" "}
                        Keep This Contact
                      </label>
                    )}
                    {copyOnly && c.summary.id === kept?.summary.id && (
                      <span className="c-mg-keep">Details Are Copied Into This One</span>
                    )}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {fields.map(({ field, label }) => (
                <FieldRow
                  key={field}
                  id={id}
                  field={field}
                  label={label}
                  contacts={contacts}
                  picks={picks}
                  onPick={pick}
                />
              ))}
              <JoinedRow
                label="Email"
                contacts={contacts}
                values={(c) => c.card?.emails.map((e) => e.address) ?? []}
              />
              <JoinedRow
                label="Phone"
                contacts={contacts}
                values={(c) => c.card?.phones.map((p) => `${p.text} (${labelText(p.label)})`) ?? []}
              />
              {!copyOnly && (
                <tr>
                  <th scope="row">Lists</th>
                  {sides.map((s) => (
                    <td
                      key={s.contact.summary.id}
                      className={s.lists.length === 0 ? "same" : undefined}
                    >
                      {s.lists.length === 0 ? "None" : s.lists.map((l) => l.name).join(", ")}
                    </td>
                  ))}
                </tr>
              )}
              <tr className="c-mg-result">
                <th scope="row">Result</th>
                <td colSpan={contacts.length}>
                  {resultText(sides, kept?.summary.id ?? "", picks)}
                  {!copyOnly && listsText(sides, kept?.summary.id ?? "") !== "" && (
                    <span className="c-mg-both"> · {listsText(sides, kept?.summary.id ?? "")}</span>
                  )}
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      )}
      {unknown.length > 0 && (
        <p className="c-note">
          <Icon name="info" size="sm" />
          <span>
            {unknown
              .map(
                (c) => `${nameOf(c)} has ${plural(c.card?.unknownCount ?? 0, "field", "fields")}`,
              )
              .join("; ")}{" "}
            WeMailIt cannot show. {keptName} keeps its own and gains the ones it does not have,
            copied as they are written.
          </span>
        </p>
      )}
      {error && (
        <p className="dlg-text c-error" role="alert">
          {error}
        </p>
      )}
      <div className="acts">
        <button type="button" className="btn btn-secondary" onClick={close}>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={blocked !== null || !kept}
          title={blocked ?? undefined}
          onClick={() => {
            void merge();
          }}
        >
          <Icon name={copyOnly ? "copy" : "merge"} size="sm" />
          {copyOnly ? "Copy Details" : "Merge Into One Contact"}
        </button>
      </div>
    </Modal>
  );
}

/** One single-value field: a radio per side that has it, or the one value kept. */
function FieldRow({
  id,
  field,
  label,
  contacts,
  picks,
  onPick,
}: {
  id: string;
  field: MergeField;
  label: string;
  contacts: ContactWire[];
  picks: MergePicks;
  onPick: (field: MergeField, value: string) => void;
}) {
  const isAsked = asked(contacts, field);
  const name = `${id}-${field}`;
  return (
    <tr>
      <th scope="row" id={`${name}-h`}>
        {label}
      </th>
      {contacts.map((c, i) => {
        const value = valueOf(c, field);
        if (value === "")
          return (
            <td key={c.summary.id} className="same">
              None
            </td>
          );
        if (!isAsked)
          return (
            <td key={c.summary.id}>
              {field === "photo" ? "Photo (kept as it is)" : value}
              <span className="c-mg-both"> · kept</span>
            </td>
          );
        return (
          <td key={c.summary.id}>
            <label>
              <input
                type="radio"
                name={name}
                aria-describedby={`${name}-h`}
                // The row's radios share a name (one group); each says its field and contact.
                aria-label={`${label}: ${field === "photo" ? "the photo" : value}, from ${nameOf(c)}`}
                checked={picks[field] === c.summary.id}
                onChange={() => {
                  onPick(field, c.summary.id);
                }}
              />{" "}
              {field === "photo" ? "This Photo" : value}
            </label>
            {field === "note" && i === contacts.length - 1 && (
              <label className="c-mg-also">
                <input
                  type="radio"
                  name={name}
                  checked={picks.note === "both"}
                  onChange={() => {
                    onPick("note", "both");
                  }}
                />{" "}
                Both, one after the other
              </label>
            )}
          </td>
        );
      })}
    </tr>
  );
}

/** Emails or phones: every one is kept, the same one once. */
function JoinedRow({
  label,
  contacts,
  values,
}: {
  label: string;
  contacts: ContactWire[];
  values: (c: ContactWire) => string[];
}) {
  const all = contacts.map(values);
  if (all.every((v) => v.length === 0)) return null;
  return (
    <tr>
      <th scope="row">{label}</th>
      {all.map((v, i) => (
        <td key={contacts[i]?.summary.id ?? i} className={v.length === 0 ? "same" : undefined}>
          {v.length === 0 ? "None" : v.join(", ")}
          {v.length > 0 && <span className="c-mg-both"> · kept</span>}
        </td>
      ))}
    </tr>
  );
}

/** The phone's merge: one block per field that differs (view 5). */
function PhoneChoices({
  id,
  sides,
  fields,
  picks,
  keepId,
  canKeep,
  onKeep,
  onPick,
}: {
  id: string;
  sides: MergeSideWire[];
  fields: MergeField[];
  picks: MergePicks;
  keepId: string;
  canKeep: (c: ContactWire) => boolean;
  onKeep: (id: string) => void;
  onPick: (field: MergeField, value: string) => void;
}) {
  const contacts = sides.map((s) => s.contact);
  const keepable = contacts.filter(canKeep);
  const shown = fields.filter((f) => asked(contacts, f));
  const lists = listsText(sides, keepId);
  return (
    <div className="c-mg-phone">
      {keepable.length > 1 && (
        <fieldset className="c-mg-choice">
          <legend>Keep</legend>
          {keepable.map((c) => (
            <label key={c.summary.id}>
              <input
                type="radio"
                name={`${id}-keep`}
                checked={c.summary.id === keepId}
                onChange={() => {
                  onKeep(c.summary.id);
                }}
              />
              {nameOf(c)} · {c.bookName}
            </label>
          ))}
        </fieldset>
      )}
      {shown.map((f) => (
        <fieldset className="c-mg-choice" key={f}>
          <legend>{MERGE_FIELDS.find((x) => x.field === f)?.label ?? f}</legend>
          {contacts
            .filter((c) => valueOf(c, f) !== "")
            .map((c) => (
              <label key={c.summary.id}>
                <input
                  type="radio"
                  name={`${id}-${f}`}
                  checked={picks[f] === c.summary.id}
                  onChange={() => {
                    onPick(f, c.summary.id);
                  }}
                />
                {f === "photo" ? `Photo of ${nameOf(c)}` : valueOf(c, f)}
              </label>
            ))}
          {f === "note" && (
            <label>
              <input
                type="radio"
                name={`${id}-${f}`}
                checked={picks.note === "both"}
                onChange={() => {
                  onPick("note", "both");
                }}
              />
              Both
            </label>
          )}
        </fieldset>
      ))}
      <div className="c-mg-choice">
        <span className="c-mg-legend">Kept From All</span>
        <span>{resultText(sides, keepId, picks)}</span>
        {lists !== "" && <span>{lists}</span>}
      </div>
    </div>
  );
}
