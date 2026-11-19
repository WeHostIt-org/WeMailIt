/**
 * Whether the desktop app's first-run setup has been finished on this computer.
 *
 * Only a "done" marker is stored (localStorage, wrapped like the preferences). If
 * storage is unavailable the first-run flow is shown again next time, which is safe.
 */

export interface FirstRunStore {
  isDone(): boolean;
  markDone(): void;
}

export const FIRST_RUN_KEY = "wemailit.firstRunDone";

export const localFirstRunStore: FirstRunStore = {
  isDone() {
    try {
      return window.localStorage.getItem(FIRST_RUN_KEY) === "1";
    } catch {
      return false;
    }
  },
  markDone() {
    try {
      window.localStorage.setItem(FIRST_RUN_KEY, "1");
    } catch {
      // Storage unavailable: setup shows again on the next start.
    }
  },
};

/** For tests: remembers the marker in memory. */
export function memoryFirstRunStore(done = false): FirstRunStore {
  let value = done;
  return {
    isDone: () => value,
    markDone: () => {
      value = true;
    },
  };
}
