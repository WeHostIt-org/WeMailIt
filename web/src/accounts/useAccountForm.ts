/**
 * The account form's behaviour, shared by Add Account and First Time Setup: Detect
 * Settings, the check on Add Account (the incoming server, then the outgoing one), Cancel,
 * and clearing the passwords once the call settles.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import {
  AccountError,
  type DesktopAccount,
  type DesktopAccountsClient,
} from "../api/tauriAccounts.ts";
import { isEmail } from "../setup/web/model.ts";
import {
  addRequest,
  emptyDraft,
  EMAIL_MESSAGE,
  hasProblems,
  incomingHost,
  problemsFromError,
  validateDraft,
  withDetected,
  withoutPassword,
  type AccountDraft,
  type DetectState,
  type FormProblems,
} from "./accountForm.ts";

/** The id of the first field with a problem, to move the focus there. */
export function firstProblemField(idPrefix: string, p: FormProblems): string | null {
  if (p.name) return `${idPrefix}-name`;
  if (p.email) return `${idPrefix}-email`;
  if (p.password) return `${idPrefix}-password`;
  if (p.smtpPassword) return `${idPrefix}-outgoing-password`;
  if (p.imapHost || p.server?.where === "imap") return `${idPrefix}-imap`;
  if (p.smtpHost || p.server?.where === "smtp") return `${idPrefix}-smtp`;
  return null;
}

export interface AccountForm {
  draft: AccountDraft;
  change: (patch: Partial<AccountDraft>) => void;
  problems: FormProblems;
  detect: DetectState;
  runDetect: () => void;
  /** The check is running. */
  busy: boolean;
  /** The last Add Account failed: "Nothing was saved." */
  failed: boolean;
  /**
   * Checks the form, then adds the account. Resolves with the account, or null when it
   * was not added (the problems are shown; `stopped` when Cancel stopped the check).
   */
  submit: () => Promise<{ account: DesktopAccount } | { account: null; stopped: boolean }>;
  /** Stops the running check. */
  cancel: () => void;
  /** Checks the form without sending anything; shows the problems. True when none. */
  check: () => boolean;
  /** Forgets everything typed. */
  reset: () => void;
}

export function useAccountForm(
  client: DesktopAccountsClient,
  idPrefix: string,
  initial?: AccountDraft,
): AccountForm {
  const [draft, setDraft] = useState<AccountDraft>(() => initial ?? emptyDraft());
  const [problems, setProblems] = useState<FormProblems>({});
  const [detect, setDetect] = useState<DetectState>({ kind: "idle" });
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const focusNext = useRef<string | null>(null);
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  useEffect(() => {
    const target = focusNext.current;
    if (!target) return;
    focusNext.current = null;
    document.getElementById(target)?.focus();
  });

  const change = useCallback((patch: Partial<AccountDraft>) => {
    setDraft((d) => ({ ...d, ...patch }));
    // A detected result belongs to the address it was found for.
    if (patch.email !== undefined) setDetect({ kind: "idle" });
  }, []);

  const runDetect = useCallback(() => {
    const email = draft.email.trim();
    if (!isEmail(email)) {
      setProblems((p) => ({ ...p, email: EMAIL_MESSAGE }));
      focusNext.current = `${idPrefix}-email`;
      return;
    }
    setProblems((p) => ({ ...p, email: undefined }));
    setDetect({ kind: "busy", email });
    client.detect(email).then(
      (found) => {
        if (!alive.current) return;
        if (found.found) {
          setDetect({ kind: "found", host: found.imap.host });
          setDraft((d) => withDetected(d, found.imap.host));
          focusNext.current = `${idPrefix}-password`;
        } else {
          setDetect({ kind: "notFound", domain: email.split("@")[1] ?? email });
          setDraft((d) => ({ ...d, manual: true }));
        }
      },
      (err: unknown) => {
        if (!alive.current) return;
        if (err instanceof AccountError && err.field("email")) {
          setDetect({ kind: "idle" });
          setProblems((p) => ({ ...p, email: err.field("email")?.message }));
          return;
        }
        setDetect({
          kind: "failed",
          message: err instanceof Error ? err.message : "The desktop app did not answer.",
        });
      },
    );
  }, [client, draft.email, idPrefix]);

  const submit = useCallback(async () => {
    const found = validateDraft(draft);
    if (hasProblems(found)) {
      setProblems(found);
      focusNext.current = firstProblemField(idPrefix, found);
      return { account: null, stopped: false };
    }
    setProblems({});
    setFailed(false);
    setBusy(true);
    try {
      const account = await client.add(addRequest(draft));
      if (alive.current) setDraft(withoutPassword);
      return { account };
    } catch (err) {
      const { problems: shown, stopped, manual, outgoing } = problemsFromError(err, draft);
      if (alive.current) {
        setDraft((d) => ({
          ...withoutPassword(d),
          manual: d.manual || manual,
          outgoing: d.outgoing || outgoing,
        }));
        setProblems(shown);
        setFailed(!stopped);
        focusNext.current = firstProblemField(idPrefix, shown);
      }
      return { account: null, stopped };
    } finally {
      if (alive.current) setBusy(false);
    }
  }, [client, draft, idPrefix]);

  const cancel = useCallback(() => {
    void client.cancelAdd().catch(() => undefined);
  }, [client]);

  const check = useCallback(() => {
    const found = validateDraft(draft);
    setProblems(found);
    focusNext.current = firstProblemField(idPrefix, found);
    return !hasProblems(found);
  }, [draft, idPrefix]);

  const reset = useCallback(() => {
    setDraft(emptyDraft());
    setProblems({});
    setDetect({ kind: "idle" });
    setFailed(false);
  }, []);

  return { draft, change, problems, detect, runDetect, busy, failed, submit, cancel, check, reset };
}

/** "Signing in to mail.example.com, then checking that it can send. Nothing is saved yet." */
export function checkingText(draft: AccountDraft): string {
  return `Signing in to ${incomingHost(draft)}, then checking that it can send. Nothing is saved yet.`;
}
