/**
 * "Confirm It Is You": a proof (password, mailbox password, code, recovery code, a passkey
 * or security key, or a new sign-in at the single sign-on provider) that the server keeps
 * for 8 hours on this session. Signing in counts as one, so this dialog shows only later
 * (design/mockups/fewer-confirmations.html). With two-step verification on, only a code, a
 * recovery code or a key confirms; with no app and no usable key, a recovery code only,
 * each proof using one up (design/mockups/passkeys.html, D9, D14). Single sign-on people
 * sign in at their provider again, in a window of its own.
 */

import { useEffect, useLayoutEffect, useId, useRef, useState, type SubmitEvent } from "react";

import type { PasskeysClient } from "../api/passkeyTypes.ts";
import type { AccountClient } from "../api/types.ts";
import { getPasskey, passkeysSupported, WebAuthnError } from "../passkeys/webauthn.ts";
import { formatWait } from "../signin/signInText.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { ErrorLine, OneTimeCodeField, RecoveryCodeField } from "./parts.tsx";
import type { Known } from "./proofKnown.ts";
import {
  listenForResult,
  openProviderWindow,
  smallWindow,
  type ProviderResult,
} from "./providerWindow.ts";
import {
  CODE_ERRORS,
  codeFormError,
  NETWORK_ERROR,
  normaliseRecoveryCode,
  RECOVERY_ERRORS,
} from "./text.ts";

interface ConfirmDialogProps {
  account: AccountClient;
  /** The passkey routes: with them, a usable key may confirm. */
  passkeys?: PasskeysClient | undefined;
  /** What confirms this person. */
  known: Known;
  /** What the proof is for, completing "To …, enter your WeMailIt password." */
  action: string;
  /**
   * Ask for a recovery code instead of a code (kind `code` only): this session was opened
   * with a recovery code, so the authenticator app is probably not at hand.
   */
  recoveryCode?: boolean;
  onConfirmed: () => void;
  onCancel: () => void;
}

type Mode = "typed" | "recovery" | "key" | "provider";

/** Why a sign-in at the provider did not confirm. */
function providerError(result: Exclude<ProviderResult, "confirmed">, provider: string): string {
  switch (result) {
    case "other_person":
      return `That was a different ${provider} account. Sign in with the one you use for WeMailIt.`;
    case "not_new":
      return `${provider} did not ask you to sign in, so it could not confirm it is you. Sign out at ${provider}, then try again.`;
    case "no_access":
      return `${provider} no longer gives you the access you had here. Ask your administrator if that is wrong, then reload this page.`;
    case "failed":
      return `The sign-in at ${provider} was not finished. If no window opened, allow pop-ups for this site, then try again.`;
  }
}

function codesLeftText(n: number): string {
  return `You have ${String(n)} recovery code${n === 1 ? "" : "s"} left. After adding a key or an app, make new codes on Account Security.`;
}

