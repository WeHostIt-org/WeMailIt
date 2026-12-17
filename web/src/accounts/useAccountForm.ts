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
import {
  confirmed,
  confirmsNeeded,
  emailDomain,
  imapChoice,
  mayTryMailcowLayout,
  NO_CONFIRM,
  smtpChoice,
  sourceHost,
  suggestedLogin,
  type LookupConfirm,
} from "../api/lookup.ts";
import type { MailSettingsLookup } from "../api/types.ts";
import { useFocusRequest } from "../ui/focusRequest.ts";
import type { DetectControls } from "./AccountFields.tsx";
import { isEmail } from "../setup/web/model.ts";
import {
  addRequest,
  changesServers,
  emptyDraft,
  EMAIL_MESSAGE,
  hasProblems,
  incomingHost,
  keptLookedUpHosts,
  problemsFromError,
  validateDraft,
  withDetected,
  withLookedUp,
  withoutFilled,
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
  if (p.username) return `${idPrefix}-login`;
  if (p.lookup) return `${idPrefix}-lookup-hosts`;
  return null;
}

export interface AccountForm {
  draft: AccountDraft;
  change: (patch: Partial<AccountDraft>) => void;
  problems: FormProblems;
  detect: DetectState;
  runDetect: () => void;
  /** Stop: ends the running Detect Settings (D10). */
  stopDetect: () => void;
  /** Ticks a confirmation of found settings. */
  confirmLookup: (patch: Partial<LookupConfirm>) => void;
  /** Use These Settings. */
  useLookup: () => void;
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
  // Kept until the field or button is shown, enabled and focused: Detect Settings is
  // disabled while it runs, and every field while Add Account checks.
  const askFocus = useFocusRequest();
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  /** Which Detect Settings run is current; an answer for an older one is dropped. */
  const detectRun = useRef(0);

  const change = useCallback(
    (patch: Partial<AccountDraft>) => {
      // A found result belongs to the address it was found for; a running lookup for the
      // old address is stopped (D10), and what it filled in is cleared (sec L1): this
      // address's password never goes to another address's servers or login name.
      if (patch.email !== undefined && patch.email !== draft.email) {
        if (detect.kind === "busy") void client.cancelAdd().catch(() => undefined);
        detectRun.current += 1;
        setDetect({ kind: "idle" });
        setDraft((d) => ({ ...withoutFilled(d), ...patch }));
        return;
      }
      // D5: after Use These Settings, changing a server setting makes them the person's
      // own: the found box, its ticks and its "published by" go.
      if (draft.lookedUp !== null && changesServers(draft, patch)) {
        const from = draft.lookedUp.from;
        setDetect((s) => (s.kind === "lookedUp" && s.used ? { kind: "changed", from } : s));
        // Sec N1: the looked-up hosts that stay keep their mark; only a changed host loses it.
        setDraft((d) => ({
          ...d,
          ...patch,
          lookedUp: null,
          lookedUpHosts: keptLookedUpHosts(d, patch),
          manual: true,
        }));
        return;
      }
      setDraft((d) => ({ ...d, ...patch, lookedUpHosts: keptLookedUpHosts(d, patch) }));
    },
    [client, detect.kind, draft],
  );

  const failedDetect = useCallback((err: unknown) => {
    if (err instanceof AccountError && err.status === 409 && err.code === "conflict") {
      // Stop: nothing is filled in.
      setDetect({ kind: "idle" });
      return;
    }
    if (err instanceof AccountError && err.field("email")) {
      setDetect({ kind: "idle" });
      setProblems((p) => ({ ...p, email: err.field("email")?.message }));
      return;
    }
    if (err instanceof AccountError && err.status === 429 && err.code === "rate_limited") {
      setDetect({
        kind: "failed",
        title: "Too Many Lookups.",
        message:
          "WeMailIt looked up settings many times in the last few minutes. Try again in a few minutes, or enter the settings below.",
      });
      setDraft((d) => ({ ...d, manual: true }));
      return;
    }
    if (err instanceof AccountError && err.status === 429) {
      // One lookup or account check at a time: another is still running.
      setDetect({
        kind: "failed",
        title: "WeMailIt Is Busy.",
        message:
          "Another lookup or account check is still running. Try again in a moment, or enter the settings below.",
      });
      return;
    }
    setDetect({
      kind: "failed",
      title: "Detect Settings Did Not Finish.",
      message: err instanceof Error ? err.message : "The desktop app did not answer.",
    });
  }, []);

