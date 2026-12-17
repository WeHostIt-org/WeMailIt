// The sign-in page's turning field of points: it animates with requestAnimationFrame,
// stops for reduced motion and a hidden tab, caps the pixel ratio, takes its colours
// from the tokens and lets go of everything on unmount. jsdom has no canvas, so a
// stand-in 2D context records the drawing.
import { render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { NetworkBackground, REDUCED_MOTION_QUERY } from "./NetworkBackground.tsx";
import { keepSeeds, makeSeeds, pointCount } from "./networkField.ts";

interface StandIn {
  setTransform: ReturnType<typeof vi.fn>;
  clearRect: ReturnType<typeof vi.fn>;
  beginPath: ReturnType<typeof vi.fn>;
  moveTo: ReturnType<typeof vi.fn>;
  lineTo: ReturnType<typeof vi.fn>;
  stroke: ReturnType<typeof vi.fn>;
  arc: ReturnType<typeof vi.fn>;
  fill: ReturnType<typeof vi.fn>;
  lineWidth: number;
  strokeStyle: string;
  fillStyle: string;
}

let ctx: StandIn;
let reduce = false;
let mediaListeners = new Map<string, Set<() => void>>();
let frameIds = 0;
// The ids only: no frame callback ever runs, so each test sees exactly what was asked for.
const raf = vi.fn<(callback: FrameRequestCallback) => number>(() => ++frameIds);
const caf = vi.fn<(id: number) => void>();

function standIn(): StandIn {
  return {
    setTransform: vi.fn(),
    clearRect: vi.fn(),
    beginPath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    stroke: vi.fn(),
    arc: vi.fn(),
    fill: vi.fn(),
    lineWidth: 1,
    strokeStyle: "",
    fillStyle: "",
  };
}

function setHidden(hidden: boolean) {
  Object.defineProperty(document, "hidden", { configurable: true, value: hidden });
  document.dispatchEvent(new Event("visibilitychange"));
}

const canvas = () => {
  const el = document.querySelector("canvas");
  if (!el) throw new Error("no canvas");
  return el;
};

beforeEach(() => {
  reduce = false;
  frameIds = 0;
  raf.mockClear();
  caf.mockClear();
  ctx = standIn();
  vi.stubGlobal("requestAnimationFrame", raf);
  vi.stubGlobal("cancelAnimationFrame", caf);
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(
    (() => ctx) as unknown as HTMLCanvasElement["getContext"],
  );
  mediaListeners = new Map();
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: (query: string) => ({
      get matches() {
        return query === REDUCED_MOTION_QUERY ? reduce : false;
      },
      media: query,
      addEventListener: (_type: string, l: () => void) => {
        const set = mediaListeners.get(query) ?? new Set();
        set.add(l);
        mediaListeners.set(query, set);
      },
      removeEventListener: (_type: string, l: () => void) => {
        mediaListeners.get(query)?.delete(l);
      },
    }),
  });
});

/** The media query listeners still attached, across every query. */
function attachedMediaListeners(): number {
  let n = 0;
  for (const set of mediaListeners.values()) n += set.size;
  return n;
}

/** The system's reduced-motion setting changes while the page is open. */
function setReduce(next: boolean) {
  reduce = next;
  for (const l of mediaListeners.get(REDUCED_MOTION_QUERY) ?? []) l();
}

/** The canvas takes a size and the window says so (jsdom has no ResizeObserver). */
function sizeCanvas(width: number, height: number) {
  const el = canvas();
  Object.defineProperty(el, "clientWidth", { configurable: true, value: width });
  Object.defineProperty(el, "clientHeight", { configurable: true, value: height });
  window.dispatchEvent(new Event("resize"));
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  Reflect.deleteProperty(window, "matchMedia");
  Reflect.deleteProperty(document, "hidden");
  document.documentElement.removeAttribute("data-theme");
});

