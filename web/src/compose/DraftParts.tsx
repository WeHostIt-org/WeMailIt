/**
 * The composer's parts for drafts saved on the server (design/mockups/drafts.html): the
 * draft indicator with its details, the notes a save leaves (no Drafts folder, the
 * mailbox full, a copy changed or removed elsewhere), the link line of a reopened reply
 * or forward, and the note after a draft was closed or discarded. Round two adds the
 * banner for a draft changed on another device and Compare Copies.
 */

import {
  type FocusEvent as ReactFocusEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";

import type { MailFolderWire } from "../api/types.ts";
import { clock } from "../mail/format.ts";
import { useMailSource } from "../mail/mailSourceContext.ts";
import type { Account } from "../mail/model.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { Sheet } from "../ui/Sheet.tsx";
import { type OtherCopy, useCompose } from "./composeApi.ts";
import { type Draft, savedToSentText } from "./composeState.ts";
import { changedLines, trap } from "./dialogTrap.ts";
import { ConfirmDialog } from "./Dialogs.tsx";
import { canHoldDrafts, hostOf } from "./draftRequest.ts";
import { toText } from "./editorModel.ts";
import { sizeLabel } from "./limits.ts";
import { previewText } from "./replyDefaults.ts";

type Shown =
  | { kind: "none" }
  | { kind: "saving" }
  | { kind: "saved" }
  | { kind: "failed" }
  | { kind: "full" }
  | { kind: "local"; why: "demo" | "offline" | "folder" };

function shownState(draft: Draft, savesDrafts: boolean, online: boolean): Shown {
  if (!savesDrafts) return { kind: "local", why: "demo" };
  if (!online) return { kind: "local", why: "offline" };
  if (draft.server.folderMissing) return { kind: "local", why: "folder" };
  if (draft.server.slow || draft.server.waitSeconds !== null) return { kind: "saving" };
  switch (draft.server.state) {
    case "saved":
      return { kind: "saved" };
    case "failed":
      return { kind: "failed" };
    case "full":
      return { kind: "full" };
    case "local":
      return { kind: "local", why: "folder" };
    case "idle":
      return { kind: "none" };
  }
}

/**
 * The draft indicator: Saving…, Saved To Drafts · time, Could Not Save (with Try Again),
 * Saved On This Device Only. Its details open on a click (a sheet on a phone). It is not
 * a live region: screen readers hear the composer's own announcements instead (Saved
 * To Drafts only after a failure cleared or on Ctrl+S, Could Not Save once).
 */
export function DraftIndicator({
  draft,
  account,
  online,
  phone,
  onTryAgain,
}: {
  draft: Draft;
  account: Account | undefined;
  online: boolean;
  phone: boolean;
  onTryAgain: () => void;
}) {
  const compose = useCompose();
  const id = useId();
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const pop = useRef<HTMLDivElement>(null);
  const shown = shownState(draft, compose.savesDrafts, online);
  const host = hostOf(account);
  const time = draft.server.savedAt ? clock(draft.server.savedAt) : null;

  useEffect(() => {
    if (!open || phone) return;
    pop.current?.querySelector<HTMLElement>("button")?.focus();
    const away = (e: PointerEvent) => {
      const t = e.target as Node | null;
      if (t && !pop.current?.contains(t) && !button.current?.contains(t)) setOpen(false);
    };
    document.addEventListener("pointerdown", away);
    return () => {
      document.removeEventListener("pointerdown", away);
    };
  }, [open, phone]);

  if (shown.kind === "none") return <span className="ind-wrap" />;

  const wait = draft.server.waitSeconds;
  const waitText = wait === null ? "" : `${String(wait)} ${wait === 1 ? "Second" : "Seconds"}`;
  const label =
    shown.kind === "saving"
      ? wait !== null
        ? `Saving In ${waitText}`
        : "Saving…"
      : shown.kind === "saved"
        ? `Saved To Drafts${time ? ` · ${time}` : ""}`
        : shown.kind === "failed"
          ? "Could Not Save"
          : shown.kind === "full"
            ? "Could Not Save: Mailbox Full"
            : "Saved On This Device Only";
  const icon =
    shown.kind === "saving"
      ? "loader"
      : shown.kind === "saved"
        ? "cloud"
        : shown.kind === "local"
          ? shown.why === "offline"
            ? "cloudOff"
            : "monitor"
          : "alert";
  const title =
    shown.kind === "saving"
      ? "Saving To Drafts…"
      : shown.kind === "saved"
        ? "Saved To Drafts"
        : shown.kind === "failed" || shown.kind === "full"
          ? "Could Not Save To Drafts"
          : "Saved On This Device Only";
  const failedAt = draft.server.failedAt ? ` (${clock(draft.server.failedAt)})` : "";
  const text =
    shown.kind === "saving"
      ? wait !== null
        ? `The server asked WeMailIt to wait ${waitText.toLowerCase()}. The draft is saved to Drafts on ${host} then, by itself. Your text is safe on this device.`
        : `Saving this draft to Drafts on ${host}.`
      : shown.kind === "saved"
        ? `In Drafts on ${host}, so you can finish it on any device. WeMailIt saves a few seconds after you stop typing, and when you close the message.`
        : shown.kind === "failed"
          ? `${draft.server.reason ?? `${host} did not answer.`}${failedAt} Your text is safe on this device. WeMailIt tries again by itself in 30 seconds, then every 2 minutes.`
          : shown.kind === "full"
            ? `${host} has no room for this draft. Your text and files are kept on this device. Make room on the server, then try again.`
            : shown.why === "demo"
              ? "There is no mail server here, so the draft stays in this browser tab until you send it, discard it or close the tab."
              : shown.why === "offline"
                ? "You are offline. The draft is kept on this device and goes to Drafts when the connection is back. Keep this page open."
                : `${host} has no folder marked for drafts. Until you create or choose one, the draft is kept on this device only.`;
  const bad = shown.kind === "failed" || shown.kind === "full";

  const details = (
    <>
      <p className="ind-text">{text}</p>
      {draft.server.big && shown.kind === "saved" && (
        <p className="ind-text">
          Drafts over 5 MB are saved at most every 2 minutes, and when you press Ctrl+S or close the
          message.
        </p>
      )}
      {shown.kind === "saved" && (
        <dl className="ind-facts">
          <div>
            <dt>Account</dt>
            <dd>{account?.address ?? ""}</dd>
          </div>
          <div>
            <dt>Folder</dt>
            <dd>{compose.folderName(draft.server.folderId) ?? "Drafts"}</dd>
          </div>
          {time && (
            <div>
              <dt>Last Saved</dt>
              <dd>{time}</dd>
            </div>
          )}
        </dl>
      )}
      <div className="ind-acts">
        {bad && (
          <button
            type="button"
            className="btn btn-primary btn-sm"
            onClick={() => {
              setOpen(false);
              onTryAgain();
            }}
          >
            Try Again
          </button>
        )}
        {shown.kind === "saved" && (
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={() => {
              setOpen(false);
              compose.openDraftsFolder(draft.accountId, draft.server.folderId);
            }}
          >
            Open Drafts Folder
          </button>
        )}
        <button
          type="button"
          className="btn btn-ghost btn-sm"
          onClick={() => {
            setOpen(false);
            button.current?.focus();
          }}
        >
          Close
        </button>
      </div>
    </>
  );

  return (
    <span className={phone ? "ind-wrap ind-wrap--phone" : "ind-wrap"}>
      <button
        ref={button}
        type="button"
        className={bad ? "draft-ind bad" : "draft-ind"}
        data-state={shown.kind}
        title="Draft Details"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open && !phone ? `${id}-pop` : undefined}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        <Icon name={icon} size="sm" className={shown.kind === "saving" ? "spin" : ""} />
        <span className="ind-label">{label}</span>
      </button>
      {bad && !phone && (
        <button type="button" className="btn btn-ghost btn-sm ind-retry" onClick={onTryAgain}>
          Try Again
        </button>
      )}
      {open && phone && (
        <Sheet
          title={title}
          returnFocusTo={button}
          onClose={() => {
            setOpen(false);
          }}
        >
          <div className="ind-sheet">{details}</div>
        </Sheet>
      )}
      {open && !phone && (
        <div
          ref={pop}
          id={`${id}-pop`}
          className="ind-pop"
          role="dialog"
          aria-label="Draft Details"
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              e.preventDefault();
              e.stopPropagation();
              setOpen(false);
              button.current?.focus();
            }
          }}
        >
          <strong className="ind-title">{title}</strong>
          {details}
        </div>
      )}
    </span>
  );
}

