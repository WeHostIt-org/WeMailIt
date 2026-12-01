/**
 * Account Security (view 4 of design/mockups/two-step-verification.html): two-step
 * verification, the password, and where the person is signed in.
 *
 * Changes to two-step verification need a fresh "Confirm It Is You" (see proof.tsx). The
 * setup key and new recovery codes are shown in a dialog and kept in its state only.
 */

import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type SubmitEvent,
} from "react";

import { LinkedDevicesCard } from "../admin/LinkedDevicesCard.tsx";
import { useClients } from "../api/clientsContext.ts";
import {
  ApiError,
  type AccountClient,
  type AccountSecurity,
  type ChangePasswordResult,
  type SessionEntry,
  type SessionUser,
  type TwoStepSetup,
} from "../api/types.ts";
import { formatWait } from "../signin/signInText.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { useFocusOn, useLock } from "./hooks.ts";
import { ErrorLine, RecoveryCodesBlock, SetupScan } from "./parts.tsx";
import { useProof } from "./useProof.tsx";
import {
  CODE_ERRORS,
  formatAgo,
  formatDay,
  formatWhen,
  lockedMessage,
  NETWORK_ERROR,
  sessionMethodLabel,
} from "./text.ts";

interface AccountSecurityPageProps {
  host: string;
  /** Shows a short confirmation at the bottom of the page. */
  toast: (message: string) => void;
  /** After the password changed: the session was replaced. */
  onSessionChanged: (user: SessionUser) => void;
  /** The session ended (e.g. signed out elsewhere): back to the sign-in page. */
  onSignedOut: () => void;
}

type Load =
  | { kind: "loading" }
  | { kind: "failed"; message: string }
  | { kind: "ready"; security: AccountSecurity };

type Dialog =
  | { kind: "enrol"; mode: "turnOn" | "replace"; setup: TwoStepSetup }
  | { kind: "renew"; codes: string[] }
  | { kind: "turnOff" }
  | { kind: "password" };

const ROLE_TEXT = { administrator: " · Administrator", user: "" } as const;
const ACCOUNT_TEXT = {
  wemailit: "WeMailIt Account",
  mailbox: "Mail Account (Mailbox Login)",
  single_sign_on: "Single Sign-On",
} as const;

function failureMessage(err: unknown): string {
  return err instanceof Error && err.message ? err.message : NETWORK_ERROR;
}

