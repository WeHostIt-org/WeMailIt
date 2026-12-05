/**
 * Which second step was used last in this browser (passkeys.html, view 2): it is offered
 * first next time. Kept in the page's own storage, never on the server; it says nothing
 * about the account.
 */

const KEY = "wemailit.secondStep";

export type LastStep = "key" | "code";

export function lastStep(): LastStep | null {
  try {
    const value = window.localStorage.getItem(KEY);
    return value === "key" || value === "code" ? value : null;
  } catch {
    return null;
  }
}

export function rememberStep(step: LastStep): void {
  try {
    window.localStorage.setItem(KEY, step);
  } catch {
    // Storage may be off (private window): the key is simply offered first.
  }
}