/** What the composer announces to screen readers about saving (see `DraftIndicator`). */
export function DraftAnnouncer({ draft }: { draft: Draft }) {
  const said = draft.server.announce;
  return (
    // A live region without the status role: the composer's own notes keep that role.
    <span className="visually-hidden draft-announce" aria-live="polite" aria-atomic="true">
      {said ? <span key={said.n}>{said.text}</span> : null}
    </span>
  );
}

/**
 * No Drafts folder (`409 drafts_folder_missing`): Create Drafts Folder, or Choose A
 * Folder of the account (not Inbox, Sent, Trash, Junk or Archive). Nothing is made
 * without being asked.
 */
export function FolderMissingNote({ draft, host }: { draft: Draft; host: string }) {
  const compose = useCompose();
  const id = useId();
  const [choosing, setChoosing] = useState<MailFolderWire[] | null>(null);
  const [chosen, setChosen] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = (work: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    work().then(
      () => {
        setBusy(false);
      },
      (err: unknown) => {
        setBusy(false);
        setError(err instanceof Error ? err.message : String(err));
      },
    );
  };
  return (
    <div className="callout warn" role="region" aria-labelledby={`${id}-t`}>
      <Icon name="folder" />
      <div>
        <strong id={`${id}-t`}>No Drafts Folder</strong>
        <p>
          {host} has no folder marked for drafts. WeMailIt can make one called Drafts, or use a
          folder you choose. Until then, drafts are kept on this device only.
        </p>
        {choosing ? (
          <div className="dialog-field">
            <label htmlFor={`${id}-f`}>Folder For Drafts</label>
            <select
              id={`${id}-f`}
              value={chosen}
              onChange={(e) => {
                setChosen(e.target.value);
              }}
            >
              <option value="">Choose A Folder</option>
              {choosing.map((f) => (
                <option key={f.id} value={f.id}>
                  {f.name}
                </option>
              ))}
            </select>
          </div>
        ) : null}
        {error && (
          <p className="error" role="alert">
            {error}
          </p>
        )}
        <div className="acts">
          {choosing ? (
            <>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                disabled={busy || chosen === ""}
                onClick={() => {
                  run(() =>
                    compose.setDraftsFolder(draft.accountId, {
                      action: "choose",
                      folderId: chosen,
                    }),
                  );
                }}
              >
                Use This Folder
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                disabled={busy}
                onClick={() => {
                  setChoosing(null);
                }}
              >
                Cancel
              </button>
            </>
          ) : (
            <>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                disabled={busy}
                onClick={() => {
                  run(() => compose.setDraftsFolder(draft.accountId, { action: "create" }));
                }}
              >
                Create Drafts Folder
              </button>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                disabled={busy || !compose.client}
                onClick={() => {
                  const client = compose.client;
                  if (!client) return;
                  run(async () => {
                    const folders = await client.folders(draft.accountId);
                    setChoosing(folders.filter((f) => f.selectable && canHoldDrafts(f.role)));
                  });
                }}
              >
                Choose A Folder
              </button>
            </>
          )}
        </div>
      </div>
    </div>
  );
}