export function AccountSecurityPage({
  host,
  toast,
  onSessionChanged,
  onSignedOut,
}: AccountSecurityPageProps) {
  const { account, auth } = useClients();
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  // A session opened with a recovery code confirms with another one (the app is likely
  // not at hand); others with a code from the app.
  const proof = useProof(
    account,
    load.kind === "ready" &&
      load.security.sessions.some((s) => s.current && s.secondStep === "recovery_code"),
  );
  const { remember } = proof;
  /** Where focus goes once the page has (re)loaded: a one-shot request. */
  const focusNext = useRef<"page" | "twoStep" | "sessions" | null>("page");
  const titleRef = useRef<HTMLHeadingElement>(null);
  const twoStepRef = useRef<HTMLHeadingElement>(null);
  const sessionsRef = useRef<HTMLHeadingElement>(null);

  // Bumped to load the page again after a change.
  const [revision, setRevision] = useState(0);
  const reload = useCallback(() => {
    setRevision((n) => n + 1);
  }, []);

  useEffect(() => {
    let cancelled = false;
    account.security().then(
      (security) => {
        if (cancelled) return;
        remember(security.confirm);
        setLoad({ kind: "ready", security });
      },
      (err: unknown) => {
        if (cancelled) return;
        if (err instanceof ApiError && err.status === 401) onSignedOut();
        else setLoad({ kind: "failed", message: failureMessage(err) });
      },
    );
    return () => {
      cancelled = true;
    };
  }, [account, remember, onSignedOut, revision]);

  /** Runs an action, showing a failure above the cards. */
  const act = async (fn: () => Promise<void>) => {
    setActionError(null);
    try {
      await fn();
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    }
  };

  const afterChange = (message: string, focus: "page" | "twoStep") => {
    setDialog(null);
    toast(message);
    focusNext.current = focus;
    reload();
  };

  useLayoutEffect(() => {
    if (load.kind === "loading") return;
    const target = focusNext.current;
    focusNext.current = null;
    // A dialog opened before the page finished loading keeps the focus.
    if (document.activeElement?.closest('[aria-modal="true"]')) return;
    if (target === "page") titleRef.current?.focus();
    else if (target === "twoStep") twoStepRef.current?.focus();
    else if (target === "sessions") sessionsRef.current?.focus();
  }, [load]);

  const startEnrol = (mode: "turnOn" | "replace") =>
    act(async () => {
      const result = await proof.run(
        mode === "turnOn" ? "turn on two-step verification" : "replace your authenticator app",
        () => account.startSetup(),
      );
      if (result?.kind === "ok") setDialog({ kind: "enrol", mode, setup: result.setup });
    });

  const renew = () =>
    act(async () => {
      const result = await proof.run("make new recovery codes", () => account.newRecoveryCodes());
      if (result?.kind === "ok") setDialog({ kind: "renew", codes: result.codes });
    });

  const turnOff = () =>
    act(async () => {
      const ok = await proof.run("turn off two-step verification", () => Promise.resolve(true));
      if (ok) setDialog({ kind: "turnOff" });
    });

  const forgetBrowsers = () =>
    act(async () => {
      await account.forgetTrustedBrowsers();
      afterChange(
        "Trusted browsers forgotten. They ask for a code at the next sign-in.",
        "twoStep",
      );
    });

  // Signing out needs a proof only in some sessions (a Mailbox Login session of someone
  // who also has a WeMailIt password): try first, and confirm only when the server asks.
  const signOutOne = (session: SessionEntry) =>
    act(async () => {
      let result = await account.signOutSession(session.id);
      if (result.kind === "confirmRequired")
        result = (await proof.run("sign out that session", () =>
          account.signOutSession(session.id),
        )) ?? { kind: "confirmRequired" };
      if (result.kind !== "ok") return;
      toast("Signed out that session.");
      focusNext.current = "sessions";
      reload();
    });

  const signOutOthers = () =>
    act(async () => {
      let result = await account.signOutOtherSessions();
      if (result.kind === "confirmRequired")
        result = (await proof.run("sign out your other sessions", () =>
          account.signOutOtherSessions(),
        )) ?? { kind: "confirmRequired" };
      if (result.kind !== "ok") return;
      const n = result.signedOut;
      toast(`Signed out ${String(n)} other session${n === 1 ? "" : "s"}.`);
      reload();
    });

  if (load.kind === "loading")
    return (
      <>
        <h1 className="page-title" tabIndex={-1} ref={titleRef}>
          Account Security
        </h1>
        <p className="lede" role="status">
          Loading…
        </p>
      </>
    );
  if (load.kind === "failed")
    return (
      <>
        <h1 className="page-title" tabIndex={-1} ref={titleRef}>
          Account Security
        </h1>
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          {load.message}
        </p>
        <div>
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => {
              setLoad({ kind: "loading" });
              reload();
            }}
          >
            Try Again
          </button>
        </div>
      </>
    );

  const sec = load.security;
  const two = sec.twoStep;
  const sso = sec.session.method === "single_sign_on";
  const ssoNotAsked = sso && !two.enabled && !two.askedAfterThisSignIn;
  const requiredWhy = sec.policy === "everyone" ? "everyone" : "administrators";
  const trusted = two.trustedBrowsers.length;
  const latestTrust = two.trustedBrowsers.reduce((m, b) => Math.max(m, b.expiresAt), 0);
  const others = sec.sessions.filter((s) => !s.current);

  return (
    <>
      <h1 className="page-title" tabIndex={-1} ref={titleRef}>
        Account Security
      </h1>
      <p className="lede">
        {sec.user.email} · {ACCOUNT_TEXT[sec.password.kind]}
        {ROLE_TEXT[sec.user.role]}
      </p>
      {actionError && (
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          {actionError}
        </p>
      )}
      <div className="page-sections">
        <section className="set-card" aria-labelledby="sc-2s-h">
          {ssoNotAsked ? (
            <header className="set-head">
              <span className="set-icon">
                <Icon name="shield" />
              </span>
              <div>
                <h2 className="set-title" id="sc-2s-h" tabIndex={-1} ref={twoStepRef}>
                  Two-Step Verification
                </h2>
                <p className="set-desc">
                  You sign in with single sign-on, which handles its own second step. WeMailIt does
                  not ask for a code after single sign-on on this server.
                </p>
              </div>
              <span className="tag">Handled By Single Sign-On</span>
            </header>
          ) : two.enabled ? (
            <>
              <header className="set-head">
                <span className="set-icon on">
                  <Icon name="shield" />
                </span>
                <div>
                  <h2 className="set-title" id="sc-2s-h" tabIndex={-1} ref={twoStepRef}>
                    Two-Step Verification
                  </h2>
                  <p className="set-desc">
                    After your {sso ? "single sign-on" : "password"}, WeMailIt asks for a code from
                    your authenticator app.
                  </p>
                </div>
                <span className="tag tag-on">
                  <Icon name="check" size="sm" />
                  On
                </span>
              </header>
              <div className="set-row">
                <div>
                  <p className="row-t">Authenticator App</p>
                  <p className="row-d">
                    {two.enabledAt !== null ? `Set up ${formatDay(two.enabledAt)}` : "Set up"}
                    {two.lastUsedAt !== null && ` · Last used ${formatWhen(two.lastUsedAt)}`}
                  </p>
                </div>
                <div className="row-acts">
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => {
                      void startEnrol("replace");
                    }}
                  >
                    <Icon name="phone" size="sm" />
                    Replace Authenticator App
                  </button>
                </div>
              </div>
              <div className="set-row">
                <div>
                  <p className="row-t">
                    Recovery Codes{" "}
                    {two.recoveryCodesLeft !== null && two.recoveryCodesLeft <= 3 && (
                      <span className="tag tag-warn">Few Left</span>
                    )}
                  </p>
                  <p className="row-d">
                    {two.recoveryCodesLeft ?? 0} of 10 left · Each signs you in once if you lose
                    your phone. They cannot be shown again; make new ones to replace them.
                  </p>
                </div>
                <div className="row-acts">
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => {
                      void renew();
                    }}
                  >
                    <Icon name="refresh" size="sm" />
                    Make New Codes
                  </button>
                </div>
              </div>
              {two.trustedBrowsersAllowed && (
                <div className="set-row">
                  <div>
                    <p className="row-t">Trusted Browsers</p>
                    <p className="row-d">
                      {trusted === 0
                        ? "No browser skips the code."
                        : `${String(trusted)} browser${trusted === 1 ? "" : "s"} skip${trusted === 1 ? "s" : ""} the code until ${formatDay(latestTrust)}.`}
                    </p>
                  </div>
                  <div className="row-acts">
                    <button
                      type="button"
                      className="btn btn-secondary"
                      disabled={trusted === 0}
                      onClick={() => {
                        void forgetBrowsers();
                      }}
                    >
                      Forget Trusted Browsers
                    </button>
                  </div>
                </div>
              )}
              <PasskeysRow />
              <div className="set-row">
                <div>
                  <p className="row-t">Turn Off Two-Step Verification</p>
                  <p className="row-d" id="sc-off-why">
                    {two.required
                      ? `This server requires two-step verification for ${requiredWhy}, so it cannot be turned off. Got a new phone? Choose Replace Authenticator App.`
                      : "Your password alone would protect this account. Not recommended."}
                  </p>
                </div>
                <div className="row-acts">
                  <button
                    type="button"
                    className="btn btn-danger"
                    aria-describedby="sc-off-why"
                    disabled={two.required}
                    onClick={() => {
                      void turnOff();
                    }}
                  >
                    Turn Off
                  </button>
                </div>
              </div>
            </>
          ) : (
            <>
              <header className="set-head">
                <span className="set-icon">
                  <Icon name="shield" />
                </span>
                <div>
                  <h2 className="set-title" id="sc-2s-h" tabIndex={-1} ref={twoStepRef}>
                    Two-Step Verification
                  </h2>
                  <p className="set-desc">
                    Off. With it on, a stolen password alone cannot open your mail: WeMailIt also
                    asks for a code from an app on your phone.
                  </p>
                </div>
                <span className="tag">Off</span>
              </header>
              <div className="set-row">
                <div>
                  <p className="row-t">
                    {two.required ? "Required On This Server" : "Optional On This Server"}
                  </p>
                  <p className="row-d">
                    Takes about two minutes. You need an authenticator app on your phone.
                  </p>
                </div>
                <div className="row-acts">
                  <button
                    type="button"
                    className="btn btn-primary"
                    onClick={() => {
                      void startEnrol("turnOn");
                    }}
                  >
                    Turn On
                  </button>
                </div>
              </div>
              <PasskeysRow />
            </>
          )}
        </section>

        <section className="set-card" aria-labelledby="sc-pw-h">
          <header className="set-head">
            <span className="set-icon">
              <Icon name="lock" />
            </span>
            <div>
              <h2 className="set-title" id="sc-pw-h">
                Password
              </h2>
              <p className="set-desc">How you sign in to WeMailIt.</p>
            </div>
            <span />
          </header>
          {sec.password.kind === "wemailit" ? (
            <div className="set-row">
              <div>
                <p className="row-t">WeMailIt Password</p>
                <p className="row-d">
                  {sec.password.changedAt !== null &&
                    `Last changed ${formatDay(sec.password.changedAt)}. `}
                  Changing it signs you out everywhere else and forgets trusted browsers.
                </p>
              </div>
              <div className="row-acts">
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => {
                    setDialog({ kind: "password" });
                  }}
                >
                  Change Password
                </button>
              </div>
            </div>
          ) : sec.password.kind === "mailbox" ? (
            <div className="set-row">
              <div>
                <p className="row-t">Mailbox Password</p>
                <p className="row-d">
                  You sign in with the password of your mailbox, so it is changed in your mail
                  system (for example your mail provider&rsquo;s webmail), not here. After you
                  change it, WeMailIt signs you out and you sign in with the new one.
                </p>
              </div>
              <div className="row-acts" />
            </div>
          ) : (
            <div className="set-row">
              <div>
                <p className="row-t">Password</p>
                <p className="row-d">Managed by your single sign-on provider. Change it there.</p>
              </div>
              <div className="row-acts" />
            </div>
          )}
        </section>

        <section className="set-card" aria-labelledby="sc-ss-h">
          <header className="set-head no-icon">
            <div>
              <h2 className="set-title" id="sc-ss-h" tabIndex={-1} ref={sessionsRef}>
                Where You Are Signed In
              </h2>
              <p className="set-desc">
                {sec.sessions.length} session{sec.sessions.length === 1 ? "" : "s"}. Sign out any
                you do not recognise, then change your password.
              </p>
            </div>
            <button
              type="button"
              className="btn btn-secondary"
              disabled={others.length === 0}
              onClick={() => {
                void signOutOthers();
              }}
            >
              <Icon name="signOut" size="sm" />
              Sign Out Everywhere Else
            </button>
          </header>
          {sec.sessions.map((s) => (
            <SessionRow
              key={s.id}
              session={s}
              onSignOut={() => {
                void signOutOne(s);
              }}
            />
          ))}
        </section>

        <LinkedDevicesCard />
      </div>

      {dialog?.kind === "enrol" && (
        <EnrolDialog
          account={account}
          mode={dialog.mode}
          setup={dialog.setup}
          email={sec.user.email}
          host={host}
          onCancel={() => {
            setDialog(null);
          }}
          onDone={() => {
            afterChange(
              dialog.mode === "turnOn"
                ? "Two-step verification is on."
                : "Authenticator app replaced. Codes from the old app no longer work.",
              "twoStep",
            );
          }}
        />
      )}
      {dialog?.kind === "renew" && (
        <RenewDialog
          codes={dialog.codes}
          email={sec.user.email}
          host={host}
          onDone={() => {
            afterChange("New recovery codes made. The old ones no longer work.", "twoStep");
          }}
        />
      )}
      {dialog?.kind === "turnOff" && (
        <TurnOffDialog
          onCancel={() => {
            setDialog(null);
          }}
          onTurnOff={async () => {
            const result = await proof.run("turn off two-step verification", () =>
              account.disable(),
            );
            if (result === null) return;
            if (result.kind === "required") {
              setDialog(null);
              setActionError(
                "This server requires two-step verification for you, so it cannot be turned off.",
              );
              reload();
              return;
            }
            afterChange("Two-step verification is off.", "twoStep");
          }}
        />
      )}
      {dialog?.kind === "password" && (
        <ChangePasswordDialog
          email={sec.user.email}
          change={(current, next) => auth.changePassword(current, next)}
          onCancel={() => {
            setDialog(null);
          }}
          onChanged={(user) => {
            onSessionChanged(user);
            afterChange("Password changed. Other sessions were signed out.", "page");
          }}
        />
      )}
      {proof.dialog}
    </>
  );
}

