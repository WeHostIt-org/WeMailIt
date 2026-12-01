/**
 * Choose a new mailbox password with a one-time link (Administration · Mailcow → Reset
 * Password or Add Mailbox). The link is `/mailbox-password#<token>`: the token stays
 * after `#`, so it is never sent in a request line or a Referer. It is read once, then
 * removed from the address bar. The password goes to WeMailIt, which sets it in Mailcow
 * and keeps neither the password nor the link.
 */

import { useEffect, useRef, useState, type SubmitEvent } from "react";

import type { LinkInfo, MailcowClient } from "../api/mailcow.ts";
import { describedBy } from "../setup/aria.ts";
import { FieldError } from "../setup/controls.tsx";
import { Icon } from "../ui/Icon.tsx";
import { BusyStatus, GoLabel, SignInFrame, StepLine } from "./SignInFrame.tsx";

export const MAILBOX_PASSWORD_PATH = "/mailbox-password";

/** Reads the token from the address once and removes it. */
function takeToken(): string {
  const token = window.location.hash.replace(/^#/, "");
  if (token) window.history.replaceState(null, "", MAILBOX_PASSWORD_PATH);
  return /^[A-Za-z0-9_-]{20,128}$/.test(token) ? token : "";
}

type Stage =
  | { kind: "checking" }
  | { kind: "bad" }
  | { kind: "ready"; link: LinkInfo }
  | { kind: "done"; mailbox: string };

export function MailboxPasswordPage({
  client,
  token: tokenProp,
}: {
  client: MailcowClient;
  /** Injected in tests; defaults to the address's `#…`. */
  token?: string;
}) {
  const [token] = useState(() => tokenProp ?? takeToken());
  const [stage, setStage] = useState<Stage>(() => (token ? { kind: "checking" } : { kind: "bad" }));
  const [password, setPassword] = useState("");
  const [again, setAgain] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [againError, setAgainError] = useState<string | null>(null);
  const [formError, setFormError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const titleRef = useRef<HTMLHeadingElement>(null);

  useEffect(() => {
    if (!token) return;
    let cancelled = false;
    void client.checkLink(token).then((r) => {
      if (cancelled) return;
      if (r.kind === "ok") setStage({ kind: "ready", link: r.value });
      else if (r.kind === "failed" && r.failure.code === "network")
        // The link was taken out of the address bar, so a reload would lose it.
        setFormError(
          "The WeMailIt server could not be reached. Open the link you were given again to try again.",
        );
      else setStage({ kind: "bad" });
    });
    return () => {
      cancelled = true;
    };
  }, [client, token]);

  useEffect(() => {
    titleRef.current?.focus();
  }, [stage.kind]);

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy || stage.kind !== "ready") return;
    setError(null);
    setAgainError(null);
    setFormError(null);
    if (password.length === 0) {
      setError("Enter a new password.");
      return;
    }
    if (password !== again) {
      setAgainError("The two passwords are not the same.");
      return;
    }
    setBusy(true);
    const r = await client.setPassword(token, password);
    setBusy(false);
    if (r.kind === "ok") {
      setPassword("");
      setAgain("");
      setStage({ kind: "done", mailbox: stage.link.mailbox });
      return;
    }
    if (r.kind !== "failed") return;
    const f = r.failure;
    const field = f.fields.find((p) => p.field === "password");
    if (field) setError(field.message);
    else if (f.code === "not_found") setStage({ kind: "bad" });
    // Only wording meant for the mailbox owner: never administrator or setup details.
    else if (f.code === "mailcow_outcome_unknown")
      setFormError(
        "The mail server did not answer, so it is not known whether your new password was set. Try signing in with it. If that does not work, ask your administrator for a new link.",
      );
    else if (f.code === "network")
      setFormError(
        "WeMailIt did not answer, so it is not known whether your new password was set. Try signing in with it. If that does not work, try again here or ask your administrator for a new link.",
      );
    else if (
      f.code === "mail_server_unavailable" ||
      f.code === "mailcow_refused" ||
      f.code === "rate_limited"
    )
      setFormError(f.message);
    else
      setFormError("The mail server cannot take a new password right now. Ask your administrator.");
  };

  return (
    <SignInFrame label="Choose A Mailbox Password">
      <section className="signin signin--live" aria-labelledby="mbpw-title">
        <StepLine>Mailbox Password</StepLine>
        <h1 className="signin-title" id="mbpw-title" tabIndex={-1} ref={titleRef}>
          {stage.kind === "done"
            ? "Password Set"
            : stage.kind === "bad"
              ? "This Link Does Not Work"
              : "Choose A Mailbox Password"}
        </h1>
        <p className="host">{window.location.host}</p>
        {stage.kind === "checking" && !formError && (
          <p className="signin-note" role="status">
            <Icon name="loader" size="sm" />
            <span>Checking the link…</span>
          </p>
        )}
        {stage.kind === "bad" && (
          <p className="signin-note">
            <Icon name="info" size="sm" />
            <span>
              The link was already used, has run out (links work for 24 hours), was withdrawn or was
              copied only in part. Ask your administrator for a new one.
            </span>
          </p>
        )}
        {stage.kind === "done" && (
          <p className="signin-note" role="status">
            <Icon name="checkCircle" size="sm" />
            <span>
              The new password for <b>{stage.mailbox}</b> is set. Sign in to your mail apps with it;
              the mail server may take a few minutes to let you in. This link no longer works.
            </span>
          </p>
        )}
        {stage.kind === "ready" && (
          <form
            method="post"
            noValidate
            aria-labelledby="mbpw-title"
            onSubmit={(e) => {
              void submit(e);
            }}
          >
            <p className="signin-note">
              <Icon name="info" size="sm" />
              <span>
                For <b>{stage.link.mailbox}</b>. WeMailIt passes this password to the mail server
                and does not keep it; your administrator never sees it. The link works once.
              </span>
            </p>
            <input
              type="email"
              autoComplete="username"
              value={stage.link.mailbox}
              readOnly
              hidden
            />
            <div className="field">
              <label htmlFor="mbpw-new">New Password</label>
              <input
                className="input"
                id="mbpw-new"
                type="password"
                autoComplete="new-password"
                value={password}
                aria-invalid={Boolean(error)}
                aria-describedby={describedBy("mbpw-new-help", error && "mbpw-new-err")}
                onChange={(e) => {
                  setPassword(e.target.value);
                  setError(null);
                }}
              />
              <p className="help" id="mbpw-new-help">
                At least 12 characters. A few unrelated words work well.
              </p>
              <FieldError id="mbpw-new-err" message={error ?? undefined} />
            </div>
            <div className="field">
              <label htmlFor="mbpw-again">New Password Again</label>
              <input
                className="input"
                id="mbpw-again"
                type="password"
                autoComplete="new-password"
                value={again}
                aria-invalid={Boolean(againError)}
                aria-describedby={describedBy(againError && "mbpw-again-err")}
                onChange={(e) => {
                  setAgain(e.target.value);
                  setAgainError(null);
                }}
              />
              <FieldError id="mbpw-again-err" message={againError ?? undefined} />
            </div>
            {formError && (
              <p className="signin-error" role="alert">
                <Icon name="alert" size="sm" />
                {formError}
              </p>
            )}
            <button
              type="submit"
              className="btn btn-primary btn-block signin-go"
              disabled={busy}
              aria-busy={busy}
            >
              <GoLabel busy={busy} label="Set Password" busyLabel="Setting Password…" />
            </button>
            <BusyStatus busy={busy} text="Setting the password on the mail server." />
          </form>
        )}
        {stage.kind !== "ready" && formError && (
          <p className="signin-error" role="alert">
            <Icon name="alert" size="sm" />
            {formError}
          </p>
        )}
      </section>
    </SignInFrame>
  );
}
