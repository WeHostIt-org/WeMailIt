import { useCallback, useEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import {
  ApiError,
  type SaveAgain,
  type SaveAttachmentsProgressWire,
  type SaveAttachmentsWire,
  type SavedAttachmentWire,
} from "../api/types.ts";
import { useOnline } from "../shell/useOnline.ts";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import { fileSize } from "./format.ts";
import { useMailSource } from "./mailSourceContext.ts";
import type { Attachment } from "./model.ts";
import { DeskResult, SameNames, SaveList } from "./SaveAllAttachments.tsx";
import { safeFileName } from "./saveFile.ts";
import {
  listOf,
  messageOf,
  SAVE_ALL_MAX_FILES,
  savingText,
  sentence,
  zipBlocked,
} from "./saveAllText.ts";

/**
 * Save All for attachments (design/mockups/calendar-export-save-all.html, views 3 to 5):
 * on the web one `attachments.zip` made by the server; in the desktop app a folder the
 * person chooses, with each attachment saved into it as its own file. Shown only with two
 * or more listed attachments (D12). Only the message's id ever leaves the page: never a
 * name, a path or a list of files.
 *
 * Save All is never `disabled`: greyed (for a reason, or while it works) it is
 * `aria-disabled`, so it keeps focus and is read with its reason (view 3); presses are
 * ignored then.
 */

/** How long the desktop app's progress is waited for between two questions. */
const PROGRESS_EVERY_MS = 400;
/** The saving line is announced at most this often (and at the end, by the result). */
const ANNOUNCE_EVERY_MS = 3000;

type WebState =
  | { kind: "ready" }
  | { kind: "working" }
  | { kind: "done"; leftOut: string[] }
  | { kind: "tooLarge"; message: string }
  | { kind: "failed"; message: string };

type DeskState =
  | { kind: "ready" }
  | {
      kind: "saving";
      folder: string | null;
      files: SavedAttachmentWire[];
      stopping: boolean;
      /** The folder dialog is (or is about to be) open: no folder yet. */
      choosing: boolean;
      /** What the status line last announced (at most every few seconds). */
      announced: string;
    }
  | { kind: "result"; result: SaveAttachmentsWire }
  | { kind: "failed"; message: string };

const READY = { kind: "ready" } as const;

type Update<T> = T | ((current: T) => T);

/**
 * State that belongs to one message: another message starts from `READY`, and a late
 * answer for the message before changes nothing that is shown. (`MessageCard` is keyed by
 * the message, so one instance only ever shows one message.)
 */
function useMessageState<T extends { kind: string }>(
  messageId: string | undefined,
): [T | typeof READY, (next: Update<T | typeof READY>) => void] {
  const [held, setHeld] = useState<{ id: string | undefined; value: T | typeof READY }>({
    id: messageId,
    value: READY,
  });
  const value = held.id === messageId ? held.value : READY;
  const set = useCallback(
    (next: Update<T | typeof READY>) => {
      setHeld((h) => {
        const current = h.id === messageId ? h.value : READY;
        return { id: messageId, value: typeof next === "function" ? next(current) : next };
      });
    },
    [messageId],
  );
  return [value, set];
}

/** Whether the component is still shown (answers after it is gone are dropped). */
function useLive() {
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);
  return live;
}

/** Whether focus is lost (on the page itself) or inside `area`. */
function focusIsIn(area: RefObject<HTMLElement | null>[]): boolean {
  const active = document.activeElement;
  if (active === null || active === document.body) return true;
  return area.some((ref) => ref.current?.contains(active) === true);
}

/**
 * The Save All button and the line under the attachments; `MessageContent` places the
 * button in the attachments' heading, or full-width under them on a phone (D25).
 */
export function useSaveAllAttachments(
  messageId: string | undefined,
  attachments: Attachment[],
): { button: ReactNode; status: ReactNode } {
  const source = useMailSource();
  const by = source.saveAllAttachmentsBy;
  const able =
    by !== undefined && source.saveAllAttachments !== undefined && messageId !== undefined;
  const web = useWebSaveAll(able && by === "zip" ? messageId : undefined, attachments);
  const desk = useDeskSaveAll(able && by === "folder" ? messageId : undefined, attachments);
  if (attachments.length < 2) return { button: null, status: null };
  if (!able)
    return {
      button: (
        <InertButton label="Save All" className="btn btn-ghost">
          <Icon name="download" size="sm" />
          Save All
        </InertButton>
      ),
      status: null,
    };
  return by === "zip" ? web : desk;
}