function PasskeysRow() {
  return (
    <div className="set-row">
      <div>
        <p className="row-t">Passkeys And Security Keys</p>
        <p className="row-d">Not Available Yet.</p>
      </div>
      <div className="row-acts">
        <button type="button" className="btn btn-secondary" disabled>
          Add Security Key
        </button>
      </div>
    </div>
  );
}

function SessionRow({ session: s, onSignOut }: { session: SessionEntry; onSignOut: () => void }) {
  const mobile = /android|iphone|ipad/i.test(s.label);
  const when = s.current
    ? `Signed in ${formatWhen(s.createdAt)} · Active now`
    : `Last active ${formatAgo(s.lastSeenAt)}`;
  return (
    <div className="set-row flush">
      <div>
        <p className="row-t">
          <Icon name={mobile ? "phone" : "monitor"} size="sm" />
          {s.label}
          {s.current && <span className="tag tag-accent">This Browser</span>}
          {s.secondStep === "recovery_code" && <span className="tag tag-warn">Recovery Code</span>}
          {s.kind === "recovery" && <span className="tag tag-warn">Recovery Sign-In</span>}
        </p>
        <p className="row-d">
          {sessionMethodLabel(s.method, s.secondStep)} · {when}
          {s.clientIp && (
            <>
              {" · "}
              <span className="mono">{s.clientIp}</span>
            </>
          )}
        </p>
      </div>
      <div className="row-acts">
        {!s.current && (
          <button
            type="button"
            className="btn btn-secondary"
            aria-label={`Sign Out ${s.label}`}
            onClick={onSignOut}
          >
            Sign Out
          </button>
        )}
      </div>
    </div>
  );
}

