import { describe, expect, it, vi } from "vitest";

import { BackStack, depthOf, type HistoryLike, type PopSource } from "./backStack.ts";

/** A browser history in memory: entries, the one shown, and `popstate` on `go`. */
class FakeHistory implements HistoryLike, PopSource {
  entries: unknown[];
  index = 0;
  private listeners = new Set<(e: PopStateEvent) => void>();
  /** `go` calls not delivered yet (the browser delivers them in a later task). */
  private queued: number[] = [];

  constructor(state: unknown = null) {
    this.entries = [state];
  }
  get state() {
    return this.entries[this.index];
  }
  get length() {
    return this.entries.length;
  }
  pushState(data: unknown) {
    this.entries = [...this.entries.slice(0, this.index + 1), data];
    this.index += 1;
  }
  go(delta: number) {
    this.queued.push(delta);
  }
  /** Delivers the queued `go` calls, as the browser does after the current task. */
  deliver() {
    const queued = this.queued;
    this.queued = [];
    for (const delta of queued) this.traverse(delta);
  }
  /** The person presses Back (or Forward with +1). */
  press(delta = -1) {
    this.traverse(delta);
  }
  private traverse(delta: number) {
    const next = Math.max(0, Math.min(this.entries.length - 1, this.index + delta));
    if (next === this.index) return;
    this.index = next;
    const event = new PopStateEvent("popstate", { state: this.state });
    for (const l of this.listeners) l(event);
  }
  addEventListener(_type: "popstate", l: (e: PopStateEvent) => void) {
    this.listeners.add(l);
  }
  removeEventListener(_type: "popstate", l: (e: PopStateEvent) => void) {
    this.listeners.delete(l);
  }
}

/** A back stack whose history syncs only when `flush` is called (no real microtasks). */
function setUp(state: unknown = null) {
  const history = new FakeHistory(state);
  const tasks: (() => void)[] = [];
  const stack = new BackStack(history, history, (run) => tasks.push(run));
  const flush = () => {
    while (tasks.length > 0) tasks.shift()?.();
  };
  stack.start();
  return { history, stack, flush };
}

describe("the back stack", () => {
  it("adds one history entry per open step, and Back closes the top one", () => {
    const { history, stack, flush } = setUp();
    const closeReading = vi.fn();
    const closeSheet = vi.fn();
    stack.push(closeReading);
    stack.push(closeSheet);
    flush();
    expect(history.index).toBe(2);
    expect(depthOf(history.state)).toBe(2);

    history.press();
    expect(closeSheet).toHaveBeenCalledTimes(1);
    expect(closeReading).not.toHaveBeenCalled();
    expect(stack.depth).toBe(1);

    history.press();
    expect(closeReading).toHaveBeenCalledTimes(1);
    expect(stack.depth).toBe(0);
  });

  it("gives the entry back when a step is closed another way", () => {
    const { history, stack, flush } = setUp();
    const onBack = vi.fn();
    const id = stack.push(onBack);
    flush();
    expect(history.index).toBe(1);
    stack.release(id);
    flush();
    history.deliver();
    expect(history.index).toBe(0);
    // The browser's popstate for that go() closes nothing.
    expect(onBack).not.toHaveBeenCalled();
    // Releasing it twice changes nothing.
    stack.release(id);
    flush();
    expect(history.index).toBe(0);
  });

  it("leaves the history alone when one sheet closes and the next opens at once", () => {
    const { history, stack, flush } = setUp();
    stack.push(vi.fn());
    const more = stack.push(vi.fn());
    flush();
    expect(history.index).toBe(2);
    const pushes = vi.spyOn(history, "pushState");
    const goes = vi.spyOn(history, "go");
    stack.release(more);
    const moveTo = vi.fn();
    stack.push(moveTo);
    flush();
    expect(pushes).not.toHaveBeenCalled();
    expect(goes).not.toHaveBeenCalled();
    history.press();
    expect(moveTo).toHaveBeenCalledTimes(1);
  });

  it("waits for a step's entry to go before adding the next one", () => {
    const { history, stack, flush } = setUp();
    const reading = stack.push(vi.fn());
    flush();
    stack.release(reading);
    flush();
    // go(-1) is on its way; a new step opens before it arrives.
    const composer = vi.fn();
    stack.push(composer);
    flush();
    expect(history.index).toBe(1);
    history.deliver();
    flush();
    expect(history.index).toBe(1);
    expect(depthOf(history.state)).toBe(1);
    history.press();
    expect(composer).toHaveBeenCalledTimes(1);
  });

  it("closes every step above the entry Back went to", () => {
    const { history, stack, flush } = setUp();
    const calls: string[] = [];
    stack.push(() => calls.push("search"));
    stack.push(() => calls.push("reading"));
    stack.push(() => calls.push("sheet"));
    flush();
    history.press(-2);
    expect(calls).toEqual(["sheet", "reading"]);
    expect(stack.depth).toBe(1);
  });

  it("goes back to where the steps are after Forward to an entry no step owns", () => {
    const { history, stack, flush } = setUp();
    stack.push(vi.fn());
    flush();
    history.press();
    expect(stack.depth).toBe(0);
    history.press(1);
    flush();
    history.deliver();
    expect(history.index).toBe(0);
  });

  it("starts on the page's own entry after a reload on a step's entry", () => {
    const history = new FakeHistory(null);
    history.pushState({ wemailitDepth: 1 });
    history.pushState({ wemailitDepth: 2 });
    const tasks: (() => void)[] = [];
    const stack = new BackStack(history, history, (run) => tasks.push(run));
    stack.start();
    while (tasks.length > 0) tasks.shift()?.();
    history.deliver();
    expect(history.index).toBe(0);
    expect(stack.depth).toBe(0);
  });

  it("keeps what others keep in the history state, and reads no depth from it", () => {
    expect(depthOf(null)).toBe(0);
    expect(depthOf({ other: 1 })).toBe(0);
    expect(depthOf({ wemailitDepth: "2" })).toBe(0);
    expect(depthOf({ wemailitDepth: 3 })).toBe(3);
    // A step's entry carries over what another script keeps in the state.
    const { history, stack, flush } = setUp({ other: "kept" });
    stack.push(() => undefined);
    flush();
    expect(history.state).toEqual({ other: "kept", wemailitDepth: 1 });
  });

  it("stops listening when stopped", () => {
    const { history, stack, flush } = setUp();
    const onBack = vi.fn();
    stack.push(onBack);
    flush();
    stack.stop();
    history.press();
    expect(onBack).not.toHaveBeenCalled();
  });
});
