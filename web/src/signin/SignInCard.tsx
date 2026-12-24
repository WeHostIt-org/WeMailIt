import { useEffect, useId, useRef, useState, type ReactNode, type SubmitEvent } from "react";

import {
  signInFailureText,
  type LoginKind,
  type LoginResult,
  type SignInMethods,
} from "../api/types.ts";
import { describedBy } from "../setup/aria.ts";
import { FieldError } from "../setup/controls.tsx";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";
import { inertProps } from "../ui/inertProps.ts";
import { BusyStatus, GoLabel, StepLine } from "./SignInFrame.tsx";
import { kindForEmail, kindHint, throttleMessage } from "./signInText.ts";

interface SignInCardProps {
  methods: SignInMethods;
  host: string;
  /** "preview": a picture of the page inside setup, not operable. */
  mode: "preview" | "live";
  onSignIn?: (kind: LoginKind, email: string, password: string) => Promise<LoginResult>;
  /** Starts single sign-on. Without it, provider buttons are not operable. */
  onSso?: (providerId: string) => void;
  /** A message for the person on arrival (for example that single sign-on did not work). */
  notice?: string | undefined;
  /**
   * Sign In With A Passkey (passkeys.html, view 1): the button, under the password form and
   * above the single sign-on buttons; its result above the form; and whether the email
   * field offers passkeys in the browser's autofill list.
   */
  passkey?: ReactNode;
  passkeyNotice?: ReactNode;
  passkeyAutofill?: boolean;
}

const KIND_LABEL: Record<LoginKind, string> = {
  mailbox: "Mail Account",
  local: "WeMailIt Account",
};

/**
 * The sign-in card: email and password (with Mail Account / WeMailIt Account when both
 * are on) and one "Sign In With <Provider>" button per single sign-on provider. Used by
 * the sign-in page and, as a preview, by First Time Setup.
 */
