/**
 * A security key or passkey as the second step of a sign-in (design/mockups/passkeys.html,
 * view 2; D8, D9, D13, D30): Use Your Security Key at stage `code`, and adding the first
 * key at the set-up stage. The browser's own window does the asking; this page never
 * draws a fake prompt. Wrong keys count with wrong codes (the server's lock).
 */

import { useId, useRef, useState, type ReactNode, type SubmitEvent } from "react";

import { useClients } from "../api/clientsContext.ts";
import type { PendingSignIn, SessionUser } from "../api/types.ts";
import { rememberStep } from "../passkeys/lastStep.ts";
import {
  ADD_TEXT,
  addWrongAddress,
  guessKeyName,
  KEY_NAME_MAX,
  KEY_STEP_TEXT,
  keyCancelledText,
  keyNameError,
} from "../passkeys/text.ts";
import { createPasskey, getPasskey, WebAuthnError } from "../passkeys/webauthn.ts";
import { BusyStatus, GoLabel } from "../signin/SignInFrame.tsx";
import { Icon } from "../ui/Icon.tsx";
import { ErrorLine } from "./parts.tsx";
import { lockedMessage, NETWORK_ERROR } from "./text.ts";

type Message = { tone: "info" | "warn" | "bad"; lead?: string; text: string };

function MessageLine({ message }: { message: Message }) {
  const cls =
    message.tone === "info"
      ? "signin-info"
      : message.tone === "warn"
        ? "signin-note"
        : "signin-error";
  return (
    <p className={cls} role="alert">
      <Icon
        name={message.tone === "info" ? "info" : message.tone === "warn" ? "clock" : "alert"}
        size="sm"
      />
      <span>
        {message.lead && <b>{message.lead}</b>} {message.text}
      </span>
    </p>
  );
}

interface KeyPromptProps {
  pending: PendingSignIn;
  locked: number | null;
  lockedHelp: ReactNode;
  onLock: (seconds: number) => void;
  /** A session (or null: save recovery codes first, stage `codes`). */
  onDone: (user: SessionUser | null) => void;
  onExpired: () => void;
  onWrongStep: () => void;
  /** Keys cannot be used now (switched off meanwhile): back to what else passes. */
  onUnavailable: () => void;
  onUseCode: () => void;
  onUseRecovery: () => void;
}

