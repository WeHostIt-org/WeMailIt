/**
 * Saves the open drafts to the server (drafts round one): when each save is due
 * (`draftTiming.ts`), one save at a time per draft (a change made during a save waits for
 * it), never while the draft is being sent, and what each answer means for the draft.
 *
 * Saves are kept per draft (`Draft.uid`), not per composer slot: an answer is applied only
 * to the draft that sent it, never to another draft that took over the slot meanwhile.
 *
 * The text stays in the composer's memory the whole time (never in storage); a failed
 * save loses nothing. Nothing of a draft is logged.
 */

import type { DraftSavedWire, MailClient, SaveDraftResult } from "../api/types.ts";
import type { Account } from "../mail/model.ts";
import {
  type Draft,
  type DraftKey,
  type DraftServer,
  hasContent,
  type SavedFile,
  unsaved,
} from "./composeState.ts";
import {
  FilesMissingError,
  missingFiles,
  missingFilesText,
  PicturesMissingError,
  savedFiles,
  splitSaved,
  savePlan,
  type SavePlan,
  unmatchedFiles,
  withManual,
} from "./draftRequest.ts";
import {
  BIG_DRAFT_BYTES,
  busyWait,
  nextSaveAt,
  promptSaveAt,
  SLOW_SAVE_MS,
} from "./draftTiming.ts";

export interface SaverHost {
  client: () => MailClient | null;
  draft: (key: DraftKey) => Draft | undefined;
  keys: () => DraftKey[];
  account: (accountId: string) => Account | undefined;
  update: (key: DraftKey, change: (draft: Draft) => Draft) => void;
  online: () => boolean;
  now: () => number;
  /** Save Draft on close worked: the composer can close. */
  savedForClose: (key: DraftKey, draft: Draft) => void;
}

interface Run {
  timer: ReturnType<typeof setTimeout> | null;
  dueAt: number | null;
  inFlight: Promise<void> | null;
  dirtySince: number | null;
  lastSaveAt: number | null;
  failures: number;
  failedAt: number | null;
  waitUntil: number | null;
  /** A save asked for at once (Ctrl+S, close, From, Try Again, the page hidden). */
  prompt: boolean;
  /** Say "Saved To Drafts" when it worked (Ctrl+S). */
  announce: boolean;
  /** Close the composer when it worked (Save Draft on close). */
  closing: boolean;
  /** The saved copy, a kept file or the link was gone and the save was made again. */
  retried: boolean;
  /** A save on close was told to wait (`429`) and waits once before it says so. */
  busyWaited: boolean;
}

const IDLE_HOST: SaverHost = {
  client: () => null,
  draft: () => undefined,
  keys: () => [],
  account: () => undefined,
  update: () => undefined,
  online: () => false,
  now: () => Date.now(),
  savedForClose: () => undefined,
};

const COULD_NOT_SAVE = "Could Not Save";
const SAVED = "Saved To Drafts";
/**
 * A save the person asked for that is told to wait at most this long (a large draft's
 * manual save gets about 10 seconds) waits once and says so; longer, on close, it says the
 * draft is saved later by itself.
 */
export const CLOSE_WAIT_MS = 15_000;

/** What a save found elsewhere, as the composer's note says it. */
function noteOf(note: DraftSavedWire["note"]): "newer" | "removed" | null {
  if (note === "removed_elsewhere") return "removed";
  return note === "newer_copy_elsewhere" ? "newer" : null;
}

/**
 * A refused kept file or picture (`keptAttachments[i]`, `keptPictures[i]`, or the
 * `kept_file_missing` code).
 */
/**
 * The picture a refused field names (`pictures[i]` or `keptPictures[i]` of the request),
 * as the person knows it: its description, else its file name. null for other fields.
 */