describe("the field of points behind the sign-in story", () => {
  it("is decorative: hidden from assistive technology", () => {
    render(<NetworkBackground />);
    expect(canvas()).toHaveAttribute("aria-hidden", "true");
  });

  it("turns with animation frames and draws points", () => {
    render(<NetworkBackground />);
    expect(raf).toHaveBeenCalledTimes(1);
    expect(ctx.clearRect).toHaveBeenCalled();
    // 60 points at least, even in a panel with no size yet.
    expect(ctx.arc.mock.calls.length).toBeGreaterThanOrEqual(60);
  });

  it("draws one still frame and asks for no animation frame under reduced motion", () => {
    reduce = true;
    render(<NetworkBackground />);
    expect(raf).not.toHaveBeenCalled();
    expect(ctx.arc).toHaveBeenCalled();
  });

  it("pauses while the tab is hidden and resumes when it is shown", () => {
    render(<NetworkBackground />);
    expect(raf).toHaveBeenCalledTimes(1);
    setHidden(true);
    expect(caf).toHaveBeenLastCalledWith(1);
    expect(raf).toHaveBeenCalledTimes(1);
    setHidden(false);
    expect(raf).toHaveBeenCalledTimes(2);
  });

  it("stops when reduced motion is turned on while the page is open, and turns again after", () => {
    render(<NetworkBackground />);
    expect(raf).toHaveBeenCalledTimes(1);
    const arcs = ctx.arc.mock.calls.length;
    setReduce(true);
    expect(caf).toHaveBeenLastCalledWith(1);
    expect(raf).toHaveBeenCalledTimes(1);
    // A still frame stays.
    expect(ctx.arc.mock.calls.length).toBeGreaterThan(arcs);
    setReduce(false);
    expect(raf).toHaveBeenCalledTimes(2);
  });

  it("cancels its frame and lets go of every listener and observer on unmount", () => {
    const docAdded = vi.spyOn(document, "addEventListener");
    const docRemoved = vi.spyOn(document, "removeEventListener");
    const winAdded = vi.spyOn(window, "addEventListener");
    const winRemoved = vi.spyOn(window, "removeEventListener");
    const disconnect = vi.spyOn(MutationObserver.prototype, "disconnect");
    const view = render(<NetworkBackground />);
    const onVisible = docAdded.mock.calls.find(([type]) => type === "visibilitychange")?.[1];
    const onResize = winAdded.mock.calls.find(([type]) => type === "resize")?.[1];
    expect(onVisible).toBeDefined();
    expect(onResize).toBeDefined();
    // Reduced motion and the system's dark scheme.
    expect(attachedMediaListeners()).toBe(2);

    view.unmount();
    expect(caf).toHaveBeenLastCalledWith(1);
    expect(docRemoved).toHaveBeenCalledWith("visibilitychange", onVisible);
    expect(winRemoved).toHaveBeenCalledWith("resize", onResize);
    expect(disconnect).toHaveBeenCalled();
    expect(attachedMediaListeners()).toBe(0);
    // Nothing runs any more: no new frame when the tab comes back or the window resizes.
    const arcs = ctx.arc.mock.calls.length;
    setHidden(false);
    window.dispatchEvent(new Event("resize"));
    document.documentElement.setAttribute("data-theme", "dark");
    expect(raf).toHaveBeenCalledTimes(1);
    expect(ctx.arc.mock.calls.length).toBe(arcs);
  });

  it("keeps the same points when a resize keeps the point count", () => {
    reduce = true;
    render(<NetworkBackground />);
    sizeCanvas(300, 200);
    const first = ctx.arc.mock.calls.slice(-60);
    sizeCanvas(300, 200);
    expect(ctx.arc.mock.calls.slice(-60)).toEqual(first);
  });

  it("makes new points only when the count changes", () => {
    const seeds = makeSeeds(pointCount(300, 200));
    expect(keepSeeds(seeds, pointCount(310, 205))).toBe(seeds);
    const more = keepSeeds(seeds, pointCount(900, 900));
    expect(more).not.toBe(seeds);
    expect(more).toHaveLength(pointCount(900, 900));
    expect(pointCount(0, 0)).toBe(60);
    expect(pointCount(4000, 4000)).toBe(170);
  });

  it("strokes its lines in one path per alpha step, not one per line", () => {
    reduce = true;
    render(<NetworkBackground />);
    ctx.stroke.mockClear();
    ctx.lineTo.mockClear();
    sizeCanvas(1200, 900);
    expect(ctx.lineTo.mock.calls.length).toBeGreaterThan(ctx.stroke.mock.calls.length);
    expect(ctx.stroke.mock.calls.length).toBeLessThanOrEqual(64);
  });

  it("draws one frame and never loops when still (the setup preview)", () => {
    const added = vi.spyOn(document, "addEventListener");
    render(<NetworkBackground still />);
    expect(ctx.arc).toHaveBeenCalled();
    expect(raf).not.toHaveBeenCalled();
    expect(added.mock.calls.some(([type]) => type === "visibilitychange")).toBe(false);
    setHidden(false);
    expect(raf).not.toHaveBeenCalled();
  });

  it("caps the pixel ratio at 2, as WeManageIt does", () => {
    vi.stubGlobal("devicePixelRatio", 3);
    render(<NetworkBackground />);
    const el = canvas();
    sizeCanvas(300, 200);
    expect(el.width).toBe(600);
    expect(el.height).toBe(400);
    expect(ctx.setTransform).toHaveBeenLastCalledWith(2, 0, 0, 2, 0, 0);
  });

  it("reads its colours from the tokens again when the theme changes", async () => {
    reduce = true;
    render(<NetworkBackground />);
    const el = canvas();
    el.style.setProperty("--signin-net-dot", "1, 2, 3");
    document.documentElement.setAttribute("data-theme", "dark");
    await waitFor(() => {
      expect(ctx.fillStyle).toMatch(/^rgba\(1, 2, 3, /);
    });
    expect(raf).not.toHaveBeenCalled();
  });
});