export function SignInCard({
  methods,
  host,
  mode,
  onSignIn,
  onSso,
  notice,
  passkey,
  passkeyNotice,
  passkeyAutofill = false,
}: SignInCardProps) {
  const live = mode === "live";
  const id = useId();
  const hasLocal = methods.local !== "off";
  const hasMailbox = methods.mailbox !== "off";
  const hasForm = hasLocal || hasMailbox;
  const both = hasLocal && hasMailbox;
  /** Guess the account type from the address only when both types can sign in. */
  const guess = both && methods.local === "on" && methods.mailbox === "on";

  const [kind, setKind] = useState<LoginKind>(
    methods.mailbox === "on" || !hasLocal ? "mailbox" : "local",
  );
  const [manual, setManual] = useState(false);
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [attempted, setAttempted] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [blockedUntil, setBlockedUntil] = useState<number | null>(null);
  const emailRef = useRef<HTMLInputElement>(null);
  const passwordRef = useRef<HTMLInputElement>(null);
  const errorRef = useRef<HTMLParagraphElement>(null);

  // Re-enable Sign In when a throttle runs out.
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

  const activeKind: LoginKind = both ? kind : hasMailbox ? "mailbox" : "local";
  const kindUnavailable = methods[activeKind] === "notAvailable";

  const emailError = !email.trim()
    ? "Enter your email address."
    : !/^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(email.trim())
      ? "Enter a full email address, such as name@example.com."
      : undefined;
  const passwordError = password ? undefined : "Enter your password.";
  const shownEmailError = attempted ? emailError : undefined;
  const shownPasswordError = attempted ? passwordError : undefined;

  const domain = email.includes("@") ? (email.split("@")[1] ?? "").toLowerCase() : "";
  const hint = kindHint(activeKind, domain, guess && !manual && Boolean(domain));

  const onEmail = (value: string) => {
    setEmail(value);
    setFormError(null);
    if (guess && !manual) {
      const d = value.includes("@") ? (value.split("@")[1] ?? "").toLowerCase() : "";
      if (d) setKind(kindForEmail(d, methods.mailboxDomains));
    }
  };

  const submit = async (e: SubmitEvent) => {
    e.preventDefault();
    if (!live || !onSignIn || busy || blockedUntil !== null) return;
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
    let result: LoginResult;
    try {
      result = await onSignIn(activeKind, email.trim(), password);
    } catch (err: unknown) {
      setBusy(false);
      setFormError(signInFailureText(err));
      return;
    }
    setBusy(false);
    switch (result.kind) {
      case "ok":
      case "twoStep":
        return;
      case "invalid":
        setPassword("");
        setAttempted(false);
        setFormError(
          activeKind === "mailbox"
            ? "The email address or mailbox password is not right."
            : "The email address or WeMailIt password is not right.",
        );
        break;
      case "throttled":
        setPassword("");
        setAttempted(false);
        setBlockedUntil(Date.now() + result.retryAfterSeconds * 1000);
        setFormError(throttleMessage(result.retryAfterSeconds));
        break;
      case "notAvailable":
        setFormError(
          `Signing in with a ${KIND_LABEL[activeKind]} is not available on this server yet.`,
        );
        break;
    }
    // Move focus to the message so it is read out and the person can act on it.
    window.setTimeout(() => errorRef.current?.focus(), 0);
  };

  const ids = {
    email: `${id}-email`,
    emailErr: `${id}-email-err`,
    hint: `${id}-hint`,
    password: `${id}-password`,
    passwordErr: `${id}-password-err`,
    formErr: `${id}-form-err`,
  };

  // The preview sits in SignInFramePreview, so it has the page's look too (no card).
  const classes = ["signin", "signin--live", hasForm ? "" : "sso-only"].filter(Boolean).join(" ");

  return (
    <div className={classes} {...(live ? {} : { inert: true })}>
      <StepLine>Welcome Back</StepLine>
      {/* In the preview a lower heading: it sits inside setup's Review step. */}
      {live ? <h1 className="signin-title">Sign In</h1> : <h3 className="signin-title">Sign In</h3>}
      <p className="host">{host}</p>
      {notice && (
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          {notice}
        </p>
      )}
      {passkeyNotice}

      {hasForm && (
        <form
          method="post"
          noValidate
          aria-label="Sign In"
          aria-busy={busy}
          onSubmit={(e) => {
            void submit(e);
          }}
        >
          {both && (
            <div className="segmented full" role="group" aria-label="Account Type">
              {(["mailbox", "local"] as const).map((k) => (
                <button
                  key={k}
                  type="button"
                  aria-pressed={activeKind === k}
                  onClick={() => {
                    setKind(k);
                    setManual(true);
                    setFormError(null);
                  }}
                >
                  {KIND_LABEL[k]}
                </button>
              ))}
            </div>
          )}
          <div className="field">
            <label htmlFor={ids.email}>Email Address</label>
            <input
              ref={emailRef}
              className="input"
              id={ids.email}
              type="email"
              placeholder="name@example.com"
              autoComplete={live ? (passkeyAutofill ? "username webauthn" : "username") : "off"}
              spellCheck={false}
              value={email}
              aria-invalid={Boolean(shownEmailError)}
              aria-describedby={describedBy(shownEmailError && ids.emailErr, ids.hint)}
              onChange={(e) => {
                onEmail(e.target.value);
              }}
            />
            <FieldError id={ids.emailErr} message={shownEmailError} />
          </div>
          <p className="kind-hint" id={ids.hint} aria-live="polite">
            {kindUnavailable ? `${KIND_LABEL[activeKind]} sign-in is not available yet.` : hint}
          </p>
          <div className="field">
            <label htmlFor={ids.password}>Password</label>
            <input
              ref={passwordRef}
              className="input"
              id={ids.password}
              type="password"
              autoComplete={live ? "current-password" : "off"}
              value={password}
              aria-invalid={Boolean(shownPasswordError)}
              aria-describedby={describedBy(shownPasswordError && ids.passwordErr)}
              onChange={(e) => {
                setPassword(e.target.value);
                setFormError(null);
              }}
            />
            <FieldError id={ids.passwordErr} message={shownPasswordError} />
          </div>
          {formError && (
            <p ref={errorRef} className="signin-error" id={ids.formErr} role="alert" tabIndex={-1}>
              <Icon name="alert" size="sm" />
              {formError}
            </p>
          )}
          {kindUnavailable ? (
            <InertButton label="Sign In" className="btn btn-primary btn-block signin-go">
              <GoLabel label="Sign In" />
            </InertButton>
          ) : (
            <button
              type="submit"
              className="btn btn-primary btn-block signin-go"
              disabled={busy || blockedUntil !== null}
              aria-busy={busy}
            >
              <GoLabel busy={busy} label="Sign In" busyLabel="Signing In…" />
            </button>
          )}
          <BusyStatus busy={busy} text="Signing in. Checking your email address and password." />
          {activeKind === "local" && (
            <div className="row-links">
              <InertButton label="Forgot Password?" className="link-btn">
                Forgot Password?
              </InertButton>
            </div>
          )}
        </form>
      )}

      {(methods.sso.length > 0 || passkey) && (
        <>
          {hasForm && <div className="or">Or</div>}
          <div className="sso-list">
            {passkey}
            {methods.sso.map((p) =>
              p.available && (onSso || !live) ? (
                <button
                  key={p.id}
                  type="button"
                  className="btn btn-secondary btn-block signin-sso"
                  onClick={() => {
                    if (live) onSso?.(p.id);
                  }}
                >
                  <Icon name="key" size="sm" />
                  Sign In With {p.name}
                </button>
              ) : (
                <button
                  key={p.id}
                  type="button"
                  className="btn btn-secondary btn-block signin-sso"
                  {...inertProps(`Sign In With ${p.name}`)}
                  onClick={(e) => {
                    e.preventDefault();
                  }}
                >
                  <Icon name="key" size="sm" />
                  Sign In With {p.name}
                </button>
              ),
            )}
          </div>
          {live && methods.sso.some((p) => !p.available) && (
            <p className="help">
              Single sign-on is not finished on this server. Ask your administrator: Administration
              → Single Sign-On says what is missing.
            </p>
          )}
        </>
      )}
    </div>
  );
}