function useWebSaveAll(
  messageId: string | undefined,
  attachments: Attachment[],
): { button: ReactNode; status: ReactNode } {
  const source = useMailSource();
  const online = useOnline();
  const [state, setState] = useMessageState<WebState>(messageId);
  const saveAll = useRef<HTMLButtonElement>(null);
  const tryAgain = useRef<HTMLButtonElement>(null);
  const live = useLive();
  useEffect(() => {
    if (state.kind === "failed") tryAgain.current?.focus();
  }, [state.kind]);

  const count = attachments.length;
  const working = state.kind === "working";
  // Greyed from the listed sizes, or after the server said the ZIP is too large for its
  // (administrator's) limit, which the page cannot know beforehand.
  const why =
    zipBlocked(
      attachments.map((a) => a.sizeBytes),
      online,
    ) ?? (state.kind === "tooLarge" ? state.message : null);
  const greyed = working || why !== null;

  const run = async () => {
    if (messageId === undefined || !source.saveAllAttachments || greyed) return;
    // Try Again goes away while it works: focus stays on Save All instead.
    if (document.activeElement === tryAgain.current) saveAll.current?.focus();
    setState({ kind: "working" });
    try {
      const outcome = await source.saveAllAttachments(messageId);
      if (!live.current) return;
      setState({ kind: "done", leftOut: outcome.kind === "downloaded" ? outcome.leftOut : [] });
    } catch (error) {
      if (!live.current) return;
      if (error instanceof ApiError && error.status === 413)
        setState({
          kind: "tooLarge",
          message: messageOf(
            error,
            "These attachments are larger together than one ZIP file holds. Download them one at a time above.",
          ),
        });
      else setState({ kind: "failed", message: messageOf(error, "Try again in a moment.") });
    }
  };

  if (messageId === undefined) return { button: null, status: null };
  const whyId = `save-all-why-${messageId}`;
  const button = (
    <button
      ref={saveAll}
      type="button"
      className="btn btn-ghost save-all"
      aria-label={working ? undefined : `Save All ${String(count)} Attachments As One ZIP File`}
      aria-busy={working}
      aria-disabled={greyed}
      aria-describedby={why ? whyId : undefined}
      onClick={() => {
        void run();
      }}
    >
      <Icon name={working ? "loader" : "download"} size="sm" className={working ? "spin" : ""} />
      {working ? "Preparing ZIP…" : "Save All"}
    </button>
  );

  let status: ReactNode = null;
  if (why)
    status = (
      <p
        className="help save-status"
        id={whyId}
        // Learned from the server's answer: said once, as it appears.
        role={state.kind === "tooLarge" ? "status" : undefined}
      >
        <Icon name={online ? "info" : "cloudOff"} size="sm" /> {why}
      </p>
    );
  else if (state.kind === "working")
    status = (
      <p className="help save-status" role="status">
        Putting {count} attachments in one ZIP file. Your browser saves it when it is ready.
      </p>
    );
  else if (state.kind === "done") {
    const names = attachments.map((a) => safeFileName(a.fileName));
    const missing = attachments.filter((a) => state.leftOut.includes(a.id));
    const kept = attachments.filter((a) => !state.leftOut.includes(a.id));
    const size = kept.reduce((sum, a) => sum + a.sizeBytes, 0);
    if (missing.length > 0) {
      const one = missing.length === 1;
      status = (
        <div className="callout warn save-status" role="status">
          <Icon name="alert" size="sm" />
          <p>
            <strong>
              attachments.zip downloaded with {kept.length} of {count} files.
            </strong>{" "}
            {listOf(missing.map((a) => safeFileName(a.fileName)))}{" "}
            {one
              ? "could not be read from the message and is not in it. Press its chip above to try it on its own."
              : "could not be read from the message and are not in it. Press their chips above to try them on their own."}
          </p>
        </div>
      );
    } else {
      status = (
        <div className="callout ok save-status" role="status">
          <Icon name="checkCircle" size="sm" />
          <div>
            <p>
              <strong>attachments.zip downloaded:</strong> {count} files, {fileSize(size)}.
            </p>
            <SameNames names={names} />
          </div>
        </div>
      );
    }
  } else if (state.kind === "failed")
    status = (
      <div className="callout bad save-status" role="alert">
        <Icon name="alert" size="sm" />
        <div>
          <p>
            <strong>The ZIP could not be prepared.</strong> {state.message} Nothing was downloaded.
          </p>
          <div className="acts-row">
            <button
              ref={tryAgain}
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                void run();
              }}
            >
              <Icon name="refresh" size="sm" />
              Try Again
            </button>
          </div>
        </div>
      </div>
    );
  return { button, status };
}

