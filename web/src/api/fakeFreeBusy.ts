// The fake server's Scheduling Assistant (`POST /mail/calendars/{calendarId}/free-busy`),
// with the server's wire shape, checks and codes: busy, tentative and away times only, your
// row first, people outside your mail server (another domain) `outside` and never asked.
// The busy times of other people are what the tests give (`setBusy`); your own come from
// your own events. Every address here is fictional (example.test).

import type { BusyPeriodWire, FreeBusyOutcome, FreeBusyWire, PersonBusyWire } from "./types.ts";

type Answer = { status: number; body?: unknown; headers?: Record<string, string> };

/** The server's limits (`calendar::freebusy`). */
export const FREE_BUSY_LIMITS = { people: 100, seconds: 14 * 86_400, maxInstant: 253_402_300_799 };

const ADDRESS = /^[^\s@<>()",;:]+@[^\s@<>()",;:]+\.[^\s@<>()",;:]+$/;

function domainOf(address: string): string {
  return address.slice(address.lastIndexOf("@") + 1).toLowerCase();
}

function problem(field: string, code: string, message: string): Answer {
  return {
    status: 422,
    body: {
      code: "validation_failed",
      message: "Some values need attention.",
      fields: [{ field, code, message }],
    },
  };
}

/** What the fake answers about busy times; the tests change it. */
export class FakeFreeBusy {
  /** Tests: the answer's outcome (null: `answered`). */
  outcome: Exclude<FreeBusyOutcome, "answered"> | null = null;
  /** Tests: questions fail with this status (500: an internal error; 429: rate limited). */
  fail: number | null = null;
  /** The questions asked so far (the bodies as sent). */
  readonly asked: { calendarId: string; people: string[]; from: number; to: number }[] = [];
  private readonly busy = new Map<string, BusyPeriodWire[]>();

  /** Tests: `address` is on the mail server with these busy times (none: free). */
  setBusy(address: string, periods: BusyPeriodWire[]): void {
    this.busy.set(
      address.toLowerCase(),
      periods.map((p) => ({ ...p })),
    );
  }

  /**
   * POST calendars/{calendarId}/free-busy for `owner` (the calendar already found to be
   * theirs); `own` gives their own busy times in a range.
   */
  answer(
    calendarId: string,
    body: unknown,
    owner: string,
    own: (from: number, to: number) => BusyPeriodWire[],
  ): Answer {
    if (
      typeof body !== "object" ||
      body === null ||
      Object.keys(body).some((k) => !["people", "from", "to"].includes(k))
    )
      return {
        status: 400,
        body: { code: "invalid_body", message: "The request body could not be read." },
      };
    const b = body as { people?: unknown; from?: unknown; to?: unknown };
    if (!Array.isArray(b.people)) return problem("people", "required", "List the people.");
    const list: unknown[] = b.people;
    if (list.length > FREE_BUSY_LIMITS.people)
      return problem("people", "too_many", "Ask about at most 100 people at once.");
    if (!list.every((p): p is string => typeof p === "string" && ADDRESS.test(p.trim())))
      return problem("people", "invalid_address", "Use email addresses only.");
    if (typeof b.from !== "number") return problem("from", "required", "Give a start.");
    if (typeof b.to !== "number") return problem("to", "required", "Give an end.");
    const from = b.from;
    const to = b.to;
    if (to <= from || from < 0 || to > FREE_BUSY_LIMITS.maxInstant)
      return problem("to", "invalid", "The end must be after the start.");
    if (to - from > FREE_BUSY_LIMITS.seconds)
      return problem("to", "too_long", "Ask about at most two weeks at once.");
    if (this.fail === 429)
      return {
        status: 429,
        body: { code: "rate_limited", message: "Too many requests.", retryAfterSeconds: 1 },
        headers: { "Retry-After": "1" },
      };
    if (this.fail !== null)
      return {
        status: this.fail,
        body: { code: "internal", message: "Something went wrong on the server." },
      };
    const people = list;
    this.asked.push({ calendarId, people: [...people], from, to });
    // Each person once (case aside), your own address left out.
    const seen = new Set<string>([owner.toLowerCase()]);
    const others: string[] = [];
    for (const p of people) {
      const key = p.trim().toLowerCase();
      if (seen.has(key)) continue;
      seen.add(key);
      others.push(p.trim());
    }
    const outcome: FreeBusyOutcome = this.outcome ?? "answered";
    const answered = outcome === "answered";
    const clip = (list: BusyPeriodWire[]) =>
      list
        .filter((p) => p.end > from && p.start < to)
        .map((p) => ({ start: Math.max(p.start, from), end: Math.min(p.end, to), kind: p.kind }))
        .sort((a, c) => a.start - c.start);
    const row = (address: string, you: boolean): PersonBusyWire => {
      const outside = !you && domainOf(address) !== domainOf(owner);
      if (outside) return { address, you, state: "outside", busy: [], truncated: false };
      if (!answered) return { address, you, state: "not_known", busy: [], truncated: false };
      // Given busy times first (also yours, for tests), else your own events.
      const known = this.busy.get(address.toLowerCase()) ?? (you ? own(from, to) : undefined);
      if (!known) return { address, you, state: "not_known", busy: [], truncated: false };
      return { address, you, state: "known", busy: clip(known), truncated: false };
    };
    const found: FreeBusyWire = {
      outcome,
      from,
      to,
      people: [row(owner, true), ...others.map((p) => row(p, false))],
    };
    return { status: 200, body: found };
  }
}