export function pictureNamed(
  field: string,
  plan: Pick<SavePlan, "request">,
  draft: Pick<Draft, "pictures" | "server">,
): string | null {
  const m = /^(?:draft\.)?(keptPictures|pictures)\[(\d+)\]/.exec(field);
  if (!m) return null;
  const at = Number(m[2]);
  const id =
    m[1] === "pictures"
      ? plan.request.pictures?.[at]?.contentId
      : draft.server.pictures.find((s) => s.index === (plan.request.keptPictures ?? [])[at]?.index)
          ?.id;
  const p = draft.pictures.find((x) => x.id === id);
  return p ? `The picture ${p.name}` : "A picture in the text";
}

function keptProblem(f: { field: string; code: string }): boolean {
  return (
    f.field.startsWith("keptAttachments") ||
    f.field.startsWith("keptPictures") ||
    f.code === "kept_file_missing"
  );
}

export class DraftSaver {
  /** By `Draft.uid`. */
  private readonly runs = new Map<string, Run>();

  private host: SaverHost;

  /** Without a host it does nothing until `connect` (React makes it before its effects). */
  constructor(host: SaverHost = IDLE_HOST) {
    this.host = host;
  }

  /** Where the drafts are read and changed. */
  connect(host: SaverHost): void {
    this.host = host;
  }

  /** Whether this client saves drafts to the server at all. */
  get enabled(): boolean {
    return typeof this.host.client()?.saveDraft === "function";
  }

  private run(draft: Draft): Run {
    let run = this.runs.get(draft.uid);
    if (!run) {
      run = {
        timer: null,
        dueAt: null,
        inFlight: null,
        dirtySince: null,
        lastSaveAt: null,
        failures: 0,
        failedAt: null,
        waitUntil: null,
        prompt: false,
        announce: false,
        closing: false,
        retried: false,
        busyWaited: false,
      };
      this.runs.set(draft.uid, run);
    }
    return run;
  }

  private clear(run: Run): void {
    if (run.timer !== null) clearTimeout(run.timer);
    run.timer = null;
    run.dueAt = null;
  }

  /** Whether `draft` can be saved now (not its timing). */
  savable(draft: Draft): boolean {
    return (
      this.enabled &&
      draft.status === "editing" &&
      draft.choosing !== true &&
      !draft.server.folderMissing &&
      (draft.opened?.editable ?? true) &&
      hasContent(draft) &&
      // Files that cannot be carried: nothing is saved without them.
      missingFiles(draft).length === 0
    );
  }

  /** After every change of the drafts: plans each draft's next save. */
  sync(): void {
    const live = new Set<string>();
    for (const key of this.host.keys()) {
      const uid = this.host.draft(key)?.uid;
      if (uid !== undefined) live.add(uid);
    }
    for (const [uid, run] of this.runs)
      if (!live.has(uid)) {
        this.clear(run);
        if (!run.inFlight) this.runs.delete(uid);
      }
    for (const key of this.host.keys()) this.plan(key);
  }

  private plan(key: DraftKey): void {
    const draft = this.host.draft(key);
    if (!draft) return;
    const run = this.run(draft);
    if (run.inFlight) return;
    if (!this.savable(draft) || !this.host.online()) {
      this.clear(run);
      return;
    }
    const now = this.host.now();
    const dirty = unsaved(draft);
    if (dirty && run.dirtySince === null) run.dirtySince = draft.editedAt?.getTime() ?? now;
    if (!dirty) run.dirtySince = null;
    if (!dirty && !run.prompt) {
      this.clear(run);
      return;
    }
    const at = run.prompt
      ? promptSaveAt(run, now)
      : nextSaveAt({
          editedAt: draft.editedAt?.getTime() ?? null,
          dirtySince: run.dirtySince,
          lastSaveAt: run.lastSaveAt,
          failures: run.failures,
          failedAt: run.failedAt,
          waitUntil: run.waitUntil,
          big: draft.server.big,
        });
    if (at === null) {
      this.clear(run);
      return;
    }
    if (run.timer !== null && run.dueAt === at) return;
    this.clear(run);
    run.dueAt = at;
    run.timer = setTimeout(
      () => {
        run.timer = null;
        run.dueAt = null;
        this.start(key, draft.uid);
      },
      Math.max(0, at - now),
    );
  }