interface EnrolDialogProps {
  account: AccountClient;
  mode: "turnOn" | "replace";
  setup: TwoStepSetup;
  email: string;
  host: string;
  onCancel: () => void;
  onDone: () => void;
}

/** Turn on, or replace the app: scan, enter a code, then (turning on) save the codes. */
function EnrolDialog({ account, mode, setup, email, host, onCancel, onDone }: EnrolDialogProps) {
  const id = useId();
  const titleId = `${id}-title`;
  const [step, setStep] = useState<
    { kind: "scan" } | { kind: "codes"; codes: string[] } | { kind: "done" }
  >({ kind: "scan" });
  const [lockSeconds, lock] = useLock();
  const replace = mode === "replace";
  const titleRef = useFocusOn<HTMLHeadingElement>(step.kind);

  const verify = async (code: string): Promise<string | null> => {
    try {
      const result = await account.confirmSetup(code);
      switch (result.kind) {
        case "ok":
          if (result.recoveryCodes) setStep({ kind: "codes", codes: result.recoveryCodes });
          else setStep({ kind: "done" });
          return null;
        case "invalid":
          return CODE_ERRORS.wrong;
        case "alreadyUsed":
          return CODE_ERRORS.used;
        case "throttled":
          lock(result.retryAfterSeconds);
          return lockedMessage(result.retryAfterSeconds);
        case "expired":
        case "wrongStep":
          return "The set-up has ended. Close this and start again.";
      }
    } catch (err: unknown) {
      return failureMessage(err);
    }
  };

  const eyebrow = replace
    ? null
    : step.kind === "scan"
      ? "Step 1 Of 2"
      : step.kind === "codes"
        ? "Step 2 Of 2"
        : null;
  const title =
    step.kind === "scan"
      ? replace
        ? "Replace Authenticator App"
        : "Set Up Two-Step Verification"
      : step.kind === "codes"
        ? "Save Your Recovery Codes"
        : replace
          ? "Authenticator App Replaced"
          : "Two-Step Verification Is On";

  return (
    <Modal titleId={titleId} wide onClose={step.kind === "done" ? onDone : onCancel}>
      {eyebrow && <p className="dlg-eyebrow">{eyebrow}</p>}
      <h2 className="dlg-title" id={titleId} tabIndex={-1} ref={titleRef}>
        {title}
      </h2>
      <div className="dlg-body">
        {step.kind === "scan" && (
          <>
            <p className="lede-sm">
              {replace
                ? "Add WeMailIt to the app on your new phone. Your current app keeps working until you enter a code from the new one. Your recovery codes do not change."
                : "After your password, WeMailIt will ask for a code from an authenticator app on your phone."}
            </p>
            <SetupScan
              setup={setup}
              idPrefix={`${id}-en`}
              locked={lockSeconds !== null}
              onVerify={verify}
            />
          </>
        )}
        {step.kind === "codes" && (
          <>
            <div className="callout ok">
              <Icon name="checkCircle" />
              <div>
                <p>
                  <strong>Authenticator app added.</strong> One more step.
                </p>
              </div>
            </div>
            <p className="lede-sm">
              If you lose your phone, each code signs you in once instead of a code from the app.
              Keep them somewhere safe, such as your password manager or on paper. They are not
              shown again.
            </p>
            <RecoveryCodesBlock
              codes={step.codes}
              account={email}
              host={host}
              submitLabel="Done"
              onSaved={() => {
                setStep({ kind: "done" });
              }}
            />
          </>
        )}
        {step.kind === "done" && (
          <>
            <span className="done-mark">
              <Icon name="check" />
            </span>
            <p className="lede-sm">
              {replace
                ? "Codes from your old app no longer work. Your recovery codes are unchanged."
                : "From now on WeMailIt asks for a code from your app after your password. Keep your recovery codes safe."}
            </p>
          </>
        )}
      </div>
      {step.kind === "scan" && (
        <div className="acts">
          <button type="button" className="btn btn-secondary" onClick={onCancel}>
            Cancel
          </button>
        </div>
      )}
      {step.kind === "done" && (
        <div className="acts">
          <button type="button" className="btn btn-primary" onClick={onDone}>
            Done
          </button>
        </div>
      )}
    </Modal>
  );
}

