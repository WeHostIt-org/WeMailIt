/** The points of the sign-in story's field (NetworkBackground.tsx), kept apart to test. */

export interface Point {
  x: number;
  y: number;
  z: number;
  r: number;
}

/** A point before it is fitted to the panel: x, y and z each between -1 and 1. */
export type Seed = Point;

const MIN_POINTS = 60;
const MAX_POINTS = 170;
const AREA_PER_POINT = 5200; // px² of panel per point

/** How many points a panel of this size gets: density follows the area, within limits. */
export function pointCount(width: number, height: number): number {
  return Math.max(MIN_POINTS, Math.min(MAX_POINTS, Math.round((width * height) / AREA_PER_POINT)));
}

export function makeSeeds(count: number): Seed[] {
  const seeds: Seed[] = [];
  for (let i = 0; i < count; i++) {
    seeds.push({
      x: Math.random() * 2 - 1,
      y: Math.random() * 2 - 1,
      z: Math.random() * 2 - 1,
      r: 0.6 + Math.random() * 1.1,
    });
  }
  return seeds;
}

/**
 * Keeps the field when the panel is resized: the same seeds while the count stays the
 * same (so the points never visibly jump), new ones only when it changes.
 */
export function keepSeeds(seeds: Seed[], count: number): Seed[] {
  return seeds.length === count ? seeds : makeSeeds(count);
}
