/**
 * The vacation reply in the mail window (design/mockups/vacation-reply.html, view 2): the
 * replies of the accounts shown, for the bar above the message list, the status bar line
 * and the tag in the Settings menu.
 *
 * Each account's reply is read once when the mail window first shows the account, kept,
 * and read again every 15 minutes; a save in Settings hands its new reply over, so it is
 * not read again. A read that fails (the mail server, the filter service, the rate limit)
 * is never dropped silently: the bar says the reply could not be checked, with Retry, and
 * WeMailIt tries again by itself after 1, 2, 4 … up to 15 minutes.
 *
 * Turn Off saves at once, without a question: it keeps the text, and a note offers Undo
 * for 10 seconds (focus moves to Undo, and after Undo back to Turn Off). When the script
 * changed elsewhere, the reply is read again and the change tried once more if the reply
 * is still the one shown. After the last day the bar says Ended; WeMailIt never writes to
 * the server unasked. The bar's words follow the day: they change at midnight in the
 * reply's time zone.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { ApiError, type VacationReplyWire, type VacationWire } from "../api/types.ts";
import {
  draftOf,
  inputOf,
  msToNextDay,
  navTag,
  phaseOf,
  sameReply,
  saveProblem,
  statusWords,
  type VacationClient,
} from "./vacationModel.ts";

/** How long Undo is offered after Turn Off. */
export const UNDO_MS = 10_000;
/** How long a note without Undo stays. */
const NOTE_MS = 8000;
/** How often a reply that was read is read again. */
export const REFRESH_MS = 15 * 60_000;
/** The first wait before a failed read is tried again (then twice as long, up to REFRESH_MS). */
export const RETRY_MS = 60_000;

/** An account shown in the mail window. */
export interface VacationAccount {
  id: string;
  /** Its address, for the bar of a reply that could not be checked. */
  address: string;
}

/** The note after Turn Off or Undo. */
export interface VacationNoteState {
  text: string;
  tone: "ok" | "bad";
  /** Undo is offered. */
  undo: boolean;
  n: number;
}

/** Where focus goes after Turn Off (Undo) and after Undo (that account's Turn Off). */
export type VacationFocus =
  { target: "undo"; n: number } | { target: "turnOff"; accountId: string; n: number };

/** An account whose reply could not be checked. */
export interface VacationUnknown {
  accountId: string;
  address: string;
  /** Why, in words. */
  reason: string;
}

export interface VacationSummary {
  /** The replies read, one per account shown that could be read. */
  views: readonly VacationWire[];
  /** The accounts shown whose reply could not be checked (the bar says so). */
  unknown: readonly VacationUnknown[];
  /** The accounts being read again right now (Retry). */
  checking: readonly string[];
  /**
   * "Vacation Reply On", "… On For 2 Accounts", "Vacation Reply Not Checked",
   * "Vacation Reply Ended"; null: none.
   */
  status: string | null;
  /** The tag in the Settings menu. */
  tag: "On" | "Ended" | null;
  /** The time the words are worked out for (it moves on at midnight). */
  now: Date;
  /** Retry in the bar: reads that account's reply again now. */
  retry: (accountId: string) => void;
  /** After a save in Settings: the reply now (it is not read again). */
  saved: (view: VacationWire) => void;
  /** Turn Off from the bar: saves at once, with Undo. */
  turnOff: (accountId: string) => void;
  /** Undo in the note: turns the reply on again as it was. */
  undo: () => void;
  /** Closes the note. */
  dismiss: () => void;
  /** The account a Turn Off or Undo is saving right now. */
  busy: string | null;
  note: VacationNoteState | null;
  focus: VacationFocus | null;
}

/** What is known of one account's reply. */
type Entry =
  /** Read (`ready`). */
  | { kind: "read"; view: VacationWire; at: number }
  /** The filter service answered that it is not there or refused (no reply known before). */
  | { kind: "quiet"; at: number }
  /** Could not be checked; `tries` failed reads in a row. */
  | { kind: "unknown"; at: number; tries: number; reason: string };

const errorText = (err: unknown) =>
  err instanceof Error ? err.message : "The server did not answer.";