/** The mailbox is full: nothing was saved there; the text stays here. */
export function MailboxFullNote({
  host,
  bytes,
  onTryAgain,
}: {
  host: string;
  bytes: number;
  onTryAgain: () => void;
}) {
  return (
    <div className="callout bad" role="status">
      <Icon name="alert" />
      <div>
        <strong>Could Not Save: Your Mailbox Is Full</strong>
        <p>
          {host} has no room for this draft ({sizeLabel(bytes)}). Your text and files are kept on
          this device. Make room on the server, then try again.
        </p>
        <div className="acts">
          <button type="button" className="btn btn-secondary btn-sm" onClick={onTryAgain}>
            Try Again
          </button>
        </div>
      </div>
    </div>
  );
}

/** What a save found elsewhere: round one keeps both copies and says so. */
export function ElsewhereNote({
  note,
  onOpenOther,
  onDismiss,
}: {
  note: "newer" | "removed";
  /** Shows the other copy in Drafts; null when the server did not name it. */
  onOpenOther: (() => void) | null;
  onDismiss: () => void;
}) {
  return (
    <div className="callout has-close" role="status">
      <Icon name="info" />
      <div>
        {note === "newer" ? (
          <>
            <strong>A Newer Copy Was Found</strong>
            <p>
              This draft was also changed somewhere else (another tab, browser or device). Nothing
              was overwritten: both copies are in Drafts, and this one is saved as a separate draft.
            </p>
            {onOpenOther && (
              <div className="acts">
                <button type="button" className="btn btn-secondary btn-sm" onClick={onOpenOther}>
                  Open The Other Copy
                </button>
              </div>
            )}
          </>
        ) : (
          <>
            <strong>Removed From Drafts Elsewhere</strong>
            <p>
              The saved copy was sent or discarded somewhere else. This text is saved to Drafts as a
              new draft.
            </p>
          </>
        )}
      </div>
      <button
        type="button"
        className="icon-btn"
        aria-label="Dismiss Note"
        title="Dismiss"
        onClick={onDismiss}
      >
        <Icon name="x" size="sm" />
      </button>
    </div>
  );
}

