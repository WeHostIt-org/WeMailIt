import { describe, expect, it } from "vitest";

import {
  BIG_GAP_MS,
  busyWait,
  FIRST_RETRY_MS,
  IDLE_MS,
  MAX_GAP_MS,
  NEXT_RETRY_MS,
  nextSaveAt,
  promptSaveAt,
  retryDelay,
  type SaveClock,
} from "./draftTiming.ts";

const clock = (change: Partial<SaveClock> = {}): SaveClock => ({
  editedAt: 1_000,
  dirtySince: 1_000,
  lastSaveAt: null,
  failures: 0,
  failedAt: null,
  waitUntil: null,
  big: false,
  ...change,
});

describe("when a draft is saved", () => {
  it("saves nothing that has not changed", () => {
    expect(nextSaveAt(clock({ dirtySince: null }))).toBeNull();
    expect(nextSaveAt(clock({ editedAt: null }))).toBeNull();
  });

  it("saves 5 seconds after typing stops", () => {
    expect(nextSaveAt(clock())).toBe(1_000 + IDLE_MS);
  });

  it("saves at least once a minute while typing goes on", () => {
    // Typing never stopped for 5 seconds since 1 000: the minute is the limit.
    expect(nextSaveAt(clock({ editedAt: 1_000 + 58_000 }))).toBe(1_000 + MAX_GAP_MS);
    expect(nextSaveAt(clock({ editedAt: 1_000 + 30_000 }))).toBe(1_000 + 30_000 + IDLE_MS);
  });

  it("tries again after 30 seconds, then every 2 minutes", () => {
    expect(retryDelay(1)).toBe(FIRST_RETRY_MS);
    expect(retryDelay(2)).toBe(NEXT_RETRY_MS);
    expect(retryDelay(7)).toBe(NEXT_RETRY_MS);
    expect(nextSaveAt(clock({ failures: 1, failedAt: 10_000 }))).toBe(10_000 + FIRST_RETRY_MS);
    expect(nextSaveAt(clock({ failures: 3, failedAt: 10_000 }))).toBe(10_000 + NEXT_RETRY_MS);
  });

  it("saves a draft over 5 MB at most every 2 minutes", () => {
    expect(nextSaveAt(clock({ big: true, lastSaveAt: 2_000 }))).toBe(2_000 + BIG_GAP_MS);
    // Its first save does not wait.
    expect(nextSaveAt(clock({ big: true }))).toBe(1_000 + IDLE_MS);
  });

  it("waits as long as a 429 asks, and never less than a second", () => {
    expect(nextSaveAt(clock({ waitUntil: 90_000 }))).toBe(90_000);
    expect(busyWait(5)).toBe(5_000);
    expect(busyWait(0)).toBe(1_000);
    expect(promptSaveAt({ waitUntil: 9_000 }, 5_000)).toBe(9_000);
    expect(promptSaveAt({ waitUntil: 1_000 }, 5_000)).toBe(5_000);
    expect(promptSaveAt({ waitUntil: null }, 5_000)).toBe(5_000);
  });
});