/** Why a read failed, in words for the bar. */
function failReason(err: unknown): string {
  if (err instanceof ApiError && err.status === 429)
    return "The mail server was asked too often just now.";
  if (err instanceof ApiError) return "The mail server’s filter service did not answer.";
  return "WeMailIt could not reach the server.";
}

/** A refusal that no retry changes: this session or account cannot read replies at all. */
const settled = (err: unknown) =>
  err instanceof ApiError && (err.status === 403 || err.status === 404);

/** The reply of `prev` was on (or ended) or unknown: losing it must show. */
function mattered(prev: Entry | undefined, now: Date): boolean {
  if (!prev) return false;
  if (prev.kind === "unknown") return true;
  if (prev.kind !== "read") return false;
  if (!prev.view.editable) return prev.view.found != null;
  return phaseOf(prev.view.vacation, now) !== "off";
}

/** When `e` is read again. */
function dueAt(e: Entry): number {
  if (e.kind !== "unknown") return e.at + REFRESH_MS;
  return e.at + Math.min(REFRESH_MS, RETRY_MS * 2 ** Math.max(0, e.tries - 1));
}

/**
 * A number that changes when the day changes in one of `zones` (at most an hour late
 * after a daylight-saving change), so words that depend on today are worked out again.
 */
export function useDayChange(zones: readonly string[], now: () => Date): number {
  const [tick, setTick] = useState(0);
  const key = [...new Set(zones)].sort().join(" ");
  const nowRef = useRef(now);
  useEffect(() => {
    nowRef.current = now;
  });
  useEffect(() => {
    if (key === "") return;
    const at = nowRef.current();
    const wait = Math.min(...key.split(" ").map((z) => msToNextDay(z, at)), 3_600_000);
    const t = setTimeout(() => {
      setTick((n) => n + 1);
    }, wait);
    return () => {
      clearTimeout(t);
    };
  }, [key, tick]);
  return tick;
}