export function ConfirmDialog({
  account,
  passkeys,
  known,
  action,
  recoveryCode = false,
  onConfirmed,
  onCancel,
}: ConfirmDialogProps) {
  const id = useId();
  const { kind, providerName, hasApp, codesLeft } = known;
  const keyOk = passkeys !== undefined && known.passkeyOffered && passkeysSupported();
  const atProvider = kind === "provider";
  /** What is typed is a code, not a password. */
  const isCode = kind === "code" || (atProvider && known.codeOffered);
  /** Two-step is on, but no app and no usable key: a recovery code is the only proof. */
  const recoveryOnly = kind === "code" && !hasApp && !keyOk;
  const [mode, setMode] = useState<Mode>(() =>
    atProvider
      ? "provider"
      : isCode && !hasApp
        ? keyOk
          ? "key"
          : "recovery"
        : isCode && recoveryCode
          ? "recovery"
          : // No password can confirm here: a usable key is the way, not a field that fails.
            kind === "unavailable" && keyOk
            ? "key"
            : "typed",
  );
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  /** The provider's window is open. */
  const [waiting, setWaiting] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const isRecovery = mode === "recovery";

  const typedLead =
    kind === "password"
      ? "enter your WeMailIt password"
      : kind === "mailbox_password"
        ? "enter the password of your mailbox. WeMailIt checks it with your mail server"
        : "enter a code from your authenticator app";

  let lead: string;
  if (recoveryOnly)
    lead =
      "None of your keys can be used right now and you have no authenticator app, so confirm with a recovery code.";
  else if (mode === "provider")
    lead = waiting
      ? `Finish signing in in the ${providerName} window.`
      : `To ${action}, sign in at ${providerName} again. It opens in a ${smallWindow() ? "small window" : "new tab"}, and this page stays as it is.`;
  else if (mode === "key")
    lead = `To ${action}, use one of your passkeys or security keys. Your browser opens its own window.`;
  else if (isRecovery) lead = `To ${action}, enter one of your recovery codes. It is used up.`;
  else if (kind === "unavailable")
    lead = `To ${action}, WeMailIt has to confirm it is you. Your sign-in provider does not say when you signed in, so that is not possible with this account.`;
  else lead = `To ${action}, ${typedLead}.`;

  const fail = (message: string) => {
    setError(message);
    if (!isCode) setValue("");
    inputRef.current?.focus();
  };

  const switchTo = (next: Mode) => {
    setMode(next);
    setValue("");
    setError(null);
  };

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy) return;
    const local = isRecovery
      ? normaliseRecoveryCode(value)
        ? null
        : RECOVERY_ERRORS.empty
      : isCode
        ? codeFormError(value)
        : value
          ? null
          : "Enter your password.";
    if (local) {
      fail(local);
      return;
    }
    setBusy(true);
    try {
      const result = await account.confirm(
        isRecovery
          ? { code: normaliseRecoveryCode(value) }
          : isCode
            ? { code: value }
            : { password: value },
      );
      switch (result.kind) {
        case "ok":
          onConfirmed();
          return;
        case "incorrect":
          fail("The password is not right.");
          break;
        case "invalid":
          fail(isRecovery ? RECOVERY_ERRORS.wrong : CODE_ERRORS.wrong);
          setValue("");
          break;
        case "alreadyUsed":
          fail(CODE_ERRORS.used);
          setValue("");
          break;
        case "throttled":
          fail(`Too many attempts. Wait ${formatWait(result.retryAfterSeconds)}, then try again.`);
          break;
        case "unavailable":
          fail("Confirming is not available for this account.");
          break;
        case "expired":
          fail("Your session has ended. Sign in again.");
          break;
      }
    } catch (err: unknown) {
      fail(err instanceof Error && err.message ? err.message : NETWORK_ERROR);
    } finally {
      setBusy(false);
    }
  };

  // The provider's window says how it ended. Only the server knows whether this session is
  // confirmed; it is also asked when the person comes back to this page (the window may
  // have been unable to say so).
  const confirmed = useRef(onConfirmed);
  useEffect(() => {
    confirmed.current = onConfirmed;
  });
  // Listening starts together with the text that says so, never a moment later.
  useLayoutEffect(() => {
    if (!waiting) return;
    let over = false;
    const check = async (result: ProviderResult | null) => {
      if (result === null || result === "confirmed") {
        const security = await account.security().catch(() => null);
        if (over) return;
        if (security && security.confirm.confirmedUntil !== null) {
          over = true;
          confirmed.current();
          return;
        }
        if (result === null) return;
      }
      if (over) return;
      setWaiting(false);
      setError(providerError(result === "confirmed" ? "failed" : result, providerName));
    };
    const stop = listenForResult((result) => {
      void check(result);
    });
    const back = () => {
      void check(null);
    };
    window.addEventListener("focus", back);
    // The server forgets an unfinished sign-in after 10 minutes.
    const timer = window.setTimeout(() => {
      void check("failed");
    }, 600_000);
    return () => {
      over = true;
      stop();
      window.removeEventListener("focus", back);
      window.clearTimeout(timer);
    };
  }, [waiting, account, providerName]);

  const confirmAtProvider = async () => {
    if (busy) return;
    setError(null);
    // Opened in the click itself, or the browser blocks it.
    const opened = openProviderWindow();
    if (!opened) {
      setWaiting(false);
      setError(providerError("failed", providerName));
      return;
    }
    setBusy(true);
    try {
      const result = await account.confirmAtProvider();
      if (result.kind === "ok") {
        opened.location.replace(result.url);
        setWaiting(true);
        return;
      }
      opened.close();
      setWaiting(false);
      setError(`Too many attempts. Wait ${formatWait(result.retryAfterSeconds)}, then try again.`);
    } catch (err: unknown) {
      opened.close();
      setWaiting(false);
      setError(err instanceof Error && err.message ? err.message : NETWORK_ERROR);
    } finally {
      setBusy(false);
    }
  };

  const confirmWithKey = async () => {
    if (busy || !passkeys) return;
    setBusy(true);
    setError(null);
    try {
      const begun = await passkeys.confirmBegin();
      if (begun.kind === "throttled") {
        setError(`Too many attempts. Wait ${formatWait(begun.retryAfterSeconds)}, then try again.`);
        return;
      }
      if (begun.kind === "unavailable") {
        setError("Keys cannot confirm right now. Confirm another way.");
        return;
      }
      const pressedAt = Date.now();
      let credential;
      try {
        credential = await getPasskey(begun.options);
      } catch (err: unknown) {
        const problem = err instanceof WebAuthnError ? err.problem : "failed";
        if (problem === "aborted") return;
        setError(
          problem === "cancelled" && Date.now() - pressedAt >= begun.options.timeout
            ? "That took too long. Try again."
            : problem === "wrongAddress"
              ? `Keys work only at https://${begun.options.rpId}. Confirm another way here.`
              : "No key was used. Try again, or confirm another way.",
        );
        return;
      }
      const result = await passkeys.confirmFinish(credential);
      switch (result.kind) {
        case "ok":
          onConfirmed();
          return;
        case "refused":
          setError("This key is not on your account. Try another, or confirm another way.");
          break;
        case "challengeExpired":
          setError("That took too long. Try again.");
          break;
        case "unavailable":
          setError("Keys cannot confirm right now. Confirm another way.");
          break;
        case "throttled":
          setError(
            `Too many attempts. Wait ${formatWait(result.retryAfterSeconds)}, then try again.`,
          );
          break;
      }
    } catch (err: unknown) {
      setError(err instanceof Error && err.message ? err.message : NETWORK_ERROR);
    } finally {
      setBusy(false);
    }
  };

  /** The other ways to confirm, under the field or the key button. */
  const others: { label: string; to: Mode }[] = [];
  if (mode !== "key" && keyOk)
    others.push({ label: "Use A Passkey Or Security Key Instead", to: "key" });
  if (mode !== "provider" && atProvider)
    others.push({ label: `Sign In At ${providerName} Instead`, to: "provider" });
  const canType = atProvider ? isCode : kind !== "unavailable";
  if (mode !== "typed" && canType && !(isCode && !hasApp))
    others.push({
      label: isCode ? "Use A Code Instead" : "Use Your Password Instead",
      to: "typed",
    });
  if (mode !== "recovery" && isCode)
    others.push({ label: "Use A Recovery Code Instead", to: "recovery" });

  const otherWays = others.length > 0 && (
    <div className="pk-links">
      {others.map((o) => (
        <button
          key={o.to}
          type="button"
          className="link-btn"
          disabled={busy}
          onClick={() => {
            switchTo(o.to);
          }}
        >
          {o.label}
        </button>
      ))}
    </div>
  );

  const titleId = `${id}-title`;
  const showCodesLeft = isRecovery && typeof codesLeft === "number";
  return (
    <Modal titleId={titleId} onClose={busy ? () => undefined : onCancel} className="pk-sheet">
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Confirm It Is You
      </h2>
      <p className="dlg-text">
        {lead}
        {recoveryOnly && (
          <>
            {" "}
            <b>Each confirmation uses up one code.</b>
          </>
        )}
      </p>
      {kind === "unavailable" && !keyOk ? (
        <div className="acts">
          <button type="button" className="btn btn-primary" onClick={onCancel}>
            Close
          </button>
        </div>
      ) : mode === "provider" ? (
        <form
          noValidate
          aria-label="Confirm It Is You"
          onSubmit={(e) => {
            e.preventDefault();
            void confirmAtProvider();
          }}
        >
          <div className="dlg-body">
            <ErrorLine id={`${id}-prov-err`} message={error} />
            {waiting ? (
              <>
                <p className="help" role="status">
                  Waiting for {providerName}…
                </p>
                <button type="submit" className="link-btn" disabled={busy}>
                  Open The Window Again
                </button>
              </>
            ) : (
              <>
                {!error && (
                  <p className="help">After this, WeMailIt does not ask again for 8 hours.</p>
                )}
                {otherWays}
              </>
            )}
          </div>
          <div className="acts">
            <button type="button" className="btn btn-secondary" onClick={onCancel}>
              Cancel
            </button>
            {!waiting && (
              <button type="submit" className="btn btn-primary" disabled={busy} data-autofocus>
                {error ? "Sign In Again" : `Continue To ${providerName}`}
              </button>
            )}
          </div>
        </form>
      ) : mode === "key" ? (
        <div>
          <div className="dlg-body">
            <button
              type="button"
              className="btn btn-primary"
              disabled={busy}
              aria-busy={busy}
              onClick={() => {
                void confirmWithKey();
              }}
            >
              <Icon name={busy ? "loader" : "passkey"} size="sm" />
              {busy ? "Waiting For Your Key…" : "Use A Passkey Or Security Key"}
            </button>
            <ErrorLine id={`${id}-key-err`} message={error} />
            {busy && (
              <p className="help" role="status">
                Follow your browser’s window.
              </p>
            )}
            {otherWays}
          </div>
          <div className="acts">
            <button type="button" className="btn btn-secondary" disabled={busy} onClick={onCancel}>
              Cancel
            </button>
          </div>
        </div>
      ) : (
        <form
          noValidate
          aria-label="Confirm It Is You"
          onSubmit={(e) => {
            void submit(e);
          }}
        >
          <div className="dlg-body">
            {isRecovery ? (
              <>
                <RecoveryCodeField
                  id={`${id}-rc`}
                  value={value}
                  inputRef={inputRef}
                  onChange={setValue}
                  error={error}
                />
                {showCodesLeft && <p className="help">{codesLeftText(codesLeft)}</p>}
              </>
            ) : isCode ? (
              <OneTimeCodeField
                id={`${id}-otp`}
                value={value}
                inputRef={inputRef}
                onChange={setValue}
                help="The code shown now for WeMailIt."
                error={error}
              />
            ) : (
              <div className="field">
                <label htmlFor={`${id}-pw`}>
                  {kind === "mailbox_password" ? "Mailbox Password" : "Password"}
                </label>
                <input
                  ref={inputRef}
                  className="input"
                  id={`${id}-pw`}
                  type="password"
                  autoComplete="current-password"
                  value={value}
                  aria-invalid={Boolean(error)}
                  aria-describedby={error ? `${id}-err` : undefined}
                  onChange={(e) => {
                    setValue(e.target.value);
                  }}
                />
                <ErrorLine id={`${id}-err`} message={error} />
              </div>
            )}
            {otherWays}
          </div>
          <div className="acts">
            <button type="button" className="btn btn-secondary" onClick={onCancel}>
              Cancel
            </button>
            <button type="submit" className="btn btn-primary" disabled={busy}>
              {busy ? "Checking…" : "Continue"}
            </button>
          </div>
        </form>
      )}
    </Modal>
  );
}

/** The "Lost your app and your codes?" disclosure on the recovery sign-in. */
export function LostDisclosure({ email }: { email: string }) {
  const id = useId();
  const [open, setOpen] = useState(false);
  return (
    <div className="lost">
      <button
        type="button"
        className="link-btn"
        aria-expanded={open}
        aria-controls={`${id}-lost`}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        <Icon name="chevronDown" size="sm" />
        Lost Your App And Your Recovery Codes?
      </button>
      <div className="callout" id={`${id}-lost`} hidden={!open}>
        <Icon name="terminal" />
        <div>
          <p>
            The recovery sign-in cannot skip two-step verification. Whoever controls the server can
            turn it off for your account with this command, then you sign in here and set it up
            again:
          </p>
          <code className="cmd">
            docker compose exec wemailit wemailit-server reset-two-step {email}
          </code>
          <p className="help">It signs out your sessions and is recorded in the audit log.</p>
        </div>
      </div>
    </div>
  );
}