/** Which choice is running in the banner or Compare Copies. */
export type CopyChoice = "mine" | "other" | null;

/**
 * The choices while one runs: greyed and doing nothing, but still focusable
 * (`aria-disabled`, never `disabled`), so the focus stays on the button pressed and Tab
 * and Escape keep working in the dialog.
 */
function whileBusy(busy: boolean): { "aria-disabled"?: true } {
  return busy ? { "aria-disabled": true } : {};
}

/**
 * Round two (drafts.html, view 8): a save found the draft changed elsewhere. Both copies
 * are in Drafts already (this one as a separate draft), so Keep Both only closes the
 * banner; Keep My Copy and Use The Other Copy move the copy not kept to Trash.
 */
export function ChangedElsewhereBanner({
  choosing,
  error,
  compareRef,
  onKeepBoth,
  onKeepMine,
  onUseOther,
  onCompare,
}: {
  choosing: CopyChoice;
  /** Why the last choice moved nothing. */
  error: string | null;
  /** Compare Copies (the focus comes back to it after Not Now). */
  compareRef: RefObject<HTMLButtonElement | null>;
  onKeepBoth: () => void;
  onKeepMine: () => void;
  onUseOther: () => void;
  onCompare: () => void;
}) {
  const busy = choosing !== null;
  return (
    <div className="callout warn changed-elsewhere">
      <Icon name="alert" />
      <div>
        <div role="alert">
          <strong>This Draft Changed On Another Device</strong>
          <p>
            A newer copy was saved somewhere else (another tab, browser or device). Nothing has been
            overwritten: your copy here is saved as a separate draft.
          </p>
        </div>
        {error !== null && (
          <p className="error" role="alert">
            {error}
          </p>
        )}
        <p className="visually-hidden" role="status">
          {choosing === "mine"
            ? "Keeping your copy…"
            : choosing === "other"
              ? "Opening the other copy…"
              : ""}
        </p>
        <div className="acts">
          <button
            type="button"
            className="btn btn-primary"
            {...whileBusy(busy)}
            onClick={busy ? undefined : onKeepBoth}
          >
            Keep Both
          </button>
          <button
            type="button"
            className="btn btn-secondary"
            {...whileBusy(busy)}
            onClick={busy ? undefined : onKeepMine}
          >
            {choosing === "mine" ? "Keeping…" : "Keep My Copy"}
          </button>
          <button
            type="button"
            className="btn btn-secondary"
            {...whileBusy(busy)}
            onClick={busy ? undefined : onUseOther}
          >
            {choosing === "other" ? "Opening…" : "Use The Other Copy"}
          </button>
          <button
            type="button"
            className="link-btn"
            ref={compareRef}
            {...whileBusy(busy)}
            onClick={busy ? undefined : onCompare}
          >
            Compare Copies
          </button>
        </div>
      </div>
    </div>
  );
}

/** Compare Copies: what the other copy is, as read for the dialog. */
export type CompareState =
  | { status: "loading"; again: boolean }
  | { status: "ready"; other: OtherCopy; again: boolean }
  | { status: "error"; message: string; again: boolean };

interface CopyFacts {
  subject: string;
  to: string[];
  cc: string[];
  files: string[];
  lines: string[];
}

function copyFacts(draft: Draft): CopyFacts {
  const who = (list: Draft["to"]) => list.map((r) => r.name?.trim() || r.address);
  return {
    subject: draft.subject.trim() || "(No Subject)",
    to: who(draft.to),
    cc: who(draft.cc),
    files: [
      ...draft.files.map((f) => f.file.name),
      ...draft.server.files.filter((f) => f.origin !== "local").map((f) => f.name),
    ],
    lines: toText(draft.body)
      .split("\n")
      .map((l) => l.trim())
      .filter((l) => l !== ""),
  };
}

/** A value only one copy has: marked, and said to screen readers (never colour alone). */
function Only({ children }: { children: string }) {
  return (
    <ins>
      <span className="visually-hidden">Only in this copy: </span>
      {children}
    </ins>
  );
}

