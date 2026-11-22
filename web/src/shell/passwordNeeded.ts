import type { DesktopAccount } from "../api/tauriAccounts.ts";

/**
 * Desktop: the first account whose saved password the mail server refused on its last
 * sync, with when the other accounts last synced (the sync chip's "Password Needed").
 */
export function passwordNeeded(
  accounts: readonly DesktopAccount[],
): { account: DesktopAccount; othersSyncedAt: Date | null } | null {
  const account = accounts.find((a) => a.state?.status === "password_needed");
  if (!account) return null;
  const others = accounts
    .filter((a) => a.id !== account.id && a.lastSyncedAt !== null)
    .map((a) => a.lastSyncedAt ?? 0);
  return {
    account,
    othersSyncedAt: others.length > 0 ? new Date(Math.max(...others) * 1000) : null,
  };
}