  /**
   * Saves at once (Ctrl+S, close, From changed, Try Again): after the running save, and
   * after any wait the server asked for. Such a save is never held back by the large-draft
   * pace. `announce`: say "Saved To Drafts" when done.
   */
  saveNow(key: DraftKey, opts: { announce?: boolean; close?: boolean } = {}): void {
    const draft = this.host.draft(key);
    if (!draft) return;
    const run = this.run(draft);
    // Asked for by the person: starts over, so a failure waits 30 seconds again, then
    // 2 minutes.
    run.failures = 0;
    run.failedAt = null;
    if (!unsaved(draft) && !run.inFlight) {
      // Nothing new to save: Ctrl+S says it is saved; close needs no save.
      if (opts.announce && draft.server.state === "saved") this.announce(key, draft.uid, SAVED);
      if (opts.close && draft.server.state === "saved") this.host.savedForClose(key, draft);
      if (draft.server.state !== "failed" && draft.server.state !== "full") return;
    }
    run.prompt = true;
    run.busyWaited = false;
    run.announce ||= opts.announce === true;
    run.closing ||= opts.close === true;
    this.plan(key);
  }

  /** The page was hidden: every draft with changes is saved now. */
  saveAllNow(): void {
    for (const key of this.host.keys()) {
      const draft = this.host.draft(key);
      if (draft && unsaved(draft) && this.savable(draft)) {
        this.run(draft).prompt = true;
        this.plan(key);
      }
    }
  }

  /**
   * Closing the window or signing out: saves every changed draft now, and settles once
   * each is saved, has failed, or `ms` have passed. Starts at once, without the wait a
   * `429` asked for.
   */
  async flush(ms: number): Promise<void> {
    const deadline = this.host.now() + ms;
    let fire: () => void = () => undefined;
    const late = new Promise<"late">((resolve) => {
      fire = () => {
        resolve("late");
      };
    });
    const timer = setTimeout(
      () => {
        fire();
      },
      Math.max(0, ms),
    );
    try {
      const tried = new Set<string>();
      while (this.host.now() < deadline) {
        const waiting: Promise<void>[] = [];
        for (const key of this.host.keys()) {
          const draft = this.host.draft(key);
          if (!draft) continue;
          const run = this.run(draft);
          if (run.inFlight) {
            waiting.push(run.inFlight);
            continue;
          }
          if (tried.has(draft.uid) || !unsaved(draft) || !this.savable(draft)) continue;
          if (!this.host.online()) continue;
          tried.add(draft.uid);
          this.clear(run);
          run.prompt = true;
          this.start(key, draft.uid);
          // `start` sets it (TypeScript still has it narrowed to null from above).
          const started = run.inFlight as Promise<void> | null;
          if (started) waiting.push(started);
        }
        if (waiting.length === 0) return;
        if ((await Promise.race([Promise.all(waiting), late])) === "late") return;
      }
    } finally {
      clearTimeout(timer);
    }
  }

  /** Settles once the save running for `key` (if any) is done. Starts none. */
  async whenIdle(key: DraftKey): Promise<void> {
    for (;;) {
      const uid = this.host.draft(key)?.uid;
      const running = uid === undefined ? undefined : this.runs.get(uid)?.inFlight;
      if (!running) return;
      await running;
    }
  }

  /**
   * Saves `key` now and settles when that save is done (Discard of a draft never saved:
   * it is saved, then moved to Trash). Starts nothing it cannot save.
   */
  async saveFirst(key: DraftKey): Promise<void> {
    await this.whenIdle(key);
    const draft = this.host.draft(key);
    if (!draft || !unsaved(draft)) return;
    this.start(key, draft.uid);
    await this.whenIdle(key);
  }

  /** Stops every timer (the provider is going away). */
  dispose(): void {
    for (const run of this.runs.values()) this.clear(run);
  }

  /** Stops planning saves for `key` (the composer closed or was discarded). */
  forget(key: DraftKey): void {
    const uid = this.host.draft(key)?.uid;
    const run = uid === undefined ? undefined : this.runs.get(uid);
    if (!run) return;
    this.clear(run);
    run.prompt = false;
    run.closing = false;
  }

