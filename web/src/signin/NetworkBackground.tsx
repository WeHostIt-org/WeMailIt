import { useEffect, useRef } from "react";

import { keepSeeds, pointCount, type Point, type Seed } from "./networkField.ts";

/*
 * The slowly turning 3D field of silver points, with lines between near neighbours,
 * behind the sign-in story panel. A port of WeManageIt's
 * web/src/modules/auth/NetworkBackground.tsx with the same maths (design/mockups/
 * sign-in.html, "Motion"): one turn in about 157 s, a ±14° tilt over about 209 s.
 *
 * Differences from the original: the colours and the line width come from the
 * --signin-net-* tokens (read once, and again when the theme changes, never per frame);
 * it works without ResizeObserver or matchMedia; a resize that keeps the point count keeps
 * the points; lines are stroked in one path per alpha step; and it is never mounted on a
 * phone or in a short window (SignInFrame leaves the whole story panel out there).
 *
 * The loop stops (one still frame stays) while the tab is hidden or the system asks for
 * reduced motion, and everything is released on unmount.
 */

interface Colours {
  /** "178, 189, 200": RGB channels, the alpha is added per line. */
  line: string;
  dot: string;
  lineWidth: number;
}

const LINK = 0.42; // 3D distance under which two points are joined
const DEPTH = 2.4; // camera distance from the centre of the field
const SPREAD = 1.25; // half-size of the field along the panel's longer side
const ZOOM = 0.45; // screen pixels per unit, as a share of the longer side
const YAW_PER_MS = 0.00004;
const PITCH_PER_MS = 0.00003;
const PITCH_MAX = 0.25;
const MAX_DPR = 2;

export const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";
const DARK_QUERY = "(prefers-color-scheme: dark)";

/** Line alpha is drawn in this many steps, one path per step (invisible in the result). */
const ALPHA_STEPS = 64;

function media(query: string): MediaQueryList | null {
  return typeof window.matchMedia === "function" ? window.matchMedia(query) : null;
}

/** Listens to a media query's changes. Returns the unlisten. */
function onChange(list: MediaQueryList | null, fn: () => void): () => void {
  if (!list) return () => undefined;
  list.addEventListener("change", fn);
  return () => {
    list.removeEventListener("change", fn);
  };
}

/** A box shaped like the panel; x and z share a size so the field keeps its footprint. */
function fitPoints(seeds: Seed[], ax: number, ay: number): Point[] {
  return seeds.map((s) => ({ x: s.x * ax, y: s.y * ay, z: s.z * ax, r: s.r }));
}

function readColours(el: Element): Colours {
  const style = getComputedStyle(el);
  return {
    line: style.getPropertyValue("--signin-net-line").trim(),
    dot: style.getPropertyValue("--signin-net-dot").trim(),
    lineWidth: Number.parseFloat(style.getPropertyValue("--signin-net-line-width")) || 0,
  };
}

/**
 * `still`: one frame, never a loop (the small preview on setup's Review step, and the night
 * field behind the app's window). It asks for
 * no animation frame and listens only for its size and the theme.
 */