  const runDetect = useCallback(() => {
    const email = draft.email.trim();
    if (!isEmail(email)) {
      setProblems((p) => ({ ...p, email: EMAIL_MESSAGE }));
      askFocus(`${idPrefix}-email`);
      return;
    }
    setProblems((p) => ({ ...p, email: undefined, lookup: undefined }));
    detectRun.current += 1;
    const run = detectRun.current;
    const current = () => alive.current && detectRun.current === run;
    const domain = emailDomain(email);
    // A new run forgets what an earlier one filled in (sec L1).
    setDraft(withoutFilled);
    void (async () => {
      let lookup: MailSettingsLookup | null = null;
      if (client.lookup) {
        setDetect({ kind: "busy", email, domain, step: "lookup" });
        try {
          lookup = await client.lookup(email);
        } catch (err) {
          if (!current()) return;
          // CR M4: an address the lookup does not take (a domain without a dot, for
          // example) still gets the Mailcow layout, as before the lookup existed.
          if (!(err instanceof AccountError && err.field("email"))) {
            failedDetect(err);
            return;
          }
          lookup = null;
        }
        if (!current()) return;
        if (lookup?.found) {
          setDetect({
            kind: "lookedUp",
            lookup: { ...lookup, found: lookup.found },
            confirm: NO_CONFIRM,
            used: false,
          });
          return;
        }
        if (lookup !== null && !mayTryMailcowLayout(lookup)) {
          setDetect({ kind: "notUsable", lookup });
          setDraft((d) => ({ ...d, manual: true }));
          askFocus(`${idPrefix}-imap`);
          return;
        }
      }
      setDetect({ kind: "busy", email, domain, step: "layout" });
      try {
        const found = await client.detect(email);
        if (!current()) return;
        if (found.found) {
          setDetect({ kind: "found", host: found.imap.host, lookup });
          setDraft((d) => withDetected(d, found.imap.host));
          askFocus(`${idPrefix}-password`);
        } else {
          setDetect({ kind: "notFound", domain, lookup });
          setDraft((d) => ({ ...d, manual: true }));
          if (lookup) askFocus(`${idPrefix}-imap`);
        }
      } catch (err) {
        if (current()) failedDetect(err);
      }
    })();
  }, [askFocus, client, draft.email, failedDetect, idPrefix]);

  /**
   * Stop (D10): ends the running lookup or Mailcow-layout check; nothing is filled in. The
   * focus goes back to Detect Settings (the Stop button is gone).
   */
  const stopDetect = useCallback(() => {
    detectRun.current += 1;
    setDetect({ kind: "idle" });
    askFocus(`${idPrefix}-detect`);
    void client.cancelAdd().catch(() => undefined);
  }, [askFocus, client, idPrefix]);

  const confirmLookup = useCallback((patch: Partial<LookupConfirm>) => {
    setDetect((s) => (s.kind === "lookedUp" ? { ...s, confirm: { ...s.confirm, ...patch } } : s));
  }, []);

  /** Use These Settings: the confirmed servers (and login name) go into Server Settings. */
  const useLookup = useCallback(() => {
    if (detect.kind !== "lookedUp" || !confirmed(detect.lookup.found, detect.confirm)) return;
    const { found, domain } = detect.lookup;
    setDetect({ ...detect, used: true });
    setProblems((p) => ({ ...p, lookup: undefined }));
    // Sec N5: the tick frees only the hosts its text names (those shown as private).
    const privateHosts =
      confirmsNeeded(found).notPublic && detect.confirm.notPublic
        ? [found.imap, found.smtp].filter((s) => s.addresses === "not_public").map((s) => s.host)
        : [];
    setDraft((d) =>
      withLookedUp(
        d,
        {
          imapHost: found.imap.host,
          imapSecurity: imapChoice(found.imap),
          smtpHost: found.smtp.host,
          smtpSecurity: smtpChoice(found.smtp),
          username: suggestedLogin(found) ?? "",
        },
        { from: sourceHost(found.source, domain) },
        privateHosts,
      ),
    );
    askFocus(`${idPrefix}-password`);
  }, [askFocus, detect, idPrefix]);

  /**
   * Shows `found` and moves the focus to the first one. A problem inside closed Server
   * Settings (used from a lookup, so sent while closed) opens them first (CR L1).
   */
  const showProblems = useCallback(
    (found: FormProblems) => {
      setProblems(found);
      if (found.imapHost ?? found.smtpHost ?? found.username)
        setDraft((d) => (d.manual ? d : { ...d, manual: true }));
      askFocus(firstProblemField(idPrefix, found));
    },
    [askFocus, idPrefix],
  );

  const submit = useCallback(async () => {
    const found = validateDraft(draft);
    // Found settings are never signed in to unconfirmed, and the Mailcow layout is not
    // tried behind their back (condition 1): use them, or type the settings.
    if (detect.kind === "lookedUp" && !detect.used && !draft.manual)
      found.lookup =
        "Check the server names WeMailIt found and press Use These Settings, or enter the settings yourself.";
    if (detect.kind === "busy") found.lookup = "Wait for Detect Settings to finish, or press Stop.";
    if (hasProblems(found)) {
      showProblems(found);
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
        askFocus(firstProblemField(idPrefix, shown));
      }
      return { account: null, stopped };
    } finally {
      if (alive.current) setBusy(false);
    }
  }, [askFocus, client, detect, draft, idPrefix, showProblems]);

  const cancel = useCallback(() => {
    void client.cancelAdd().catch(() => undefined);
  }, [client]);

  const check = useCallback(() => {
    const found = validateDraft(draft);
    showProblems(found);
    return !hasProblems(found);
  }, [draft, showProblems]);

  const reset = useCallback(() => {
    detectRun.current += 1;
    setDraft(emptyDraft());
    setProblems({});
    setDetect({ kind: "idle" });
    setFailed(false);
  }, []);

  return {
    draft,
    change,
    problems,
    detect,
    runDetect,
    stopDetect,
    confirmLookup,
    useLookup,
    busy,
    failed,
    submit,
    cancel,
    check,
    reset,
  };
}

/** The Detect Settings controls of `AccountFields` for a form. */
export function detectControls(form: AccountForm): DetectControls {
  return {
    state: form.detect,
    onDetect: form.runDetect,
    onStop: form.stopDetect,
    onConfirm: form.confirmLookup,
    onUse: form.useLookup,
  };
}

/** "Signing in to mail.example.com, then checking that it can send. Nothing is saved yet." */
export function checkingText(draft: AccountDraft): string {
  return `Signing in to ${incomingHost(draft)}, then checking that it can send. Nothing is saved yet.`;
}
