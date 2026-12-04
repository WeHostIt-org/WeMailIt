/**
 * How many mail changes (flags, moves) the window sends at once. The server lets one
 * person run two at a time (`ACTIONS_PER_PERSON` in crates/wemailit-server/src/mail.rs)
 * and answers a third at once with `429 mail_busy`; a change over several folders is one
 * request per folder, so they wait their turn here instead.
 */
export const ACTIONS_AT_ONCE = 2;

/** Runs the tasks given to it, at most `max` at a time, in the order they came. */
export interface ActionQueue {
  run<T>(task: () => Promise<T>): Promise<T>;
}

export function actionQueue(max: number = ACTIONS_AT_ONCE): ActionQueue {
  let running = 0;
  const waiting: (() => void)[] = [];
  const next = () => {
    if (running >= max) return;
    const start = waiting.shift();
    if (start) start();
  };
  return {
    run<T>(task: () => Promise<T>): Promise<T> {
      return new Promise<T>((resolve, reject) => {
        waiting.push(() => {
          running += 1;
          let settled: Promise<T>;
          try {
            settled = task();
          } catch (e) {
            settled = Promise.reject(e instanceof Error ? e : new Error(String(e)));
          }
          void settled.then(resolve, reject).finally(() => {
            running -= 1;
            next();
          });
        });
        next();
      });
    },
  };
}