export function NetworkBackground({
  still = false,
  className = "signin-story__network",
}: {
  still?: boolean;
  /** Where it is drawn: the sign-in story panel, or the whole window ("field"). */
  className?: string;
}) {
  const ref = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = ref.current;
    // jsdom and very old browsers have no 2D canvas: the panel's gradient stays.
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;

    let width = 0;
    let height = 0;
    let seeds: Seed[] = [];
    let points: Point[] = [];
    let frame = 0;
    let start = performance.now();
    let offset = 0;
    let colours = readColours(canvas);
    const motion = media(REDUCED_MOTION_QUERY);
    const dark = media(DARK_QUERY);

    const draw = (t: number) => {
      ctx.clearRect(0, 0, width, height);
      const yaw = t * YAW_PER_MS;
      const pitch = Math.sin(t * PITCH_PER_MS) * PITCH_MAX;
      const cy = Math.cos(yaw);
      const sy = Math.sin(yaw);
      const cp = Math.cos(pitch);
      const sp = Math.sin(pitch);
      const scale = Math.max(width, height) * ZOOM;

      // Rotate every point, then project it with a simple perspective.
      const projected = points.map((p) => {
        const x1 = p.x * cy - p.z * sy;
        const z1 = p.x * sy + p.z * cy;
        const y1 = p.y * cp - z1 * sp;
        const z2 = p.y * sp + z1 * cp;
        const f = DEPTH / (DEPTH + z2);
        return {
          x: x1,
          y: y1,
          z: z2,
          sx: width / 2 + x1 * f * scale,
          sy: height / 2 + y1 * f * scale,
          f,
          r: p.r,
        };
      });

      // Lines are grouped by alpha (in ALPHA_STEPS steps) and each group is one path, so a
      // frame strokes a few dozen paths instead of hundreds of single lines.
      const groups = new Map<number, number[]>();
      for (let i = 0; i < projected.length; i++) {
        const a = projected[i];
        if (!a) continue;
        for (let j = i + 1; j < projected.length; j++) {
          const b = projected[j];
          if (!b) continue;
          const dx = a.x - b.x;
          const dy = a.y - b.y;
          const dz = a.z - b.z;
          const d = Math.sqrt(dx * dx + dy * dy + dz * dz);
          if (d > LINK) continue;
          const near = Math.min(a.f, b.f);
          const step = Math.round((1 - d / LINK) * 0.5 * near * near * ALPHA_STEPS);
          if (step <= 0) continue;
          const group = groups.get(step);
          if (group) group.push(a.sx, a.sy, b.sx, b.sy);
          else groups.set(step, [a.sx, a.sy, b.sx, b.sy]);
        }
      }
      ctx.lineWidth = colours.lineWidth;
      for (const [step, c] of groups) {
        ctx.strokeStyle = `rgba(${colours.line}, ${(step / ALPHA_STEPS).toFixed(3)})`;
        ctx.beginPath();
        for (let k = 0; k + 3 < c.length; k += 4) {
          ctx.moveTo(c[k] ?? 0, c[k + 1] ?? 0);
          ctx.lineTo(c[k + 2] ?? 0, c[k + 3] ?? 0);
        }
        ctx.stroke();
      }

      for (const p of projected) {
        const alpha = Math.min(1, 0.25 + 0.55 * p.f * p.f);
        ctx.fillStyle = `rgba(${colours.dot}, ${alpha.toFixed(3)})`;
        ctx.beginPath();
        ctx.arc(p.sx, p.sy, p.r * p.f, 0, Math.PI * 2);
        ctx.fill();
      }
    };

    const resize = () => {
      const dpr = Math.min(window.devicePixelRatio || 1, MAX_DPR);
      width = canvas.clientWidth;
      height = canvas.clientHeight;
      canvas.width = Math.round(width * dpr);
      canvas.height = Math.round(height * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      const longer = Math.max(width, height, 1);
      seeds = keepSeeds(seeds, pointCount(width, height));
      points = fitPoints(seeds, (SPREAD * width) / longer, (SPREAD * height) / longer);
      draw(offset);
    };

    const tick = (now: number) => {
      offset = now - start;
      draw(offset);
      frame = requestAnimationFrame(tick);
    };

    const play = () => {
      if (frame !== 0) cancelAnimationFrame(frame);
      frame = 0;
      if (still || motion?.matches || document.hidden) {
        // A still frame at the current angle; it resumes from there.
        draw(offset);
        return;
      }
      start = performance.now() - offset;
      frame = requestAnimationFrame(tick);
    };

    const recolour = () => {
      colours = readColours(canvas);
      if (frame === 0) draw(offset);
    };

    const observer = typeof ResizeObserver === "function" ? new ResizeObserver(resize) : null;
    if (observer) observer.observe(canvas);
    else window.addEventListener("resize", resize);
    // The theme: data-theme on <html> (Appearance), or the system's light or dark.
    const themeObserver =
      typeof MutationObserver === "function" ? new MutationObserver(recolour) : null;
    themeObserver?.observe(document.documentElement, { attributeFilter: ["data-theme"] });
    const unlistenDark = onChange(dark, recolour);
    resize();
    play();

    // A still field has no loop to pause or resume.
    const unlistenMotion = still ? () => undefined : onChange(motion, play);
    if (!still) document.addEventListener("visibilitychange", play);
    return () => {
      if (frame !== 0) cancelAnimationFrame(frame);
      frame = 0;
      observer?.disconnect();
      window.removeEventListener("resize", resize);
      themeObserver?.disconnect();
      unlistenDark();
      document.removeEventListener("visibilitychange", play);
      unlistenMotion();
    };
  }, [still]);

  return <canvas ref={ref} className={className} aria-hidden="true" />;
}