function useDeskSaveAll(
  messageId: string | undefined,
  attachments: Attachment[],
): { button: ReactNode; status: ReactNode } {
  const source = useMailSource();
  const [state, setState] = useMessageState<DeskState>(messageId);
  const live = useLive();
  const saveAll = useRef<HTMLButtonElement>(null);
  const area = useRef<HTMLDivElement>(null);
  const tryAgain = useRef<HTMLButtonElement>(null);
  /** This card's own call is running (its answer is the result). */
  const ownRun = useRef(false);
  /** The progress questions being asked; `stop` ends them. */
  const watching = useRef<{ stop: boolean } | null>(null);
  const lastAnnounce = useRef(0);
  /** A run just ended: focus moves to the result if it was in Save All or got lost. */
  const placeFocus = useRef(false);

  useEffect(() => {
    if (state.kind === "failed") tryAgain.current?.focus();
    if (state.kind !== "result" || !placeFocus.current) return;
    placeFocus.current = false;
    if (!focusIsIn([area, saveAll])) return;
    const first = area.current?.querySelector<HTMLButtonElement>("button");
    (first ?? saveAll.current)?.focus();
  }, [state.kind]);

  /** A progress answer while it runs: the bar and list follow; the line is held back. */
  const progressed = useCallback(
    (p: SaveAttachmentsProgressWire) => {
      const now = Date.now();
      const due = now - lastAnnounce.current >= ANNOUNCE_EVERY_MS;
      if (due) lastAnnounce.current = now;
      setState((s) => {
        if (s.kind !== "saving") return s;
        const folder = p.folder ?? s.folder;
        const choosing = p.folder === undefined && p.files.length === 0 ? s.choosing : false;
        return {
          ...s,
          folder,
          files: p.files,
          choosing,
          announced: due ? savingText(p.files, folder, s.stopping, choosing) : s.announced,
        };
      });
    },
    [setState],
  );

  /**
   * Asks for the app's progress, one question after the answer to the last (never two at
   * once). `own`: this card's call runs, and its answer ends the run; otherwise (a message
   * shown again while it saves) the end comes from the progress, with the result.
   */
  const watch = useCallback(
    (id: string, own: boolean) => {
      if (watching.current) watching.current.stop = true;
      const token = { stop: false };
      watching.current = token;
      const next = () => {
        if (!token.stop && live.current) window.setTimeout(step, PROGRESS_EVERY_MS);
      };
      const step = () => {
        if (token.stop || !live.current || !source.saveAllAttachmentsProgress) return;
        source
          .saveAllAttachmentsProgress(id)
          .then((p) => {
            if (token.stop || !live.current) return;
            if (p.running) progressed(p);
            else if (!own) {
              token.stop = true;
              const result = p.result;
              setState((s) =>
                s.kind === "saving" ? (result ? { kind: "result", result } : READY) : s,
              );
              placeFocus.current = true;
              return;
            }
            next();
          })
          .catch(next);
      };
      next();
      return token;
    },
    [live, progressed, setState, source],
  );

  useEffect(
    () => () => {
      if (watching.current) watching.current.stop = true;
    },
    [],
  );

  // A message shown again: its Save All may still run, or have ended while it was away.
  useEffect(() => {
    if (messageId === undefined || !source.saveAllAttachmentsProgress) return;
    let gone = false;
    source
      .saveAllAttachmentsProgress(messageId)
      .then((p) => {
        if (gone || !live.current || ownRun.current) return;
        if (p.running) {
          lastAnnounce.current = Date.now();
          const folder = p.folder ?? null;
          const choosing = p.folder === undefined && p.files.length === 0;
          setState((s) =>
            s.kind === "ready"
              ? {
                  kind: "saving",
                  folder,
                  files: p.files,
                  stopping: false,
                  choosing,
                  announced: savingText(p.files, folder, false, choosing),
                }
              : s,
          );
          watch(messageId, false);
        } else if (p.result) {
          const result = p.result;
          setState((s) => (s.kind === "ready" ? { kind: "result", result } : s));
        }
      })
      .catch(() => undefined);
    return () => {
      gone = true;
    };
  }, [messageId, source, live, setState, watch]);

  const saving = state.kind === "saving";
  const count = attachments.length;
  const tooMany = count > SAVE_ALL_MAX_FILES;

  const run = async (again?: SaveAgain) => {
    if (messageId === undefined || !source.saveAllAttachments || saving || tooMany) return;
    const before = state;
    // The button pressed (Try Again, Choose Another Folder…) goes away: focus stays on
    // Save All, which keeps it while busy.
    if (area.current?.contains(document.activeElement) === true) saveAll.current?.focus();
    // Try Again into the same folder opens no dialog.
    const choosing = again !== "same_folder";
    lastAnnounce.current = Date.now();
    setState({
      kind: "saving",
      folder: null,
      files: [],
      stopping: false,
      choosing,
      announced: savingText([], null, false, choosing),
    });
    ownRun.current = true;
    // The bar and the list follow the app's own progress while it saves.
    const token = watch(messageId, true);
    try {
      const outcome = await source.saveAllAttachments(messageId, again);
      if (!live.current || outcome.kind !== "saved") return;
      // Closing the folder dialog saves nothing and shows nothing (not an error).
      if (outcome.result.status === "cancelled")
        setState(before.kind === "result" ? before : READY);
      else setState({ kind: "result", result: outcome.result });
      placeFocus.current = true;
    } catch (error) {
      if (!live.current) return;
      setState({ kind: "failed", message: messageOf(error, "Try again in a moment.") });
    } finally {
      token.stop = true;
      ownRun.current = false;
    }
  };

  const stop = async () => {
    if (messageId === undefined || !source.stopSavingAttachments) return;
    if (state.kind === "saving" && state.stopping) return;
    lastAnnounce.current = Date.now();
    setState((s) =>
      s.kind === "saving"
        ? {
            ...s,
            stopping: true,
            announced: savingText(s.files, s.folder, true, s.choosing),
          }
        : s,
    );
    try {
      await source.stopSavingAttachments(messageId);
    } catch {
      // The run ends by itself; its answer says what was saved.
    }
  };

  if (messageId === undefined) return { button: null, status: null };
  const whyId = `save-all-why-${messageId}`;
  const button = (
    <button
      ref={saveAll}
      type="button"
      className="btn btn-ghost save-all"
      aria-label={saving ? undefined : `Save All ${String(count)} Attachments Into A Folder`}
      aria-busy={saving}
      aria-disabled={saving || tooMany}
      aria-describedby={tooMany ? whyId : undefined}
      onClick={() => {
        void run();
      }}
    >
      <Icon name={saving ? "loader" : "download"} size="sm" className={saving ? "spin" : ""} />
      {saving ? "Saving…" : "Save All…"}
    </button>
  );

  let status: ReactNode = null;
  if (tooMany)
    status = (
      <p className="help save-status" id={whyId}>
        <Icon name="info" size="sm" /> This message has {count} attachments, more than WeMailIt
        saves at once ({SAVE_ALL_MAX_FILES}). Save them one at a time above.
      </p>
    );
  else if (state.kind === "saving") {
    const files = state.files;
    const total = files.length || count;
    const done = files.filter((f) => f.state === "saved" || f.state === "failed").length;
    status = (
      <div className="save-status">
        {/* Shown as it changes; read out only every few seconds (below). */}
        <p className="help">
          <strong>{savingText(files, state.folder, state.stopping, state.choosing)}</strong>
        </p>
        <p className="visually-hidden" role="status">
          {state.announced}
        </p>
        {files.length > 0 && (
          <>
            <div
              className="save-progress"
              role="progressbar"
              aria-label="Saving attachments"
              aria-valuemin={0}
              aria-valuemax={total}
              aria-valuenow={done}
              aria-valuetext={`${String(done)} of ${String(total)} saved`}
            >
              <span style={{ width: `${String(Math.round((done / total) * 100))}%` }} />
            </div>
            <SaveList files={files} />
            <div className="acts-row">
              <button
                type="button"
                className="btn btn-secondary"
                aria-disabled={state.stopping}
                onClick={() => {
                  void stop();
                }}
              >
                <Icon name="x" size="sm" />
                Stop
              </button>
            </div>
          </>
        )}
      </div>
    );
  } else if (state.kind === "failed")
    status = (
      <div className="callout bad save-status" role="alert">
        <Icon name="alert" size="sm" />
        <div>
          <p>
            <strong>The attachments were not saved.</strong> {sentence(state.message)}
          </p>
          <div className="acts-row">
            <button
              ref={tryAgain}
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                void run();
              }}
            >
              <Icon name="refresh" size="sm" />
              Try Again
            </button>
          </div>
        </div>
      </div>
    );
  else if (state.kind === "result")
    status = (
      <DeskResult
        result={state.result}
        onAgain={(again) => {
          void run(again);
        }}
      />
    );
  return { button, status: status === null ? null : <div ref={area}>{status}</div> };
}
