/**
 * Sign In With A Passkey on the sign-in page (design/mockups/passkeys.html, view 1; D2,
 * D17, D18, D23): the button, and the browser's autofill list on the email field where the
 * browser has it (conditional mediation).
 *
 * No address is asked first: the passkey says whose account it is. Every refusal by the
 * server reads the same (D18). An expired or evicted challenge is never a failed sign-in:
 * the autofill request is re-armed with a fresh one before it runs out, and quietly after
 * any refusal of a challenge. "Took too long" is said only after the button was pressed.
 */

import { useEffect, useRef, useState } from "react";

import type { PasskeySignInResult, PasskeysClient } from "../api/passkeyTypes.ts";
import type { PendingSignIn, SessionUser } from "../api/types.ts";
import type { RequestOptionsJSON } from "./wire.ts";
import {
  abortPasskeyRequest,
  autofillSupported,
  getPasskey,
  passkeysSupported,
  WebAuthnError,
} from "./webauthn.ts";

export type PasskeyNotice =
  | { kind: "cancelled" }
  | { kind: "expired" }
  | { kind: "refused" }
  | { kind: "throttled"; seconds: number }
  | { kind: "wrongAddress"; rpId: string; here: string }
  | { kind: "network" };

export interface PasskeySignIn {
  /** Show the button (the browser has passkeys and the server offers them). */
  offered: boolean;
  /** The email field offers passkeys in the browser's list. */
  autofill: boolean;
  /** The button was pressed and the browser's window is open. */
  waiting: boolean;
  /** Pressing again waits until this time (ms), after too many attempts. */
  blockedUntil: number | null;
  notice: PasskeyNotice | null;
  start: () => void;
  clearNotice: () => void;
}

/** A conditional request is renewed this long before its challenge runs out. */
const RENEW_EARLY_MS = 30_000;
const MIN_RENEW_MS = 30_000;

