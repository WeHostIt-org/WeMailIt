// The "next sync" timer of `useSyncStatus`: a next sync time far away (or a clock far
// from the server's) never makes a timer longer than a browser holds, and never one that
// fires at once and marks the time passed too early.

import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { SyncStatusWire } from "../api/types.ts";
import { MAX_TIMER_MS, timerDelay, useSyncStatus } from "./useSyncStatus.ts";

describe("timerDelay", () => {
  it("is never below 0 nor above the longest timer", () => {
    expect(timerDelay(-5_000)).toBe(0);
    expect(timerDelay(0)).toBe(0);
    expect(timerDelay(1_500.2)).toBe(1_501);
    expect(timerDelay(4.1e9)).toBe(MAX_TIMER_MS);
    expect(timerDelay(Number.POSITIVE_INFINITY)).toBe(MAX_TIMER_MS);
    expect(timerDelay(Number.NEGATIVE_INFINITY)).toBe(0);
    expect(timerDelay(Number.NaN)).toBe(0);
  });
});

describe("the next sync time", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-11-28T10:00:00Z"));
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  /** A source that always answers `nextSyncAt` (one object, so `load` stays the same). */
  const answer = (nextSyncAt: number) => {
    const status: SyncStatusWire = {
      running: false,
      nextSyncAt,
      lastSyncedAt: null,
      intervalMinutes: 15,
      changeMarker: "m1",
      problems: [],
    };
    return { load: () => Promise.resolve(status) };
  };

  it("further ahead than a timer holds: no longer timer, and not marked passed at once", async () => {
    const nextSyncAt = Math.round(Date.now() / 1000 + MAX_TIMER_MS / 1000 + 3600);
    const spy = vi.spyOn(window, "setTimeout");
    const source = answer(nextSyncAt);
    const { result } = renderHook(() => useSyncStatus(source, false));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(result.current.status?.next?.getTime()).toBe(nextSyncAt * 1000);
    expect(spy.mock.calls.length).toBeGreaterThan(0);
    for (const call of spy.mock.calls) {
      const delay = call[1] ?? 0;
      expect(delay).toBeGreaterThanOrEqual(0);
      expect(delay).toBeLessThanOrEqual(MAX_TIMER_MS);
    }
    spy.mockRestore();
  });

  it("a near time is shown until it has passed", async () => {
    const nextSyncAt = Math.round(Date.now() / 1000 + 90);
    const source = answer(nextSyncAt);
    const { result } = renderHook(() => useSyncStatus(source, false));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60_000);
    });
    expect(result.current.status?.next?.getTime()).toBe(nextSyncAt * 1000);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(31_000);
    });
    expect(result.current.status?.next ?? null).toBeNull();
  });

  it("a time in the past (a clock ahead of the server's) is not shown, without a busy loop", async () => {
    const nextSyncAt = Math.round(Date.now() / 1000 - 3600);
    const spy = vi.spyOn(window, "setTimeout");
    const source = answer(nextSyncAt);
    const { result } = renderHook(() => useSyncStatus(source, false));
    // The answer first, then the timer its effect sets.
    for (let i = 0; i < 2; i += 1)
      await act(async () => {
        await vi.advanceTimersByTimeAsync(500);
      });
    expect(result.current.status?.next ?? null).toBeNull();
    // The poll's timer and one for the passed time; nothing set again and again.
    expect(spy.mock.calls.length).toBeLessThan(5);
    spy.mockRestore();
  });
});