function FactList({ values, others }: { values: string[]; others: string[] }) {
  if (values.length === 0) return <>None</>;
  const seen = new Set(others.map((v) => v.toLowerCase()));
  return (
    <>
      {values.map((v, i) => (
        <span key={`${v}-${String(i)}`}>
          {i > 0 && ", "}
          {seen.has(v.toLowerCase()) ? v : <Only>{v}</Only>}
        </span>
      ))}
    </>
  );
}

function CopyColumn({
  title,
  when,
  facts,
  others,
  lines,
  from,
  shared,
  otherLines,
}: {
  title: string;
  when: string;
  facts: CopyFacts;
  others: CopyFacts;
  lines: string[];
  from: number;
  /** The last line both copies have before `from` (see `changedLines`). */
  shared: string | null;
  otherLines: string[];
}) {
  const id = useId();
  const otherSet = new Set(otherLines);
  return (
    <section className="ver" aria-labelledby={`${id}-h`}>
      <h4 id={`${id}-h`}>{title}</h4>
      <p className="when">{when}</p>
      <dl>
        {facts.subject !== others.subject && (
          <>
            <dt>Subject</dt>
            <dd>
              <Only>{facts.subject}</Only>
            </dd>
          </>
        )}
        <dt>To</dt>
        <dd>
          <FactList values={facts.to} others={others.to} />
        </dd>
        <dt>Cc</dt>
        <dd>
          <FactList values={facts.cc} others={others.cc} />
        </dd>
        <dt>Files</dt>
        <dd>
          <FactList values={facts.files} others={others.files} />
        </dd>
        <dt>Text</dt>
        <dd>
          {lines.length === 0 && shared !== null ? (
            // Its text ends where the other copy's goes on: the last line both have.
            <span className="ver-line">… {shared}</span>
          ) : lines.length === 0 ? (
            "None"
          ) : (
            <>
              {from > 0 && "… "}
              {lines.map((l, i) => (
                <span key={`${String(i)}-${l}`} className="ver-line">
                  {otherSet.has(l) ? l : <Only>{l}</Only>}
                </span>
              ))}
            </>
          )}
        </dd>
      </dl>
    </section>
  );
}

/**
 * Compare Copies (drafts.html, view 8): both copies side by side (recipients, files, the
 * first changed lines), with the same choices as the banner. A sheet on a phone.
 */