/** The replies of `accounts` through `client`, with Retry, Turn Off and its Undo. */
export function useVacationSummary(
  client: VacationClient | null,
  accounts: readonly VacationAccount[],
  now: () => Date = () => new Date(),
): VacationSummary {
  const [entries, setEntries] = useState<ReadonlyMap<string, Entry>>(() => new Map());
  const [checking, setChecking] = useState<readonly string[]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const [note, setNote] = useState<VacationNoteState | null>(null);
  const [focus, setFocus] = useState<VacationFocus | null>(null);
  const undoOf = useRef<{
    accountId: string;
    /** The reply to turn on again. */
    reply: VacationReplyWire;
    /** The reply as Turn Off saved it. */
    off: VacationReplyWire;
    version: string;
  } | null>(null);
  /**
   * What is known now, for Turn Off, Undo and the reads. It is set together with the state,
   * never in an effect after the commit: a click that comes right after the bar appears
   * (before React runs its effects) must find the reply the bar shows.
   */
  const entriesRef = useRef(entries);
  const inFlight = useRef(new Set<string>());
  const nowRef = useRef(now);
  useEffect(() => {
    nowRef.current = now;
  });
  // A new client (another sign-in) starts afresh.
  const [ofClient, setOfClient] = useState(client);
  if (ofClient !== client) {
    setOfClient(client);
    setEntries(new Map());
  }
  // Before the first-read effect below, so it reads the new client's accounts.
  useEffect(() => {
    entriesRef.current = new Map();
  }, [client]);

  const ids = client ? accounts.map((a) => a.id) : [];
  const key = ids.join("\u0000");

  const setEntry = useCallback((id: string, e: Entry) => {
    const next = new Map(entriesRef.current);
    next.set(id, e);
    entriesRef.current = next;
    setEntries(next);
  }, []);

  /** Reads one account's reply into the cache; resolves with what is known then. */
  const readOne = useCallback(
    async (id: string): Promise<VacationWire | null> => {
      if (!client || inFlight.current.has(id)) return null;
      inFlight.current.add(id);
      try {
        const view = await client.vacation(id);
        const prev = entriesRef.current.get(id);
        if (view.status === "ready") {
          setEntry(id, { kind: "read", view, at: Date.now() });
          return view;
        }
        // No filter service, or its sign-in refused: a lasting answer for an account that
        // never had a reply here (Settings says why); a reply known before must not vanish.
        setEntry(
          id,
          mattered(prev, nowRef.current())
            ? {
                kind: "unknown",
                at: Date.now(),
                tries: prev?.kind === "unknown" ? prev.tries + 1 : 1,
                reason:
                  view.status === "sign_in_refused"
                    ? "The mail server refused the sign-in for its filter service."
                    : "The mail server’s filter service could not be reached.",
              }
            : { kind: "quiet", at: Date.now() },
        );
        return null;
      } catch (err) {
        const prev = entriesRef.current.get(id);
        setEntry(
          id,
          settled(err)
            ? { kind: "quiet", at: Date.now() }
            : {
                kind: "unknown",
                at: Date.now(),
                tries: prev?.kind === "unknown" ? prev.tries + 1 : 1,
                reason: failReason(err),
              },
        );
        return null;
      } finally {
        inFlight.current.delete(id);
      }
    },
    [client, setEntry],
  );

  // First read of each account shown; nothing again on every open or Back from Settings.
  useEffect(() => {
    if (!client || key === "") return;
    for (const id of key.split("\u0000")) {
      if (!entriesRef.current.has(id)) void readOne(id);
    }
  }, [client, key, readOne]);

  // Read again when due: every 15 minutes, a failed read sooner.
  useEffect(() => {
    if (!client || key === "") return;
    const shown = key.split("\u0000");
    const due = shown
      .map((id) => entries.get(id))
      .filter((e): e is Entry => e !== undefined)
      .map(dueAt);
    if (due.length === 0) return;
    // At most REFRESH_MS: a clock that jumps (sleep, a changed time) is caught up with.
    const wait = Math.min(REFRESH_MS, Math.max(1000, Math.min(...due) - Date.now()));
    const t = setTimeout(() => {
      const at = Date.now();
      for (const id of shown) {
        const e = entriesRef.current.get(id);
        if (e && dueAt(e) <= at) void readOne(id);
      }
    }, wait);
    return () => {
      clearTimeout(t);
    };
  }, [client, key, entries, readOne]);

  useEffect(() => {
    if (!note) return;
    const t = setTimeout(
      () => {
        setNote((x) => (x?.n === note.n ? null : x));
        if (note.undo) undoOf.current = null;
      },
      note.undo ? UNDO_MS : NOTE_MS,
    );
    return () => {
      clearTimeout(t);
    };
  }, [note]);

  const show = useCallback((text: string, tone: "ok" | "bad", undo = false) => {
    setNote((x) => ({ text, tone, undo, n: (x?.n ?? 0) + 1 }));
  }, []);
  const focusOn = useCallback(
    (f: { target: "undo" } | { target: "turnOff"; accountId: string }) => {
      setFocus((x) => ({ ...f, n: (x?.n ?? 0) + 1 }));
    },
    [],
  );

  /** Saves `reply` switched to `enabled` on top of `version`. */
  const save = useCallback(
    async (
      view: VacationWire,
      reply: VacationReplyWire,
      version: string,
      enabled: boolean,
    ): Promise<{ saved: VacationWire } | { changed: true } | { problem: string }> => {
      if (!client) return { problem: "The vacation reply cannot be changed here." };
      const draft = { ...draftOf({ ...view, vacation: reply }), enabled };
      try {
        const result = await client.saveVacation(view.accountId, {
          version,
          // Null keeps the stored zone (the server's truth, even one it does not know).
          timeZone: null,
          vacation: inputOf(draft, view.mainAddress),
        });
        if (result.outcome === "saved" && result.vacation) return { saved: result.vacation };
        if (result.outcome === "changed_elsewhere") return { changed: true };
        // The title alone ("The Filter Service Is Not Available"): the note already says
        // what was not done.
        const title = saveProblem(result, view.host, reply)?.title.replace(/^Not Saved: /, "");
        return { problem: title ? `${title}.` : "Nothing was saved." };
      } catch (err) {
        return { problem: errorText(err) };
      }
    },
    [client],
  );

  /**
   * Switches the reply of `accountId` to `enabled`. `expect` is the reply the bar showed;
   * when the script changed elsewhere, the reply is read again and, if it is still
   * `expect`, saved once more on top of the new version.
   */
  const change = useCallback(
    async (
      accountId: string,
      view: VacationWire,
      reply: VacationReplyWire,
      expect: VacationReplyWire,
      version: string,
      enabled: boolean,
    ): Promise<{ saved: VacationWire } | { problem: string }> => {
      const first = await save(view, reply, version, enabled);
      if (!("changed" in first)) return first;
      const fresh = await readOne(accountId);
      if (fresh?.editable && fresh.version && sameReply(fresh.vacation, expect)) {
        const again = await save(fresh, reply, fresh.version, enabled);
        if (!("changed" in again)) return again;
      }
      if (fresh && fresh.vacation?.enabled === enabled)
        return {
          problem: enabled
            ? "The vacation reply was turned on again elsewhere in the meantime."
            : "The vacation reply was already turned off elsewhere.",
        };
      return {
        problem:
          "The vacation reply was changed on the server in the meantime. It was read again; check it in the bar and try again.",
      };
    },
    [readOne, save],
  );

  const put = useCallback(
    (next: VacationWire) => {
      setEntry(next.accountId, { kind: "read", view: next, at: Date.now() });
    },
    [setEntry],
  );

  const turnOff = useCallback(
    (accountId: string) => {
      const e = entriesRef.current.get(accountId);
      const view = e?.kind === "read" ? e.view : undefined;
      const reply = view?.vacation;
      if (!view || !reply || !view.version || busy !== null) return;
      setBusy(accountId);
      void change(accountId, view, reply, reply, view.version, false).then((out) => {
        setBusy(null);
        if ("problem" in out) {
          show(`Not turned off: ${out.problem}`, "bad");
          return;
        }
        put(out.saved);
        const off = out.saved.vacation;
        undoOf.current =
          out.saved.version && off ? { accountId, reply, off, version: out.saved.version } : null;
        show(
          "Vacation Reply Turned Off. Your text is kept for next time.",
          "ok",
          undoOf.current !== null,
        );
        if (undoOf.current) focusOn({ target: "undo" });
      });
    },
    [busy, change, focusOn, put, show],
  );

  const undo = useCallback(() => {
    const u = undoOf.current;
    undoOf.current = null;
    setNote(null);
    if (!u) return;
    const e = entriesRef.current.get(u.accountId);
    const view = e?.kind === "read" ? e.view : undefined;
    if (!view) return;
    setBusy(u.accountId);
    void change(u.accountId, view, u.reply, u.off, u.version, true).then((out) => {
      setBusy(null);
      if ("problem" in out) {
        show(`Not turned on again: ${out.problem}`, "bad");
        return;
      }
      put(out.saved);
      show("Vacation Reply Is On Again.", "ok");
      focusOn({ target: "turnOff", accountId: u.accountId });
    });
  }, [change, focusOn, put, show]);

  const dismiss = useCallback(() => {
    undoOf.current = null;
    setNote(null);
  }, []);

  const retry = useCallback(
    (accountId: string) => {
      setChecking((c) => (c.includes(accountId) ? c : [...c, accountId]));
      void readOne(accountId).finally(() => {
        setChecking((c) => c.filter((x) => x !== accountId));
      });
    },
    [readOne],
  );

  const views: VacationWire[] = [];
  const unknown: VacationUnknown[] = [];
  for (const a of client ? accounts : []) {
    const e = entries.get(a.id);
    if (e?.kind === "read") views.push(e.view);
    else if (e?.kind === "unknown")
      unknown.push({ accountId: a.id, address: a.address, reason: e.reason });
  }
  // The words follow the day in each reply's time zone.
  useDayChange(
    views.flatMap((v) => (v.vacation?.enabled && v.vacation.timeZone ? [v.vacation.timeZone] : [])),
    now,
  );
  const at = now();
  return {
    views,
    unknown,
    checking,
    status: statusWords(views, at, unknown.length),
    tag: navTag(views, at),
    now: at,
    retry,
    saved: put,
    turnOff,
    undo,
    dismiss,
    busy,
    note,
    focus,
  };
}