/** Use Your Security Key: any usable key of the person (the server lists them). */
export function KeyPrompt({
  pending,
  locked,
  lockedHelp,
  onLock,
  onDone,
  onExpired,
  onWrongStep,
  onUnavailable,
  onUseCode,
  onUseRecovery,
}: KeyPromptProps) {
  const { passkeys } = useClients();
  const id = useId();
  const [trust, setTrust] = useState(false);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<Message | null>(null);
  const isLocked = locked !== null;
  const cancelled: Message = {
    tone: "info",
    lead: "No key was used.",
    text: keyCancelledText(pending.codeOffered, pending.appOffered),
  };

  const go = async () => {
    if (busy || isLocked) return;
    setBusy(true);
    setMessage(null);
    try {
      const begun = await passkeys.secondStepBegin();
      switch (begun.kind) {
        case "ok":
          break;
        case "throttled":
          onLock(begun.retryAfterSeconds);
          return;
        case "expired":
          onExpired();
          return;
        case "wrongStep":
          onWrongStep();
          return;
        case "unavailable":
          onUnavailable();
          return;
      }
      const pressedAt = Date.now();
      let credential;
      try {
        credential = await getPasskey(begun.options);
      } catch (err: unknown) {
        const problem = err instanceof WebAuthnError ? err.problem : "failed";
        if (problem === "aborted") return;
        if (problem === "cancelled" && Date.now() - pressedAt >= begun.options.timeout)
          setMessage({
            tone: "warn",
            lead: "That took too long.",
            text: "Press Use Security Key again.",
          });
        else if (problem === "wrongAddress")
          setMessage({
            tone: "warn",
            lead: `Keys work only at https://${begun.options.rpId}.`,
            text: "Open WeMailIt at that address to use your key, or use a code here.",
          });
        else setMessage(cancelled);
        return;
      }
      const result = await passkeys.secondStepFinish(
        credential,
        pending.trustBrowserOffered && trust,
      );
      switch (result.kind) {
        case "ok":
          rememberStep("key");
          onDone(result.user);
          return;
        case "refused":
          setMessage({ tone: "bad", text: KEY_STEP_TEXT.refused });
          return;
        case "challengeExpired":
          setMessage({ tone: "warn", text: KEY_STEP_TEXT.expired });
          return;
        case "throttled":
          onLock(result.retryAfterSeconds);
          return;
        case "expired":
          onExpired();
          return;
        case "wrongStep":
          onWrongStep();
          return;
        case "unavailable":
          onUnavailable();
          return;
      }
    } catch {
      setMessage({ tone: "bad", text: NETWORK_ERROR });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="auth-form">
      {isLocked ? (
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          <span>{lockedMessage(locked)}</span>
        </p>
      ) : (
        message && <MessageLine message={message} />
      )}
      {isLocked && lockedHelp}
      <p className="help">{KEY_STEP_TEXT.lead}</p>
      {pending.trustBrowserOffered && (
        <div className="check">
          <input
            type="checkbox"
            id={`${id}-trust`}
            checked={trust}
            disabled={isLocked || busy}
            aria-describedby={`${id}-trust-help`}
            onChange={(e) => {
              setTrust(e.target.checked);
            }}
          />
          <label htmlFor={`${id}-trust`}>Trust This Browser For 30 Days</label>
          <p className="help" id={`${id}-trust-help`}>
            Skips the second step on this browser, not the password. Do not choose this on a shared
            computer.
          </p>
        </div>
      )}
      <button
        type="button"
        className="btn btn-primary btn-block signin-go"
        disabled={busy || isLocked}
        aria-busy={busy}
        onClick={() => {
          void go();
        }}
      >
        {busy ? (
          <GoLabel busy label="Use Security Key" busyLabel="Waiting For Your Key…" />
        ) : (
          <>
            <span>Use Security Key</span>
            <Icon name="usbKey" />
          </>
        )}
      </button>
      {busy && (
        <p className="signin-busy-note" role="status">
          <Icon name="info" size="sm" />
          <span>{KEY_STEP_TEXT.waitingStatus}</span>
        </p>
      )}
      <div className="row-links">
        {pending.appOffered && (
          <button type="button" className="link-btn" disabled={busy} onClick={onUseCode}>
            Use A Code Instead
          </button>
        )}
        {pending.codeOffered && (
          <button type="button" className="link-btn" disabled={busy} onClick={onUseRecovery}>
            Use A Recovery Code
          </button>
        )}
      </div>
    </div>
  );
}

interface SetUpKeyPromptProps {
  onAdded: () => void;
  onExpired: () => void;
  onWrongStep: () => void;
  onUnavailable: () => void;
  onLock: (seconds: number) => void;
  locked: number | null;
}

/**
 * The first key at the set-up stage (D30): always a second step only, exactly one, then
 * Save Your Recovery Codes. The challenge belongs to this pending sign-in.
 */
export function SetUpKeyPrompt({
  onAdded,
  onExpired,
  onWrongStep,
  onUnavailable,
  onLock,
  locked,
}: SetUpKeyPromptProps) {
  const { passkeys } = useClients();
  const id = useId();
  const [name, setName] = useState(() => guessKeyName(navigator.userAgent, "passkey"));
  const [nameError, setNameError] = useState<string | null>(null);
  const [message, setMessage] = useState<Message | null>(null);
  const [busy, setBusy] = useState(false);
  const [tried, setTried] = useState(false);
  const nameRef = useRef<HTMLInputElement>(null);
  const isLocked = locked !== null;

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy || isLocked) return;
    const problem = keyNameError(name);
    if (problem) {
      setNameError(problem);
      nameRef.current?.focus();
      return;
    }
    setNameError(null);
    setMessage(null);
    setBusy(true);
    try {
      const begun = await passkeys.setUpBegin(name.trim());
      switch (begun.kind) {
        case "ok":
          break;
        case "invalid":
          setNameError(begun.message);
          nameRef.current?.focus();
          return;
        case "throttled":
          onLock(begun.retryAfterSeconds);
          return;
        case "expired":
          onExpired();
          return;
        case "wrongStep":
          onWrongStep();
          return;
        case "unavailable":
          onUnavailable();
          return;
      }
      const pressedAt = Date.now();
      let credential;
      try {
        credential = await createPasskey(begun.options, "key");
      } catch (err: unknown) {
        const p = err instanceof WebAuthnError ? err.problem : "failed";
        if (p === "aborted") return;
        setTried(true);
        setMessage(
          p === "cancelled"
            ? Date.now() - pressedAt >= begun.options.timeout
              ? { tone: "warn", text: ADD_TEXT.expired }
              : { tone: "info", text: ADD_TEXT.cancelled }
            : p === "alreadyAdded"
              ? { tone: "bad", text: ADD_TEXT.already }
              : p === "wrongAddress"
                ? { tone: "bad", text: addWrongAddress(begun.options.rp.id) }
                : { tone: "bad", text: ADD_TEXT.failed },
        );
        return;
      }
      const result = await passkeys.setUpFinish(credential);
      switch (result.kind) {
        case "ok":
          rememberStep("key");
          onAdded();
          return;
        case "refused":
          setTried(true);
          setMessage({ tone: "bad", text: ADD_TEXT.failed });
          return;
        case "challengeExpired":
          setTried(true);
          setMessage({ tone: "warn", text: ADD_TEXT.expired });
          return;
        case "throttled":
          onLock(result.retryAfterSeconds);
          return;
        case "expired":
          onExpired();
          return;
        case "wrongStep":
          onWrongStep();
          return;
        case "unavailable":
          onUnavailable();
          return;
      }
    } catch {
      setMessage({ tone: "bad", text: NETWORK_ERROR });
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      className="auth-form"
      noValidate
      aria-label="Add A Security Key"
      onSubmit={(e) => {
        void submit(e);
      }}
    >
      <p className="help">{ADD_TEXT.lead}</p>
      <div className="field">
        <label htmlFor={`${id}-name`}>Name</label>
        <input
          ref={nameRef}
          className="input"
          id={`${id}-name`}
          value={name}
          maxLength={KEY_NAME_MAX}
          disabled={busy}
          aria-invalid={Boolean(nameError)}
          aria-describedby={`${id}-name-help${nameError ? ` ${id}-name-err` : ""}`}
          onChange={(e) => {
            setName(e.target.value);
            setNameError(null);
          }}
        />
        <p className="help" id={`${id}-name-help`}>
          {ADD_TEXT.nameHelp}
        </p>
        <ErrorLine id={`${id}-name-err`} message={nameError} />
      </div>
      {isLocked ? (
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          <span>{lockedMessage(locked)}</span>
        </p>
      ) : (
        message && <MessageLine message={message} />
      )}
      <button
        type="submit"
        className="btn btn-primary btn-block signin-go"
        disabled={busy || isLocked}
        aria-busy={busy}
      >
        <GoLabel busy={busy} label={tried ? "Try Again" : "Continue"} busyLabel="Waiting…" />
      </button>
      <BusyStatus busy={busy} text={ADD_TEXT.waiting} />
    </form>
  );
}