export function CompareCopiesDialog({
  draft,
  state,
  choosing,
  error,
  sheet,
  focusTitle,
  onKeepBoth,
  onKeepMine,
  onUseOther,
  onCancel,
}: {
  draft: Draft;
  state: CompareState;
  choosing: CopyChoice;
  error: string | null;
  sheet: boolean;
  /**
   * Bumped to put the focus on the title again (the copies changed again: read from the
   * top, with the button pressed perhaps not there any more).
   */
  focusTitle: number;
  onKeepBoth: () => void;
  onKeepMine: () => void;
  onUseOther: () => void;
  onCancel: () => void;
}) {
  const id = useId();
  const title = useRef<HTMLHeadingElement>(null);
  const textRef = useRef<HTMLParagraphElement>(null);
  // On opening (a sheet focuses its own title then) and when asked again.
  const opened = useRef(false);
  useEffect(() => {
    const first = !opened.current;
    opened.current = true;
    if (!sheet) title.current?.focus();
    else if (!first)
      textRef.current?.closest(".sheet")?.querySelector<HTMLElement>(".sheet-title")?.focus();
  }, [sheet, focusTitle]);
  const busy = choosing !== null;
  const subject = draft.subject.trim() || "(No Subject)";
  const text = `Both copies of “${subject}” are shown below. The copy you do not keep goes to Trash, with its files.`;
  const mine = copyFacts(draft);
  let body: ReactNode;
  if (state.status === "loading")
    body = (
      <p className="compare-wait" role="status">
        Reading the other copy…
      </p>
    );
  else if (state.status === "error")
    body = (
      <p className="error" role="alert">
        The other copy could not be read: {state.message}
      </p>
    );
  else {
    const other = copyFacts(state.other.draft);
    const lines = changedLines(mine.lines, other.lines);
    body = (
      <div className="versions">
        <CopyColumn
          title="This Copy"
          when={
            draft.server.savedAt ? `Saved here at ${clock(draft.server.savedAt)}` : "Saved here"
          }
          facts={mine}
          others={other}
          lines={lines.mine}
          from={lines.from}
          shared={lines.shared}
          otherLines={lines.other}
        />
        <CopyColumn
          title="The Other Copy"
          when={
            state.other.savedAt
              ? `Saved on another device at ${clock(state.other.savedAt)}`
              : "Saved on another device"
          }
          facts={other}
          others={mine}
          lines={lines.other}
          from={lines.from}
          shared={lines.shared}
          otherLines={lines.mine}
        />
      </div>
    );
  }
  const notes = (
    <>
      {state.again && (
        <div className="callout warn" role="alert">
          <Icon name="alert" />
          <div>
            <strong>The Other Copy Changed Again</strong>
            <p>
              It was saved again while you were choosing, so nothing was moved. Both copies are
              shown as they are now.
            </p>
          </div>
        </div>
      )}
      {error !== null && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <p className="visually-hidden" role="status">
        {choosing === "mine"
          ? "Keeping your copy…"
          : choosing === "other"
            ? "Opening the other copy…"
            : ""}
      </p>
    </>
  );
  const buttons = (
    <>
      <button
        type="button"
        className="btn btn-secondary"
        disabled={!busy && state.status !== "ready"}
        {...whileBusy(busy)}
        onClick={busy ? undefined : onUseOther}
      >
        {choosing === "other" ? "Opening…" : "Use The Other Copy"}
      </button>
      <button
        type="button"
        className="btn btn-secondary"
        {...whileBusy(busy)}
        onClick={busy ? undefined : onKeepMine}
      >
        {choosing === "mine" ? "Keeping…" : "Keep My Copy"}
      </button>
      <span className="spacer" />
      <button
        type="button"
        className="btn btn-ghost"
        {...whileBusy(busy)}
        onClick={busy ? undefined : onCancel}
      >
        Not Now
      </button>
      <button
        type="button"
        className="btn btn-primary"
        {...whileBusy(busy)}
        onClick={busy ? undefined : onKeepBoth}
      >
        Keep Both
      </button>
    </>
  );
  if (sheet)
    return (
      <Sheet
        title="Which Copy Do You Want To Keep?"
        full
        initialFocus="title"
        describedBy={`${id}-d`}
        onClose={onCancel}
        className="sheet--compare"
      >
        <p className="sheet-text" id={`${id}-d`} ref={textRef}>
          {text}
        </p>
        {notes}
        {body}
        <div className="sheet-acts">{buttons}</div>
      </Sheet>
    );
  return (
    <div className="cmp-scrim">
      <div
        className="dialog compare-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-t`}
        aria-describedby={`${id}-d`}
        onKeyDown={(e) => {
          trap(e, onCancel);
        }}
      >
        <h3 id={`${id}-t`} ref={title} tabIndex={-1}>
          Which Copy Do You Want To Keep?
        </h3>
        <p id={`${id}-d`}>{text}</p>
        {notes}
        {body}
        <div className="acts">{buttons}</div>
      </div>
    </div>
  );
}

/**
 * The original a reopened reply or forward belongs to (drafts.html, view 5), with Open
 * Original while it is in the account.
 */
export function LinkLine({ draft, onOpenOriginal }: { draft: Draft; onOpenOriginal: () => void }) {
  const link = draft.opened?.link;
  if (!link) return null;
  const to = draft.to[0];
  const name = to ? (to.name ?? to.address) : "";
  const subject = draft.subject.replace(/^\s*((re|fwd?|aw|wg)\s*:\s*)+/i, "").trim();
  const gone = link.messageId === null || draft.server.linkDropped;
  const reply = link.kind === "reply";
  return (
    <div className="link-row" role="note">
      <Icon name={reply ? "reply" : "forward"} size="sm" />
      <span>
        {reply ? (
          <>
            Reply To <b>{name || "The Sender"}</b>
          </>
        ) : (
          <>Forwarding A Message</>
        )}
        {gone ? (
          <>
            {" · "}The original is no longer in this account.
            {reply
              ? ` The reply still joins the same conversation${name ? ` for ${name}` : ""}, and the quoted text is kept in the draft.`
              : " The forwarded text is kept in the draft."}
          </>
        ) : subject ? (
          <> · “{subject}”</>
        ) : null}
      </span>
      {!gone && (
        <button type="button" className="link-btn" onClick={onOpenOriginal}>
          Open Original
        </button>
      )}
    </div>
  );
}

/**
 * Open Original: the message a reopened reply or forward belongs to, to read beside the
 * draft. Shown as text, the way the quote shows it.
 */
export function OriginalDialog({
  messageId,
  phone,
  onClose,
}: {
  messageId: string;
  phone: boolean;
  onClose: () => void;
}) {
  const source = useMailSource();
  const [state, setState] = useState<
    { kind: "loading" } | { kind: "ready"; text: string } | { kind: "error"; message: string }
  >({ kind: "loading" });
  useEffect(() => {
    let live = true;
    source.getBody(messageId).then(
      (body) => {
        if (live) setState({ kind: "ready", text: previewText(body) });
      },
      (err: unknown) => {
        if (live)
          setState({ kind: "error", message: err instanceof Error ? err.message : String(err) });
      },
    );
    return () => {
      live = false;
    };
  }, [source, messageId]);
  return (
    <ConfirmDialog
      sheet={phone}
      title="Original Message"
      text={
        state.kind === "loading" ? (
          "Loading the original…"
        ) : state.kind === "error" ? (
          `The original could not be loaded: ${state.message}`
        ) : (
          <span className="orig-lines">
            {state.text.split("\n").map((line, i) => (
              <span key={i} className="orig-line">
                {line === "" ? " " : line}
              </span>
            ))}
          </span>
        )
      }
      onCancel={onClose}
    >
      <button type="button" className="btn btn-primary" data-autofocus onClick={onClose}>
        Close
      </button>
    </ConfirmDialog>
  );
}

/**
 * Closing the window or signing out while messages are being written: they are saved
 * first ("Saving Drafts…"); only when that fails does it ask.
 */
export function MailLeaveDialog({
  state,
  onKeep,
  onLeave,
}: {
  state: { phase: "saving" } | { phase: "failed"; subjects: string[]; anyway: string };
  onKeep: () => void;
  onLeave: () => void;
}) {
  const id = useId();
  if (state.phase === "saving")
    return (
      <Modal titleId={`${id}-t`} onClose={onKeep}>
        <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
          Saving Drafts…
        </h2>
        <p className="dlg-text" role="status">
          The messages you are writing are being saved to Drafts first.
        </p>
        <div className="acts">
          <button type="button" className="btn btn-secondary" onClick={onKeep}>
            Keep Writing
          </button>
        </div>
      </Modal>
    );
  const many = state.subjects.length > 1;
  return (
    <Modal titleId={`${id}-t`} onClose={onKeep} role="alertdialog">
      <h2 className="dlg-title" id={`${id}-t`} tabIndex={-1}>
        {many ? "Drafts Not Saved" : "Draft Not Saved"}
      </h2>
      <p className="dlg-text">
        {many ? "These messages" : "This message"} could not be saved to Drafts:{" "}
        {state.subjects.map((s, i) => (
          <span key={i}>
            {i > 0 ? ", " : ""}
            <b>“{s}”</b>
          </span>
        ))}
        . If you leave now, the changes since the last save are lost.
      </p>
      <div className="acts">
        <button type="button" className="btn btn-secondary" data-autofocus onClick={onKeep}>
          Keep Writing
        </button>
        <button type="button" className="btn btn-danger" onClick={onLeave}>
          {state.anyway}
        </button>
      </div>
    </Modal>
  );
}

/**
 * The note after Save Draft on close, a discard and its Undo. Inside a composer
 * (`draftKey`) it shows only what was chosen there (Keep My Copy, Use The Other Copy),
 * which the reading pane shows instead once that composer is closed.
 */
export function DraftToastView({ draftKey }: { draftKey?: string } = {}) {
  const compose = useCompose();
  const toast = compose.draftToast;
  if (!toast) return null;
  const owner = "key" in toast ? toast.key : undefined;
  const here =
    owner !== undefined
      ? draftKey === undefined
        ? !compose.drafts.has(owner)
        : draftKey === owner
      : draftKey === undefined;
  if (!here) return null;
  // Kept while the pointer or the focus is on it, so Undo never goes away under a hand.
  const n = toast.n;
  const hold = {
    onPointerEnter: () => {
      compose.holdDraftToast(n);
    },
    onPointerLeave: (e: ReactPointerEvent<HTMLDivElement>) => {
      if (!e.currentTarget.contains(document.activeElement)) compose.holdDraftToast(null);
    },
    onFocus: () => {
      compose.holdDraftToast(n);
    },
    onBlur: (e: ReactFocusEvent<HTMLDivElement>) => {
      const next = e.relatedTarget;
      if (!(next instanceof Node && e.currentTarget.contains(next))) compose.holdDraftToast(null);
    },
  };
  const close = (
    <button
      type="button"
      className="icon-btn close"
      aria-label="Dismiss"
      title="Dismiss"
      onClick={compose.dismissDraftToast}
    >
      <Icon name="x" size="sm" />
    </button>
  );
  switch (toast.kind) {
    case "saved":
      return (
        <div className="toast" role="status" {...hold}>
          <Icon name="checkCircle" />
          <div>
            <strong>Saved To Drafts: “{toast.subject.trim() || "(No Subject)"}”.</strong>
            <div className="acts">
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() => {
                  compose.openDraftsFolder(toast.accountId, toast.folderId);
                }}
              >
                Open Drafts
              </button>
            </div>
          </div>
          {close}
        </div>
      );
    case "kept":
      return (
        <div className="toast" role="status" {...hold}>
          <Icon name="cloudOff" />
          <div>
            <strong>Saved On This Device.</strong>
            <p>It goes to Drafts when you are back online. Keep this page open.</p>
          </div>
          {close}
        </div>
      );
    case "discarded":
      return (
        <div className="toast" role="status" {...hold}>
          <Icon name="trash" />
          <div>
            <strong>Draft Discarded.</strong>
            <p>It was not saved on the server.</p>
            <div className="acts">
              <button type="button" className="btn btn-ghost btn-sm" onClick={toast.undo}>
                Undo
              </button>
            </div>
          </div>
          {close}
        </div>
      );
    case "trashed":
      return (
        <div className="toast" role="status" {...hold}>
          <Icon name="trash" />
          <div>
            <strong>Draft Moved To Trash.</strong>
            {toast.undo && (
              <div className="acts">
                <button type="button" className="btn btn-ghost btn-sm" onClick={toast.undo}>
                  Undo
                </button>
              </div>
            )}
          </div>
          {close}
        </div>
      );
    case "restored":
      return (
        <div className="toast" role="status" {...hold}>
          <Icon name="checkCircle" />
          <div>
            <strong>Draft Moved Back To Drafts</strong>
          </div>
          {close}
        </div>
      );
    case "failed":
      return (
        <div className="toast warn" role="alert" {...hold}>
          <Icon name="alert" />
          <div>
            <p>{toast.text}</p>
          </div>
          {close}
        </div>
      );
    // Round two: the words are the live region, the buttons stay outside it.
    case "chosen":
      return (
        <div className="toast" {...hold}>
          <Icon name="checkCircle" />
          <div>
            <div role="status">
              <strong>
                {toast.keep === "mine"
                  ? toast.inTrash
                    ? "Your Copy Is Kept. The Other Copy Was Moved To Trash."
                    : "Your Copy Is Kept."
                  : toast.inTrash
                    ? "The Other Copy Is Open Here Now. Yours Was Moved To Trash."
                    : "The Other Copy Is Open Here Now."}
              </strong>
              {!toast.inTrash ? (
                <p>The copy not kept was no longer in Drafts, so nothing was moved to Trash.</p>
              ) : (
                !toast.undo && <p>It can be moved back from Trash.</p>
              )}
            </div>
            {toast.undo && (
              <div className="acts">
                <button type="button" className="btn btn-ghost btn-sm" onClick={toast.undo}>
                  Undo
                </button>
              </div>
            )}
          </div>
          {close}
        </div>
      );
    case "laterDone":
      return (
        <div className="toast" {...hold}>
          <Icon name="clock" />
          <div>
            <div role="status">
              <strong>{toast.text}</strong>
            </div>
          </div>
          {close}
        </div>
      );
    case "scheduled":
      return (
        <div className="toast" {...hold}>
          <Icon name="clock" />
          <div>
            <div role="status">
              <strong>Scheduled For {toast.when}.</strong>
              <p>It waits in Scheduled until then.</p>
            </div>
            <div className="acts">
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() => {
                  compose.dismissDraftToast();
                  toast.undo();
                }}
              >
                Undo
              </button>
            </div>
          </div>
          {close}
        </div>
      );
    case "keptBoth":
      return (
        <div className="toast" role="status" {...hold}>
          <Icon name="checkCircle" />
          <div>
            <strong>Both Copies Are In Drafts.</strong>
            <p>This one is now a separate draft.</p>
          </div>
          {close}
        </div>
      );
    case "savedToSent":
      return (
        <div className="toast" {...hold}>
          <Icon name="checkCircle" />
          <div>
            <div role="status">
              <strong>Saved To Sent.</strong>
              <p>{savedToSentText(toast.draft)}</p>
            </div>
            <div className="acts">
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() => {
                  compose.dismissDraftToast();
                  compose.openSentFolder(toast.accountId);
                }}
              >
                Open Sent
              </button>
            </div>
          </div>
          {close}
        </div>
      );
  }
}
