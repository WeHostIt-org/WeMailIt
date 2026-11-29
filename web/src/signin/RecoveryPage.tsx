import { useEffect, useRef, useState, type SubmitEvent } from "react";

import { useAuthClient } from "../api/clientsContext.ts";
import type { PendingSignIn, SessionUser } from "../api/types.ts";
import { describedBy } from "../setup/aria.ts";
import { FieldError } from "../setup/controls.tsx";
import { Icon } from "../ui/Icon.tsx";
import { BusyStatus, GoLabel, SignInFrame, StepLine } from "./SignInFrame.tsx";
import { throttleMessage } from "./signInText.ts";

interface RecoveryPageProps {
  onSignedIn: (user: SessionUser) => void;
  /** The password was right and two-step verification is needed. */
  onTwoStep: (pending: PendingSignIn) => void;
}

/**
 * The administrator recovery sign-in at `/recovery` (`POST /auth/recovery`): an
 * administrator's email address and local password, even when Local Accounts is off.
 * Deliberately not linked from the sign-in page. The session it opens is short.
 */
export function RecoveryPage({ onSignedIn, onTwoStep }: RecoveryPageProps) {
  const auth = useAuthClient();
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [attempted, setAttempted] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [blockedUntil, setBlockedUntil] = useState<number | null>(null);
  const emailRef = useRef<HTMLInputElement>(null);
  const passwordRef = useRef<HTMLInputElement>(null);
  const errorRef = useRef<HTMLParagraphElement>(null);

  useEffect(() => {
    if (blockedUntil === null) return;
    const timer = window.setTimeout(
      () => {
        setBlockedUntil(null);
        setFormError(null);
      },
      Math.max(0, blockedUntil - Date.now()),
    );
    return () => {
      window.clearTimeout(timer);
    };
  }, [blockedUntil]);

  const emailError = email.trim() ? undefined : "Enter the administrator's email address.";
  const passwordError = password ? undefined : "Enter the administrator password.";

  const submit = async (e: SubmitEvent) => {
    e.preventDefault();
    if (busy || blockedUntil !== null) return;
    setAttempted(true);
    if (emailError) {
      emailRef.current?.focus();
      return;
    }
    if (passwordError) {
      passwordRef.current?.focus();
      return;
    }
    setBusy(true);
    setFormError(null);
    try {
      const result = await auth.recover(email.trim(), password);
      switch (result.kind) {
        case "ok":
          onSignedIn(result.user);
          return;
        case "twoStep":
          onTwoStep(result.pending);
          return;
        case "invalid":
        case "notAvailable":
          setFormError(
            "The email address or password is not right, or the account is not an administrator.",
          );
          break;
        case "throttled":
          setBlockedUntil(Date.now() + result.retryAfterSeconds * 1000);
          setFormError(throttleMessage(result.retryAfterSeconds));
          break;
      }
    } catch {
      setFormError("Cannot reach the server. Check your connection and try again.");
    } finally {
      setBusy(false);
    }
    setPassword("");
    setAttempted(false);
    window.setTimeout(() => errorRef.current?.focus(), 0);
  };

  const shownEmailError = attempted ? emailError : undefined;
  const shownPasswordError = attempted ? passwordError : undefined;

  return (
    <SignInFrame label="Administrator Recovery">
      <section className="signin signin--live" aria-labelledby="recovery-title">
        <StepLine warn>Administrator Recovery</StepLine>
        <h1 className="signin-title" id="recovery-title">
          Administrator Recovery
        </h1>
        <p className="host">{window.location.host}</p>
        <form
          method="post"
          noValidate
          aria-labelledby="recovery-title"
          onSubmit={(e) => {
            void submit(e);
          }}
        >
          <p className="signin-note">
            <Icon name="info" size="sm" />
            <span>
              For administrators when the usual sign-in does not work. Use the administrator's email
              address and WeMailIt password. The session ends after 15 minutes without activity, and
              every attempt is recorded.
            </span>
          </p>
          <div className="field">
            <label htmlFor="recovery-email">Email Address</label>
            <input
              ref={emailRef}
              className="input"
              id="recovery-email"
              type="email"
              autoComplete="username"
              spellCheck={false}
              value={email}
              aria-invalid={Boolean(shownEmailError)}
              aria-describedby={describedBy(shownEmailError && "recovery-email-err")}
              onChange={(e) => {
                setEmail(e.target.value);
                setFormError(null);
              }}
            />
            <FieldError id="recovery-email-err" message={shownEmailError} />
          </div>
          <div className="field">
            <label htmlFor="recovery-password">Password</label>
            <input
              ref={passwordRef}
              className="input"
              id="recovery-password"
              type="password"
              autoComplete="current-password"
              value={password}
              aria-invalid={Boolean(shownPasswordError)}
              aria-describedby={describedBy(shownPasswordError && "recovery-password-err")}
              onChange={(e) => {
                setPassword(e.target.value);
                setFormError(null);
              }}
            />
            <FieldError id="recovery-password-err" message={shownPasswordError} />
          </div>
          {formError && (
            <p ref={errorRef} className="signin-error" role="alert" tabIndex={-1}>
              <Icon name="alert" size="sm" />
              {formError}
            </p>
          )}
          <button
            type="submit"
            className="btn btn-primary btn-block signin-go"
            disabled={busy || blockedUntil !== null}
            aria-busy={busy}
          >
            <GoLabel busy={busy} label="Sign In" busyLabel="Signing In…" />
          </button>
          <BusyStatus busy={busy} text="Signing in. Checking the email address and password." />
        </form>
      </section>
    </SignInFrame>
  );
}
