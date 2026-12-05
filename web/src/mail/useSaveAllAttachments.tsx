import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import type { SaveAgain, SaveAttachmentsWire, SavedAttachmentWire } from "../api/types.ts";
import { useOnline } from "../shell/useOnline.ts";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import { fileSize } from "./format.ts";
import { useMailSource } from "./mailSourceContext.ts";
import type { Attachment } from "./model.ts";
import { DeskResult, SaveList } from "./SaveAllAttachments.tsx";
import { safeFileName } from "./saveFile.ts";
import { listOf, messageOf, SAVE_ALL_MAX_FILES, uniqueNames, zipBlocked } from "./saveAllText.ts";

/**
 * Save All for attachments (design/mockups/calendar-export-save-all.html, views 3 to 5):
 * on the web one `attachments.zip` made by the server; in the desktop app a folder the
 * person chooses, with each attachment saved into it as its own file. Shown only with two
 * or more listed attachments (D12). Only the message's id ever leaves the page: never a
 * name, a path or a list of files.
 */

/** How often the desktop app's progress is asked while it saves. */
const PROGRESS_EVERY_MS = 400;

type WebState =
  | { kind: "ready" }
  | { kind: "working" }
  | { kind: "done"; leftOut: string[] }
  | { kind: "failed"; message: string };

type DeskState =
  | { kind: "ready" }
  | { kind: "saving"; folder: string | null; files: SavedAttachmentWire[]; stopping: boolean }
  | { kind: "result"; result: SaveAttachmentsWire }
  | { kind: "failed"; message: string };

const READY = { kind: "ready" } as const;

type Update<T> = T | ((current: T) => T);

/**
 * State that belongs to one message: another message starts from `READY`, and a late
 * answer for the message before changes nothing that is shown.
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
  const tryAgain = useRef<HTMLButtonElement>(null);
  const live = useLive();
  useEffect(() => {
    if (state.kind === "failed") tryAgain.current?.focus();
  }, [state.kind]);

  const count = attachments.length;
  const working = state.kind === "working";
  const why = zipBlocked(
    attachments.map((a) => a.sizeBytes),
    online,
  );

  const run = async () => {
    if (messageId === undefined || !source.saveAllAttachments || working) return;
    setState({ kind: "working" });
    try {
      const outcome = await source.saveAllAttachments(messageId);
      if (!live.current) return;
      setState({ kind: "done", leftOut: outcome.kind === "downloaded" ? outcome.leftOut : [] });
    } catch (error) {
      if (!live.current) return;
      setState({ kind: "failed", message: messageOf(error, "Try again in a moment.") });
    }
  };

  if (messageId === undefined) return { button: null, status: null };
  const whyId = `save-all-why-${messageId}`;
  const button = (
    <button
      type="button"
      className="btn btn-ghost save-all"
      aria-label={working ? undefined : `Save All ${String(count)} Attachments As One ZIP File`}
      aria-busy={working}
      disabled={working || why !== null}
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
      <p className="help save-status" id={whyId}>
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
      const unique = uniqueNames(names);
      const renamed = unique.findIndex((u, i) => u !== names[i]);
      const first = names[renamed] ?? "";
      status = (
        <div className="callout ok save-status" role="status">
          <Icon name="checkCircle" size="sm" />
          <div>
            <p>
              <strong>attachments.zip downloaded:</strong> {count} files, {fileSize(size)}.
            </p>
            {renamed >= 0 && (
              <p>
                {names.filter((n) => n.toLowerCase() === first.toLowerCase()).length === 2
                  ? `Two attachments were both named ${first}; in the ZIP the second is `
                  : `Several attachments are named ${first}; in the ZIP the second is `}
                <strong>{unique[renamed]}</strong>.
              </p>
            )}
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
  const tryAgain = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (state.kind === "failed") tryAgain.current?.focus();
  }, [state.kind]);

  const saving = state.kind === "saving";
  const count = attachments.length;
  const tooMany = count > SAVE_ALL_MAX_FILES;

  const run = async (again?: SaveAgain) => {
    if (messageId === undefined || !source.saveAllAttachments || saving) return;
    const before = state;
    setState({ kind: "saving", folder: null, files: [], stopping: false });
    // The bar and the list follow the app's own progress while it saves.
    const poll = window.setInterval(() => {
      void source
        .saveAllAttachmentsProgress?.(messageId)
        .then((p) => {
          if (!live.current || !p.running) return;
          setState((s) =>
            s.kind === "saving" ? { ...s, folder: p.folder ?? s.folder, files: p.files } : s,
          );
        })
        .catch(() => undefined);
    }, PROGRESS_EVERY_MS);
    try {
      const outcome = await source.saveAllAttachments(messageId, again);
      if (!live.current || outcome.kind !== "saved") return;
      // Closing the folder dialog saves nothing and shows nothing (not an error).
      if (outcome.result.status === "cancelled")
        setState(before.kind === "result" ? before : READY);
      else setState({ kind: "result", result: outcome.result });
    } catch (error) {
      if (!live.current) return;
      setState({ kind: "failed", message: messageOf(error, "Try again in a moment.") });
    } finally {
      window.clearInterval(poll);
    }
  };

  const stop = async () => {
    if (messageId === undefined || !source.stopSavingAttachments) return;
    setState((s) => (s.kind === "saving" ? { ...s, stopping: true } : s));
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
      type="button"
      className="btn btn-ghost save-all"
      aria-label={saving ? undefined : `Save All ${String(count)} Attachments Into A Folder`}
      aria-busy={saving}
      disabled={saving || tooMany}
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
    const where = state.folder ? ` to ${state.folder}` : "";
    status = (
      <div className="save-status">
        <p className="help" role="status">
          <strong>
            {state.stopping
              ? "Stopping after the file being written…"
              : files.length === 0
                ? "Choose a folder for the attachments…"
                : `Saving ${String(Math.min(done + 1, total))} of ${String(total)}${where}…`}
          </strong>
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
                disabled={state.stopping}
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
            <strong>The attachments were not saved.</strong> {state.message}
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
  return { button, status };
}
