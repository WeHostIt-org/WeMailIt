/**
 * Choose a new WeMailIt password with a one-time link (Reset WeMailIt Password,
 * design/mockups/admin-password-reset.html view 5). The link is `/set-password#<token>`:
 * the token stays after `#`, so it is never sent in a request line or a Referer. It is read
 * once, then removed from the address bar. Setting the password does not sign in (D3):
 * every session ends and the person signs in with the new password and their second step.
 */

import { useEffect, useRef, useState, type SubmitEvent } from "react";

import type { PasswordLinkInfo, PasswordLinksClient } from "../api/passwordLinks.ts";
import { describedBy } from "../setup/aria.ts";
import { charCount } from "../setup/web/model.ts";
import { FieldError } from "../setup/controls.tsx";
import { Icon } from "../ui/Icon.tsx";
import { BusyStatus, GoLabel, SignInFrame, StepLine } from "./SignInFrame.tsx";

export const SET_PASSWORD_PATH = "/set-password";

/** Reads the token from the address once and removes it. */
function takeToken(): string {
  const token = window.location.hash.replace(/^#/, "");
  if (token) window.history.replaceState(null, "", SET_PASSWORD_PATH);
  return /^[A-Za-z0-9_-]{20,128}$/.test(token) ? token : "";
}

const NOT_REACHED =
  "The WeMailIt server could not be reached. What you typed is kept, and the link was not used. Try again.";

type Stage =
  | { kind: "checking" }
  | { kind: "bad" }
  | { kind: "ready"; link: PasswordLinkInfo }
  | { kind: "done"; email: string };

/** Characters as the server counts them. */
const length = charCount;

export function SetPasswordPage({
  client,
  token: tokenProp,
  onSignIn,
}: {
  client: PasswordLinksClient;
  /** Injected in tests; defaults to the address's `#…`. */
  token?: string;
  /** Go To Sign In / Sign In. */
  onSignIn: () => void;
}) {
  const [token] = useState(() => tokenProp ?? takeToken());
  const [stage, setStage] = useState<Stage>(() => (token ? { kind: "checking" } : { kind: "bad" }));
  const [password, setPassword] = useState("");
  const [again, setAgain] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [againError, setAgainError] = useState<string | null>(null);
  const [formError, setFormError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  /** Checking the link: bumped by Try Again after the server was not reached. */
  const [attempt, setAttempt] = useState(0);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const newRef = useRef<HTMLInputElement>(null);
  const againRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!token) return;
    let cancelled = false;
    void client.checkLink(token).then((r) => {
      if (cancelled) return;
      if (r.kind === "ok") {
        setFormError(null);
        setStage({ kind: "ready", link: r.value });
      } else if (r.kind === "failed" && r.failure.code === "network") setFormError(NOT_REACHED);
      else if (r.kind === "failed" && r.failure.code === "rate_limited")
        setFormError(r.failure.message);
      else setStage({ kind: "bad" });
    });
    return () => {
      cancelled = true;
    };
  }, [client, token, attempt]);

  useEffect(() => {
    titleRef.current?.focus();
  }, [stage.kind]);

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy || stage.kind !== "ready") return;
    setError(null);
    setAgainError(null);
    setFormError(null);
    // The two the browser can see are said at once (the server checks them all).
    let first: HTMLInputElement | null = null;
    if (length(password) < 12) {
      setError(
        password.length === 0
          ? "Enter a new password."
          : `Use at least 12 characters. This has ${String(length(password))}.`,
      );
      first = newRef.current;
    }
    if (password !== again) {
      setAgainError("The two passwords are not the same.");
      first ??= againRef.current;
    }
    if (first) {
      first.focus();
      return;
    }
    setBusy(true);
    const r = await client.setPassword(token, password);
    setBusy(false);
    if (r.kind === "ok") {
      setPassword("");
      setAgain("");
      setStage({ kind: "done", email: stage.link.email });
      return;
    }
    if (r.kind !== "failed") return;
    const f = r.failure;
    const field = f.fields.find((p) => p.field === "password");
    if (field) {
      setError(field.message);
      newRef.current?.focus();
    } else if (f.code === "not_found") setStage({ kind: "bad" });
    else if (f.code === "network") setFormError(NOT_REACHED);
    else if (f.code === "rate_limited") setFormError(f.message);
    else setFormError("The password could not be set right now. Try again in a moment.");
  };

  const title =
    stage.kind === "done"
      ? "Your Password Is Set"
      : stage.kind === "bad"
        ? "This Link Cannot Be Used"
        : "Choose A New Password";

  return (
    <SignInFrame label="Choose A New Password">
      <section className="signin signin--live" aria-labelledby="setpw-title">
        <StepLine>WeMailIt Password</StepLine>
        <h1 className="signin-title" id="setpw-title" tabIndex={-1} ref={titleRef}>
          {title}
        </h1>
        <p className="host">{window.location.host}</p>
        {stage.kind === "checking" && !formError && (
          <p className="signin-note" role="status">
            <Icon name="loader" size="sm" />
            <span>Checking the link…</span>
          </p>
        )}
        {stage.kind === "checking" && formError && (
          <>
            <p className="signin-error" role="alert">
              <Icon name="alert" size="sm" />
              {formError}
            </p>
            <button
              type="button"
              className="btn btn-primary btn-block signin-go"
              onClick={() => {
                setFormError(null);
                setAttempt((n) => n + 1);
              }}
            >
              Try Again
            </button>
          </>
        )}
        {stage.kind === "bad" && (
          <>
            <p className="signin-note">
              <Icon name="info" size="sm" />
              <span>
                It may have been used already, have expired after 24 hours, or been replaced by a
                newer link. Nothing was changed. Ask your administrator for a new link.
              </span>
            </p>
            <p className="signin-note">
              <span>If you know your password, sign in as usual.</span>
            </p>
            <button type="button" className="btn btn-secondary btn-block" onClick={onSignIn}>
              Go To Sign In
            </button>
          </>
        )}
        {stage.kind === "done" && (
          <>
            <p className="signin-note" role="status">
              <Icon name="checkCircle" size="sm" />
              <span>
                Your WeMailIt password for <b>{stage.email}</b> is set. You were signed out
                everywhere. Sign in with your new password, then your second step if you use one.
              </span>
            </p>
            <p className="signin-note">
              <span>Your mailbox password in Mailcow has not changed.</span>
            </p>
            <button
              type="button"
              className="btn btn-primary btn-block signin-go"
              onClick={onSignIn}
            >
              Sign In
            </button>
          </>
        )}
        {stage.kind === "ready" && (
          <form
            method="post"
            noValidate
            aria-labelledby="setpw-title"
            onSubmit={(e) => {
              void submit(e);
            }}
          >
            <p className="signin-note">
              <Icon name="info" size="sm" />
              <span>
                For your WeMailIt account <b>{stage.link.email}</b>. Your administrator made this
                link; it works once. Nobody else sees the password you choose.
              </span>
            </p>
            <input type="email" autoComplete="username" value={stage.link.email} readOnly hidden />
            <div className="field">
              <label htmlFor="setpw-new">New Password</label>
              <input
                ref={newRef}
                className="input"
                id="setpw-new"
                type="password"
                autoComplete="new-password"
                value={password}
                disabled={busy}
                aria-invalid={Boolean(error)}
                aria-describedby={describedBy("setpw-new-help", error && "setpw-new-err")}
                onChange={(e) => {
                  setPassword(e.target.value);
                  setError(null);
                }}
              />
              <p className="help" id="setpw-new-help">
                At least 12 characters, and not your email address.
              </p>
              <FieldError id="setpw-new-err" message={error ?? undefined} />
            </div>
            <div className="field">
              <label htmlFor="setpw-again">Type It Again</label>
              <input
                ref={againRef}
                className="input"
                id="setpw-again"
                type="password"
                autoComplete="new-password"
                value={again}
                disabled={busy}
                aria-invalid={Boolean(againError)}
                aria-describedby={describedBy(againError && "setpw-again-err")}
                onChange={(e) => {
                  setAgain(e.target.value);
                  setAgainError(null);
                }}
              />
              <FieldError id="setpw-again-err" message={againError ?? undefined} />
            </div>
            {formError && (
              <p className="signin-error" role="alert" id="setpw-form-err">
                <Icon name="alert" size="sm" />
                {formError}
              </p>
            )}
            <button
              type="submit"
              className="btn btn-primary btn-block signin-go"
              disabled={busy}
              aria-busy={busy}
              aria-describedby={formError ? "setpw-form-err" : undefined}
            >
              <GoLabel
                busy={busy}
                label={formError === NOT_REACHED ? "Try Again" : "Set Password"}
                busyLabel="Setting Password…"
              />
            </button>
            <BusyStatus busy={busy} text="Setting your password…" />
          </form>
        )}
      </section>
    </SignInFrame>
  );
}