export function usePasskeySignIn(
  client: PasskeysClient,
  onSignedIn: (user: SessionUser) => void,
  onTwoStep: (pending: PendingSignIn) => void,
  enabled = true,
): PasskeySignIn {
  const [offered, setOffered] = useState(false);
  const [autofill, setAutofill] = useState(false);
  const [waiting, setWaiting] = useState(false);
  const [notice, setNotice] = useState<PasskeyNotice | null>(null);
  const [blockedUntil, setBlockedUntil] = useState<number | null>(null);
  /** Bumped by every new request: an older one that ends later is ignored. */
  const generation = useRef(0);
  const alive = useRef(true);
  const autofillOn = useRef(false);
  const renewTimer = useRef<number | null>(null);
  /** When the armed challenge should be renewed (ms); a hidden tab may delay the timer. */
  const renewDue = useRef<number | null>(null);
  const done = useRef({ onSignedIn, onTwoStep });
  useEffect(() => {
    done.current = { onSignedIn, onTwoStep };
  });

  /** Read through a function: the value changes while a request waits. */
  const isAlive = () => alive.current;
  const isCurrent = (mine: number) => mine === generation.current && alive.current;

  const clearRenew = () => {
    if (renewTimer.current !== null) window.clearTimeout(renewTimer.current);
    renewTimer.current = null;
  };

  /** Ends with a session or a pending sign-in: hands over to the page. */
  const finished = (result: PasskeySignInResult): boolean => {
    if (result.kind !== "ok" && result.kind !== "twoStep") return false;
    // The page is left: no more requests from here.
    alive.current = false;
    autofillOn.current = false;
    clearRenew();
    if (result.kind === "ok") done.current.onSignedIn(result.user);
    else done.current.onTwoStep(result.pending);
    return true;
  };

  const block = (seconds: number) => {
    setBlockedUntil(Date.now() + seconds * 1000);
    setNotice({ kind: "throttled", seconds });
  };

  /** Arms the email field's autofill list with a fresh challenge (and keeps it fresh). */
  const arm = async (fresh?: RequestOptionsJSON): Promise<void> => {
    if (!autofillOn.current || !alive.current) return;
    clearRenew();
    const mine = ++generation.current;
    let options = fresh;
    if (!options) {
      let begun;
      try {
        begun = await client.signInBegin();
      } catch {
        return;
      }
      if (!isCurrent(mine)) return;
      if (begun.kind === "unavailable") {
        setOffered(false);
        return;
      }
      if (begun.kind !== "ok") return;
      options = begun.options;
    }
    const lifetime = options.timeout;
    const renewIn = Math.max(MIN_RENEW_MS, lifetime - RENEW_EARLY_MS);
    renewDue.current = Date.now() + renewIn;
    renewTimer.current = window.setTimeout(() => {
      void armRef.current();
    }, renewIn);
    let credential;
    try {
      credential = await getPasskey(options, "conditional");
    } catch {
      // Stopped by the button, a renewal or leaving the page: nothing to say. Refused
      // by the browser (another address, no passkey there): the list stays without
      // passkeys, and the button says why when pressed. Never retried in a loop.
      return;
    }
    if (!isCurrent(mine)) return;
    clearRenew();
    renewDue.current = null;
    setNotice(null);
    // The pick is being checked: the button waits too, so pressing it cannot open a second
    // browser window that a re-arm would then close (passkeysweb-cr M1).
    setWaiting(true);
    let result: PasskeySignInResult;
    try {
      result = await client.signInFinish(credential);
    } catch {
      if (!isCurrent(mine)) return;
      setWaiting(false);
      setNotice({ kind: "network" });
      void armRef.current();
      return;
    }
    if (!isAlive() || finished(result)) return;
    // A newer request (the button) owns the page now: say nothing and do not re-arm.
    if (!isCurrent(mine)) return;
    setWaiting(false);
    switch (result.kind) {
      case "refused":
        setNotice({ kind: "refused" });
        break;
      case "throttled":
        block(result.retryAfterSeconds);
        break;
      case "unavailable":
        setOffered(false);
        return;
      case "challengeExpired":
        break;
    }
    void armRef.current();
  };
  const armRef = useRef<(fresh?: RequestOptionsJSON) => Promise<void>>(() => Promise.resolve());
  useEffect(() => {
    armRef.current = arm;
  });

  // On arrival: does the server offer passkeys, and does the browser have autofill?
  useEffect(() => {
    const gen = generation;
    alive.current = true;
    if (!enabled || !passkeysSupported()) return;
    let stop = false;
    const stopped = () => stop;
    const look = async () => {
      let begun;
      try {
        begun = await client.signInBegin();
      } catch {
        if (!stopped()) setOffered(true);
        return;
      }
      if (stopped() || begun.kind === "unavailable") return;
      setOffered(true);
      if (begun.kind !== "ok") return;
      if (!(await autofillSupported()) || stopped()) return;
      autofillOn.current = true;
      setAutofill(true);
      void armRef.current(begun.options);
    };
    void look();
    return () => {
      stop = true;
      alive.current = false;
      autofillOn.current = false;
      gen.current++;
      if (renewTimer.current !== null) window.clearTimeout(renewTimer.current);
      renewTimer.current = null;
      abortPasskeyRequest();
    };
  }, [client, enabled]);

  // Background tabs delay timers: coming back to the page renews a challenge that is due.
  useEffect(() => {
    const onVisible = () => {
      if (document.visibilityState !== "visible") return;
      const due = renewDue.current;
      if (due !== null && Date.now() >= due) void armRef.current();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, []);

  // Pressing again is allowed once a throttle runs out, and the autofill list is armed
  // again (a throttled begin left it without passkeys).
  useEffect(() => {
    if (blockedUntil === null) return;
    const timer = window.setTimeout(
      () => {
        setBlockedUntil(null);
        setNotice((n) => (n?.kind === "throttled" ? null : n));
        void armRef.current();
      },
      Math.max(0, blockedUntil - Date.now()),
    );
    return () => {
      window.clearTimeout(timer);
    };
  }, [blockedUntil]);

  const press = async () => {
    const mine = ++generation.current;
    clearRenew();
    setWaiting(true);
    setNotice(null);
    let next: PasskeyNotice | null = null;
    try {
      const begun = await client.signInBegin();
      if (!isCurrent(mine)) return;
      if (begun.kind === "unavailable") {
        setOffered(false);
        return;
      }
      if (begun.kind === "throttled") {
        block(begun.retryAfterSeconds);
        return;
      }
      const pressedAt = Date.now();
      const timeout = begun.options.timeout;
      let credential;
      try {
        credential = await getPasskey(begun.options);
      } catch (err: unknown) {
        if (!isAlive()) return;
        const problem = err instanceof WebAuthnError ? err.problem : "failed";
        if (problem === "aborted") return;
        if (problem === "wrongAddress")
          next = {
            kind: "wrongAddress",
            rpId: begun.options.rpId,
            here: window.location.host,
          };
        else if (problem === "cancelled" && Date.now() - pressedAt >= timeout)
          next = { kind: "expired" };
        else next = { kind: "cancelled" };
        return;
      }
      const result = await client.signInFinish(credential);
      if (!isAlive() || finished(result)) return;
      switch (result.kind) {
        case "refused":
          next = { kind: "refused" };
          break;
        case "challengeExpired":
          next = { kind: "expired" };
          break;
        case "throttled":
          block(result.retryAfterSeconds);
          break;
        case "unavailable":
          setOffered(false);
          return;
      }
    } catch {
      next = { kind: "network" };
    } finally {
      if (isAlive()) {
        setWaiting(false);
        if (next) setNotice(next);
        void arm();
      }
    }
  };

  return {
    offered,
    autofill,
    waiting,
    blockedUntil,
    notice,
    start: () => {
      if (waiting || blockedUntil !== null) return;
      void press();
    },
    clearNotice: () => {
      setNotice(null);
    },
  };
}