function RenewDialog({
  codes,
  email,
  host,
  onDone,
}: {
  codes: string[];
  email: string;
  host: string;
  onDone: () => void;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  // The old codes already stopped working and these are not shown again, so the dialog
  // closes only through Done, after the person confirmed they saved them (not on Escape).
  return (
    <Modal titleId={titleId} wide onClose={() => undefined}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Your New Recovery Codes
      </h2>
      <div className="dlg-body">
        <div className="callout warn">
          <Icon name="alert" />
          <div>
            <p>
              <strong>Your old recovery codes no longer work.</strong> Replace the saved copy with
              these.
            </p>
          </div>
        </div>
        <p className="lede-sm">
          If you lose your phone, each code signs you in once instead of a code from the app. Keep
          them somewhere safe, such as your password manager or on paper. They are not shown again.
        </p>
        <RecoveryCodesBlock
          codes={codes}
          account={email}
          host={host}
          submitLabel="Done"
          onSaved={onDone}
        />
      </div>
    </Modal>
  );
}

function TurnOffDialog({
  onCancel,
  onTurnOff,
}: {
  onCancel: () => void;
  onTurnOff: () => Promise<void>;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <Modal titleId={titleId} role="alertdialog" onClose={onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Turn Off Two-Step Verification?
      </h2>
      <p className="dlg-text">
        Your password alone will protect this account. Your authenticator app and recovery codes
        stop working, and trusted browsers are forgotten. This is recorded in the audit log.
      </p>
      <ErrorLine id={`${id}-err`} message={error} />
      <div className="acts">
        <button type="button" className="btn btn-secondary" data-autofocus onClick={onCancel}>
          Keep It On
        </button>
        <button
          type="button"
          className="btn btn-danger"
          disabled={busy}
          onClick={() => {
            setBusy(true);
            setError(null);
            onTurnOff().then(
              () => {
                setBusy(false);
              },
              (err: unknown) => {
                setBusy(false);
                setError(failureMessage(err));
              },
            );
          }}
        >
          Turn Off
        </button>
      </div>
    </Modal>
  );
}

interface ChangePasswordDialogProps {
  email: string;
  change: (current: string, next: string) => Promise<ChangePasswordResult>;
  onCancel: () => void;
  onChanged: (user: SessionUser) => void;
}

type PwField = "pw-cur" | "pw-new" | "pw-new2";

function ChangePasswordDialog({ email, change, onCancel, onChanged }: ChangePasswordDialogProps) {
  const id = useId();
  const titleId = `${id}-title`;
  const [values, setValues] = useState<Record<PwField, string>>({
    "pw-cur": "",
    "pw-new": "",
    "pw-new2": "",
  });
  const [errors, setErrors] = useState<Partial<Record<PwField, string>>>({});
  const [formError, setFormError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const refs = {
    "pw-cur": useRef<HTMLInputElement>(null),
    "pw-new": useRef<HTMLInputElement>(null),
    "pw-new2": useRef<HTMLInputElement>(null),
  };

  const showErrors = (found: Partial<Record<PwField, string>>) => {
    setErrors(found);
    const first = (["pw-cur", "pw-new", "pw-new2"] as const).find((k) => found[k]);
    if (first) refs[first].current?.focus();
  };

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy) return;
    setFormError(null);
    const found: Partial<Record<PwField, string>> = {};
    const next = values["pw-new"];
    if (!values["pw-cur"]) found["pw-cur"] = "Enter your current password.";
    if (next.length < 12) found["pw-new"] = "Use at least 12 characters.";
    else if (next.trim().toLowerCase() === email.toLowerCase())
      found["pw-new"] = "Do not use your email address as the password.";
    else if (next !== values["pw-new2"]) found["pw-new2"] = "The passwords do not match.";
    if (Object.keys(found).length > 0) {
      showErrors(found);
      return;
    }
    setBusy(true);
    try {
      const result = await change(values["pw-cur"], next);
      if (result.kind === "ok") {
        setValues({ "pw-cur": "", "pw-new": "", "pw-new2": "" });
        onChanged(result.user);
        return;
      }
      if (result.kind === "throttled") {
        setFormError(
          `Too many attempts. Wait ${formatWait(result.retryAfterSeconds)}, then try again.`,
        );
      } else {
        const fromServer: Partial<Record<PwField, string>> = {};
        for (const f of result.fields) {
          if (f.field === "currentPassword")
            fromServer["pw-cur"] =
              f.code === "incorrect" ? "The current password is not right." : f.message;
          else if (f.field === "newPassword") fromServer["pw-new"] = f.message;
        }
        if (Object.keys(fromServer).length === 0)
          setFormError("The server did not accept the new password.");
        setValues((v) => ({ ...v, "pw-cur": "" }));
        showErrors(fromServer);
      }
    } catch (err: unknown) {
      setFormError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const field = (key: PwField, label: string, autoComplete: string, help?: string) => {
    const err = errors[key];
    const describedBy = [help ? `${id}-${key}-h` : "", err ? `${id}-${key}-e` : ""]
      .filter(Boolean)
      .join(" ");
    return (
      <div className="field">
        <label htmlFor={`${id}-${key}`}>{label}</label>
        <input
          ref={refs[key]}
          className="input"
          id={`${id}-${key}`}
          type="password"
          autoComplete={autoComplete}
          value={values[key]}
          aria-invalid={Boolean(err)}
          aria-describedby={describedBy || undefined}
          onChange={(e) => {
            const value = e.target.value;
            setValues((v) => ({ ...v, [key]: value }));
          }}
        />
        {help && (
          <p className="help" id={`${id}-${key}-h`}>
            {help}
          </p>
        )}
        <ErrorLine id={`${id}-${key}-e`} message={err} />
      </div>
    );
  };

  return (
    <Modal titleId={titleId} onClose={onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Change Password
      </h2>
      <p className="dlg-text">
        Your current password confirms it is you. Afterwards you are signed out everywhere else, and
        trusted browsers are forgotten.
      </p>
      <form
        noValidate
        aria-label="Change Password"
        onSubmit={(e) => {
          void submit(e);
        }}
      >
        <div className="dlg-body">
          <input
            type="text"
            className="visually-hidden"
            autoComplete="username"
            value={email}
            readOnly
            tabIndex={-1}
            aria-hidden="true"
          />
          {field("pw-cur", "Current Password", "current-password")}
          {field(
            "pw-new",
            "New Password",
            "new-password",
            "At least 12 characters, and not your email address.",
          )}
          {field("pw-new2", "Confirm New Password", "new-password")}
          <ErrorLine id={`${id}-form-e`} message={formError} />
        </div>
        <div className="acts">
          <button type="button" className="btn btn-secondary" onClick={onCancel}>
            Cancel
          </button>
          <button type="submit" className="btn btn-primary" disabled={busy}>
            {busy ? "Changing…" : "Change Password"}
          </button>
        </div>
      </form>
    </Modal>
  );
}
