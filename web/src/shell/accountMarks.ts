import { createContext, use } from "react";

import { clock } from "../mail/format.ts";
import type { SyncProblem } from "./useSyncStatus.ts";

/**
 * A mark on an account's heading in the folder pane (design/mockups/background-sync.html,
 * view 3): which mailbox is not up to date, and why, on pointing.
 */
export interface AccountMark {
  icon: "key" | "alert";
  /** The tooltip, and the words added to the heading's name. */
  text: string;
}

/** Marks by account id; empty when every account syncs. */
export const AccountMarksContext = createContext<ReadonlyMap<string, AccountMark>>(new Map());

export function useAccountMarks(): ReadonlyMap<string, AccountMark> {
  return use(AccountMarksContext);
}

export const PASSWORD_MARK = "Password Needed: this account is not syncing.";

/**
 * The marks for the accounts background sync cannot sync (`problems`), and for the
 * desktop account that needs its password (`passwordAccountId`).
 */
export function accountMarks(
  problems: readonly SyncProblem[],
  passwordAccountId: string | null,
): ReadonlyMap<string, AccountMark> {
  const marks = new Map<string, AccountMark>();
  for (const p of problems) {
    marks.set(
      p.accountId,
      p.problem === "password_refused"
        ? { icon: "key", text: PASSWORD_MARK }
        : {
            icon: "alert",
            text: p.nextTry
              ? `Not Synced: the mail server could not be reached. WeMailIt tries again at ${clock(p.nextTry)}.`
              : "Not Synced: the mail server could not be reached.",
          },
    );
  }
  if (passwordAccountId !== null)
    marks.set(passwordAccountId, { icon: "key", text: PASSWORD_MARK });
  return marks;
}