  /** Changes `key` only while it still holds the draft `uid`. */
  private change(key: DraftKey, uid: string, fn: (draft: Draft) => Draft): void {
    this.host.update(key, (d) => (d.uid === uid ? fn(d) : d));
  }

  private announce(key: DraftKey, uid: string, text: string): void {
    this.change(key, uid, (d) => ({
      ...d,
      server: { ...d.server, announce: { text, n: (d.server.announce?.n ?? 0) + 1 } },
    }));
  }

  private start(key: DraftKey, uid: string): void {
    const draft = this.host.draft(key);
    if (!draft || draft.uid !== uid) return;
    const run = this.run(draft);
    if (run.inFlight || !this.savable(draft) || !this.host.online()) return;
    // Asked for at once: never held back by the large-draft pace (the server is told).
    const manual = run.prompt;
    run.prompt = false;
    const announce = run.announce;
    const closing = run.closing;
    run.announce = false;
    run.closing = false;
    const done = this.save(key, draft, run, { announce, closing, manual }).finally(() => {
      run.inFlight = null;
      const now = this.host.draft(key);
      if (!now || now.uid !== uid) {
        this.runs.delete(uid);
        if (now) this.plan(key);
      } else this.plan(key);
    });
    run.inFlight = done;
  }

  private async save(
    key: DraftKey,
    draft: Draft,
    run: Run,
    opts: { announce: boolean; closing: boolean; manual: boolean },
  ): Promise<void> {
    const client = this.host.client();
    if (!client?.saveDraft) return;
    const uid = draft.uid;
    const closing = opts.closing || draft.parked === true;
    const edit = draft.editedAt?.getTime() ?? this.host.now();
    const set = (change: (s: DraftServer, d: Draft) => Partial<DraftServer>) => {
      this.change(key, uid, (d) => ({ ...d, server: { ...d.server, ...change(d.server, d) } }));
    };
    const slow = setTimeout(() => {
      set(() => ({ slow: true }));
    }, SLOW_SAVE_MS);
    const fail = (
      reason: string,
      state: "failed" | "full" = "failed",
      extra: (s: DraftServer) => Partial<DraftServer> = () => ({}),
    ) => {
      run.failures += 1;
      run.failedAt = this.host.now();
      this.change(key, uid, (d) => {
        const s = d.server;
        return {
          ...d,
          // Save Draft on close did not work: the question says so (drafts.html, view 4).
          ...(opts.closing && (d.question ?? null) === null ? { question: "closeFailed" } : {}),
          server: {
            ...s,
            ...extra(s),
            state,
            slow: false,
            waitSeconds: null,
            reason,
            failedAt: new Date(this.host.now()),
            closing: false,
            // Said once, when saving starts to fail.
            announce:
              s.state === "failed" || s.state === "full"
                ? s.announce
                : { text: COULD_NOT_SAVE, n: (s.announce?.n ?? 0) + 1 },
          },
        };
      });
    };
    let plan: SavePlan;
    let result: SaveDraftResult;
    try {
      plan = await savePlan(draft, this.host.account(draft.accountId), new Date(this.host.now()));
      run.lastSaveAt = this.host.now();
      result = await client.saveDraft(draft.accountId, withManual(plan.request, opts.manual));
    } catch (err) {
      clearTimeout(slow);
      if (err instanceof FilesMissingError || err instanceof PicturesMissingError)
        fail(err.message);
      else fail("An attached file could not be read. Remove it and attach it again.");
      return;
    }
    clearTimeout(slow);
    switch (result.kind) {
      case "saved": {
        const saved = result.saved;
        // Said once the failure clears (Try Again resets the retry count, not this).
        const wasFailing =
          run.failures > 0 || draft.server.state === "failed" || draft.server.state === "full";
        run.failures = 0;
        run.failedAt = null;
        run.waitUntil = null;
        run.retried = false;
        run.busyWaited = false;
        run.dirtySince = null;
        const split = splitSaved(plan.pictureIds, saved.attachments);
        const matched = savedFiles(plan.expect, split.files);
        const forwarded = (plan.request.forwardAttachments?.length ?? 0) > 0;
        const copyId = saved.messageId;
        const files: SavedFile[] = matched ?? unmatchedFiles(plan.expect);
        const note = noteOf(saved.note);
        this.change(key, uid, (d) => {
          const server: DraftServer = {
            ...d.server,
            draftId: saved.draftId,
            savedCopyId: copyId,
            folderId: saved.folderId,
            savedAt: new Date(saved.savedAt * 1000),
            savedEdit: edit,
            files,
            pictures: split.pictures,
            forwardCopied: matched !== null && (d.server.forwardCopied || forwarded),
            copies: d.server.copies.includes(copyId)
              ? d.server.copies
              : [...d.server.copies, copyId],
            state: "saved",
            slow: false,
            waitSeconds: null,
            reason: null,
            failedAt: null,
            note: note ?? d.server.note,
            // The other copy kept in Drafts (Open The Other Copy), when the server names it.
            otherCopyId:
              note === "newer"
                ? (saved.otherCopyId ?? null)
                : note === "removed"
                  ? null
                  : d.server.otherCopyId,
            folderMissing: false,
            big: plan.bytes > BIG_DRAFT_BYTES,
            closing: closing ? false : d.server.closing,
            announce:
              opts.announce || wasFailing
                ? { text: SAVED, n: (d.server.announce?.n ?? 0) + 1 }
                : d.server.announce,
          };
          const next: Draft = { ...d, server };
          const missing = missingFiles(next);
          if (missing.length === 0) return next;
          // Saved, but the next save cannot carry these files: say so now.
          return {
            ...next,
            server: {
              ...server,
              state: "failed",
              reason: missingFilesText(missing),
              failedAt: new Date(this.host.now()),
              announce: { text: COULD_NOT_SAVE, n: (server.announce?.n ?? 0) + 1 },
            },
          };
        });
        const after = this.host.draft(key);
        if (closing && after?.uid === uid && missingFiles(after).length === 0)
          this.host.savedForClose(key, draft);
        return;
      }
      case "folderMissing":
        set(() => ({
          folderMissing: true,
          state: "local",
          slow: false,
          waitSeconds: null,
          closing: false,
        }));
        return;
      case "busy": {
        // "Try later", not a failure: the save waits as long as the server asked, once.
        const wait = busyWait(result.retryAfterSeconds);
        const seconds = Math.ceil(wait / 1000);
        run.waitUntil = this.host.now() + wait;
        const big = plan.bytes > BIG_DRAFT_BYTES;
        // A save the person asked for (Ctrl+S, Save Draft on close) waits the server's few
        // seconds once, and says so: "Saving In 10 Seconds".
        const waitOnce = () => {
          this.change(key, uid, (d) => ({
            ...d,
            server: {
              ...d.server,
              slow: false,
              big,
              waitSeconds: seconds,
              announce: {
                text: `Saving In ${String(seconds)} ${seconds === 1 ? "Second" : "Seconds"}`,
                n: (d.server.announce?.n ?? 0) + 1,
              },
            },
          }));
        };
        if (opts.closing) {
          if (!run.busyWaited && wait <= CLOSE_WAIT_MS) {
            run.busyWaited = true;
            run.prompt = true;
            run.closing = true;
            run.announce ||= opts.announce;
            waitOnce();
            return;
          }
          // Save Draft on close never waits on its own for long: it says so, and why
          // (WeMailIt's own limit, `rate_limited`, or the mail being busy, `mail_busy`).
          fail(
            `${result.throttled ? "Too many drafts were saved in a short time." : "The mail server is busy."} WeMailIt saves this draft by itself in ${String(seconds)} ${seconds === 1 ? "second" : "seconds"}, or press Try Again.`,
          );
          run.failures = 0;
          run.failedAt = null;
          return;
        }
        run.prompt ||= opts.manual;
        run.announce ||= opts.announce;
        if (opts.manual && wait <= CLOSE_WAIT_MS) {
          waitOnce();
          return;
        }
        // An automatic save of a large draft is paced by the server (`retryAfterSeconds` is
        // the real wait, about two minutes): the indicator's details say so.
        set(() => ({ slow: false, big }));
        return;
      }
      case "invalid": {
        const copyGone = result.fields.some((f) => f.field === "savedCopyId");
        const keptGone = !copyGone && result.fields.some(keptProblem);
        const linkGone = result.fields.some((f) => f.field === "link.messageId");
        if (copyGone || keptGone || linkGone) {
          const kept = plan.request.keptAttachments;
          // Which kept files the server could not give (by their place in the request).
          const refused = new Set<number>();
          // Which kept pictures the server refused (by their index in the saved copy).
          const keptPics = plan.request.keptPictures ?? [];
          const refusedPictures = new Set<number>();
          for (const f of result.fields) {
            const pm = /^keptPictures\[(\d+)\]/.exec(f.field);
            const pat = pm ? keptPics[Number(pm[1])]?.index : undefined;
            if (pat !== undefined) refusedPictures.add(pat);
            const m = /^keptAttachments\[(\d+)\]/.exec(f.field);
            const at = m ? kept[Number(m[1])] : undefined;
            if (at !== undefined) refused.add(at);
            // A refused picture leaves the files as they are (the pictures go again).
            else if (keptProblem(f) && !f.field.startsWith("keptPictures"))
              for (const i of kept) refused.add(i);
          }
          const gone = (f: SavedFile) => copyGone || refused.has(f.index);
          // The draft's own files are uploaded again and a forward's copied again from the
          // original; a file only the saved copy held is marked lost, never dropped.
          const filesAfter = (s: DraftServer): SavedFile[] =>
            s.files.flatMap((f) =>
              !gone(f) ? [f] : f.origin === "remote" ? [{ ...f, lost: true }] : [],
            );
          // The saved copy is gone (sent or removed elsewhere): this text is saved as a
          // NEW draft, never as a continuation of the old one.
          const copyChange = (s: DraftServer): Partial<DraftServer> =>
            copyGone
              ? {
                  draftId: null,
                  savedCopyId: null,
                  files: filesAfter(s),
                  // The text's pictures go again with their bytes.
                  pictures: [],
                  forwardCopied: false,
                  note: "removed",
                }
              : keptGone
                ? {
                    files: filesAfter(s),
                    // Only the refused pictures go again with their bytes (when the page
                    // has them; a save without them stops, see `PicturesMissingError`).
                    pictures: s.pictures.filter((p) => !refusedPictures.has(p.index)),
                    forwardCopied:
                      s.forwardCopied && !s.files.some((f) => f.origin === "forward" && gone(f)),
                  }
                : {};
          const lostNow = draft.server.files.filter(
            (f) => f.origin === "remote" && f.lost !== true && gone(f),
          );
          if (lostNow.length > 0) {
            // Files only the copy held cannot come along: stop and say which.
            fail(missingFilesText(lostNow), "failed", (s) => ({
              ...copyChange(s),
              ...(linkGone ? { linkDropped: true } : {}),
            }));
            return;
          }
          if (!run.retried) {
            run.retried = true;
            set((s) => ({
              slow: false,
              ...copyChange(s),
              ...(linkGone ? { linkDropped: true } : {}),
            }));
            run.prompt = true;
            run.closing ||= opts.closing;
            run.announce ||= opts.announce;
            return;
          }
        }
        const first = result.fields[0];
        const named = first ? pictureNamed(first.field, plan, draft) : null;
        fail(
          first
            ? named
              ? `${named}: ${first.message}`
              : first.message
            : "The server did not accept the draft.",
        );
        return;
      }
      case "mailboxFull":
        fail("The mailbox is full, so the draft was not saved on the mail server.", "full");
        return;
      case "tooLarge":
        fail(
          plan.pictureIds.length > 0
            ? "This draft is larger than the server saves. Remove some files, or make the pictures in the text smaller."
            : "This draft is larger than the server saves. Remove some files.",
        );
        return;
      case "network":
        fail("The server did not answer.");
        return;
      case "failed":
        fail(result.message);
        return;
    }
  }
}
