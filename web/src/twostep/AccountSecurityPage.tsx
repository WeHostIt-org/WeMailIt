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
import type { PasskeyList, PasskeyView } from "../api/passkeyTypes.ts";
import { notOnThisServer } from "../passkeys/cardModel.ts";
import { keyMeta, kindTag } from "../passkeys/text.ts";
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
import { knownOf } from "./proofKnown.ts";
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
  /** Opens Sign-In Methods, where passkeys are added and removed (D1). */
  onOpenSignInMethods?: () => void;
  /** After the password changed: the session was replaced. */
  onSessionChanged: (user: SessionUser) => void;
  /** The session ended (e.g. signed out elsewhere): back to the sign-in page. */
  onSignedOut: () => void;
}

type Load =
  | { kind: "loading" }
  | { kind: "failed"; message: string }
  /** `keys`: the passkey list (null when it could not be read). */
  | { kind: "ready"; security: AccountSecurity; keys: PasskeyList | null };

type Dialog =
  | { kind: "enrol"; mode: EnrolMode; setup: TwoStepSetup }
  | { kind: "renew"; codes: string[] }
  /** `keys`: read when Turn Off was pressed, never a list that failed to load. */
  | { kind: "turnOff"; keys: PasskeyView[]; hasApp: boolean }
  | { kind: "password" }
  /** After Change Password: keep or remove each key (passkeys.html, D28). */
  | { kind: "review"; keys: PasskeyView[]; list: PasskeyList };

/** `add`: two-step is on with keys only, and an app is added beside them. */
type EnrolMode = "turnOn" | "replace" | "add";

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
  onOpenSignInMethods,
  onSessionChanged,
  onSignedOut,
}: AccountSecurityPageProps) {
  const { account, auth, passkeys } = useClients();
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
    Promise.all([account.security(), passkeys.list().catch(() => null)]).then(
      ([security, keys]) => {
        if (cancelled) return;
        remember(knownOf(security));
        setLoad({ kind: "ready", security, keys });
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
  }, [account, passkeys, remember, onSignedOut, revision]);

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

  const startEnrol = (mode: EnrolMode) =>
    act(async () => {
      const result = await proof.run(
        mode === "turnOn"
          ? "turn on two-step verification"
          : mode === "add"
            ? "set up an authenticator app"
            : "replace your authenticator app",
        () => account.startSetup(),
      );
      if (result?.kind === "ok") setDialog({ kind: "enrol", mode, setup: result.setup });
    });

  const renew = () =>
    act(async () => {
      const result = await proof.run("make new recovery codes", () => account.newRecoveryCodes());
      if (result?.kind === "ok") setDialog({ kind: "renew", codes: result.codes });
    });

  // The dialog says which keys go and which stay (D32), so it never opens on an unknown list:
  // the keys are read again when Turn Off is pressed.
  const turnOff = (hasApp: boolean) =>
    act(async () => {
      let list: PasskeyList;
      try {
        list = await passkeys.list();
      } catch {
        setActionError(
          "Your passkeys and security keys could not be read, so nothing was changed. Try again.",
        );
        return;
      }
      const ok = await proof.run("turn off two-step verification", () => Promise.resolve(true));
      if (ok)
        setDialog({
          kind: "turnOff",
          keys: list.keys.filter((k) => k.state !== "removed"),
          hasApp,
        });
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
  const keys = load.keys;
  const two = sec.twoStep;
  const hasApp = two.enabledAt !== null;
  const usableKeys = keys?.keys.filter((k) => k.state === "usable").length ?? 0;
  const keysAsSecondStep = keys?.secondStepAllowed === true && usableKeys > 0;
  const keysRow = <PasskeysRow keys={keys} onOpen={onOpenSignInMethods} />;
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
                    After your {sso ? "single sign-on" : "password"}, WeMailIt asks for{" "}
                    {hasApp && keysAsSecondStep
                      ? "a code from your authenticator app or one of your keys."
                      : hasApp
                        ? "a code from your authenticator app."
                        : keysAsSecondStep
                          ? "one of your keys."
                          : "a recovery code: none of your keys can be used right now and you have no authenticator app."}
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
                    {two.enabledAt !== null
                      ? `Set up ${formatDay(two.enabledAt)}`
                      : "None. Your keys and recovery codes are your second step."}
                    {two.lastUsedAt !== null && ` · Last used ${formatWhen(two.lastUsedAt)}`}
                  </p>
                </div>
                <div className="row-acts">
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => {
                      void startEnrol(hasApp ? "replace" : "add");
                    }}
                  >
                    <Icon name="phone" size="sm" />
                    {hasApp ? "Replace Authenticator App" : "Set Up Authenticator App"}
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
                    your phone{keys && keys.keys.length > 0 ? " and keys" : ""}. They cannot be
                    shown again; make new ones to replace them.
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
              {keysRow}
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
                      void turnOff(hasApp);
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
              {keysRow}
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
          keys={dialog.keys}
          hasApp={dialog.hasApp}
          recovery={sec.session.kind === "recovery"}
          onCancel={() => {
            setDialog(null);
          }}
          onTurnOff={async (alsoRemovePasskeys) => {
            const result = await proof.run("turn off two-step verification", () =>
              account.disable(alsoRemovePasskeys),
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
            // The recovery sign-in cannot remove keys, so it is not offered the review:
            // the server sets no review there and would refuse it.
            if (sec.session.kind === "recovery") {
              afterChange("Password changed. Other sessions were signed out.", "page");
              return;
            }
            // D28: a key added by someone who had the old password would survive the change,
            // so the person's keys are listed next.
            // If the list cannot be read (tried twice), the person is told to check their keys:
            // the review is never skipped without a word.
            passkeys
              .list()
              .catch(() => passkeys.list())
              .then(
                (list) => {
                  const kept = list.keys.filter((k) => k.state !== "removed");
                  if (kept.length > 0) setDialog({ kind: "review", keys: kept, list });
                  else afterChange("Password changed. Other sessions were signed out.", "page");
                },
                () => {
                  afterChange(
                    "Password changed. Your passkeys could not be shown: check them on Sign-In Methods.",
                    "twoStep",
                  );
                },
              );
          }}
        />
      )}
      {dialog?.kind === "review" && (
        <PasswordReviewDialog
          keys={dialog.keys}
          keysOnly={dialog.list.twoStepOn && sec.twoStep.enabledAt === null}
          codesLeft={dialog.list.recoveryCodesLeft}
          onKeepAll={() => {
            // Recorded in the audit log as kept; the change itself is done either way.
            passkeys.passwordReview([]).catch(() => undefined);
            afterChange("Password changed. Other sessions were signed out.", "page");
          }}
          onRemove={async (remove) => {
            // The password just entered is the proof: only the session the change opened may
            // do this, once, within 15 minutes (`confirm_required` otherwise).
            const result = await passkeys.passwordReview(remove);
            switch (result.kind) {
              case "ok":
                afterChange(
                  result.removed > 0
                    ? `Password changed. ${String(result.removed)} key${result.removed === 1 ? "" : "s"} removed.`
                    : "Password changed. Other sessions were signed out.",
                  "page",
                );
                return null;
              case "lastSecondStep":
                return "One of these keys is your only second step and you have no recovery codes left, so nothing was removed. Replace it on Sign-In Methods first.";
              case "notFound":
                return "One of these keys was already removed. Check your keys on Sign-In Methods.";
              case "confirmRequired":
                return "The time to review your keys after the password change has passed. Remove keys on Sign-In Methods.";
            }
          }}
        />
      )}
      {proof.dialog}
    </>
  );
}

/** The two-step card's line about keys: they are managed on Sign-In Methods (D1). */
function PasskeysRow({
  keys,
  onOpen,
}: {
  keys: PasskeyList | null;
  onOpen?: (() => void) | undefined;
}) {
  let text: string;
  if (!keys) text = "Added and removed on Sign-In Methods.";
  else if (notOnThisServer(keys)) text = "Not available on this server.";
  else {
    const usable = keys.keys.filter((k) => k.state === "usable").length;
    if (!keys.secondStepAllowed)
      text =
        "Security keys as a second step are turned off on this server. Added and removed on Sign-In Methods.";
    else if (keys.keys.length === 0)
      text =
        "None yet. A key can be your second step instead of a code. Add one on Sign-In Methods.";
    else if (usable === 0)
      text =
        "None of your keys can be used right now (paused or made for an old address). Check them on Sign-In Methods.";
    else
      text = `${usable === 1 ? "1 key" : `${String(usable)} keys`} can be your second step instead of a code. Added and removed on Sign-In Methods.`;
  }
  return (
    <div className="set-row">
      <div>
        <p className="row-t">Passkeys And Security Keys</p>
        <p className="row-d">{text}</p>
      </div>
      <div className="row-acts">
        {onOpen && (
          <button type="button" className="btn btn-secondary" onClick={onOpen}>
            Manage On Sign-In Methods
          </button>
        )}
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
  mode: EnrolMode;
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
  const add = mode === "add";
  // Adding an app beside keys words like a replacement: two-step stays on throughout.
  const replace = mode === "replace" || add;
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
      ? add
        ? "Set Up Authenticator App"
        : replace
          ? "Replace Authenticator App"
          : "Set Up Two-Step Verification"
      : step.kind === "codes"
        ? "Save Your Recovery Codes"
        : add
          ? "Authenticator App Added"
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
              {add
                ? "Add WeMailIt to the authenticator app on your phone. Your keys and recovery codes keep working."
                : replace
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
              {add
                ? "Codes from your app now work beside your keys. Your recovery codes are unchanged."
                : replace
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
  keys,
  hasApp,
  recovery,
  onCancel,
  onTurnOff,
}: {
  keys: PasskeyView[];
  hasApp: boolean;
  /** A recovery sign-in: it cannot use Also Remove My Passkeys (the server answers 403). */
  recovery: boolean;
  onCancel: () => void;
  onTurnOff: (alsoRemovePasskeys: boolean) => Promise<void>;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [alsoRemove, setAlsoRemove] = useState(false);
  // D32: second-step-only keys go with it; keys that sign in stay unless ticked.
  const secondOnly = keys.filter((k) => k.use === "second_step");
  const signIn = keys.filter((k) => k.use === "sign_in");
  return (
    <Modal titleId={titleId} role="alertdialog" wide={keys.length > 0} onClose={onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Turn Off Two-Step Verification?
      </h2>
      {keys.length === 0 ? (
        <p className="dlg-text">
          Your password alone will protect this account.{" "}
          {hasApp ? "Your authenticator app and recovery codes stop" : "Your recovery codes stop"}{" "}
          working, and trusted browsers are forgotten. This is recorded in the audit log.
        </p>
      ) : (
        <>
          <ul className="dlg-list">
            <li>
              <Icon name="check" size="sm" />
              <span>
                Removes your {hasApp ? "authenticator app, " : ""}recovery codes and trusted
                browsers. You stay signed in everywhere. This is recorded in the audit log.
              </span>
            </li>
            {secondOnly.length > 0 && (
              <li>
                <Icon name="check" size="sm" />
                <span>
                  <b>Removed with it, because they only work as a second step:</b>{" "}
                  {secondOnly.map((k) => `${k.name} (Second Step Only)`).join(", ")}. Sessions where{" "}
                  {secondOnly.length === 1 ? "it was" : "they were"} the second step end.
                </span>
              </li>
            )}
            {signIn.length > 0 && (
              <li>
                <Icon name="passkey" size="sm" />
                <span>
                  {alsoRemove ? (
                    <>
                      <b>Removed too, as you chose:</b> {signIn.map((k) => k.name).join(", ")}.
                      Sessions signed in with them end.
                    </>
                  ) : (
                    <>
                      <b>Kept as passkeys that sign you in:</b>{" "}
                      {signIn.map((k) => k.name).join(", ")}. A passkey sign-in still checks your
                      fingerprint, face or PIN, so it counts as two steps by itself.
                    </>
                  )}
                </span>
              </li>
            )}
          </ul>
          {signIn.length > 0 && recovery && (
            <p className="dlg-text">
              The recovery sign-in cannot remove passkeys. Sign in normally to remove them.
            </p>
          )}
          {signIn.length > 0 && !recovery && (
            <div className="dlg-body">
              <div className="check">
                <input
                  type="checkbox"
                  id={`${id}-also`}
                  checked={alsoRemove}
                  aria-describedby={`${id}-also-help`}
                  onChange={(e) => {
                    setAlsoRemove(e.target.checked);
                  }}
                />
                <label htmlFor={`${id}-also`}>Also Remove My Passkeys</label>
                <p className="help" id={`${id}-also-help`}>
                  Then you sign in with your password alone.
                </p>
              </div>
            </div>
          )}
        </>
      )}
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
            onTurnOff(alsoRemove).then(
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

/**
 * After Change Password (passkeys.html, view 5; D28): the person's keys with their dates.
 * Each can be marked for removal (all kept unless chosen), then one request removes the
 * chosen ones: the server allows this once, right after the change.
 */
function PasswordReviewDialog({
  keys,
  keysOnly,
  codesLeft,
  onKeepAll,
  onRemove,
}: {
  keys: PasskeyView[];
  /** Two-step verification is on and keys are the only second step (no app). */
  keysOnly: boolean;
  codesLeft: number;
  onKeepAll: () => void;
  /** Resolves to a message when nothing was removed, or null. */
  onRemove: (remove: string[] | "all") => Promise<string | null>;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  const [marked, setMarked] = useState<ReadonlySet<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** A removal that takes every usable second step, waiting for Remove Anyway. */
  const [warned, setWarned] = useState<string[] | "all" | null>(null);

  const takesEverySecondStep = (remove: string[] | "all") => {
    if (!keysOnly) return false;
    const usable = keys.filter((k) => k.state === "usable");
    return usable.length > 0 && (remove === "all" || usable.every((k) => remove.includes(k.id)));
  };

  const send = (remove: string[] | "all") => {
    if (warned === null && takesEverySecondStep(remove)) {
      setWarned(remove);
      return;
    }
    setWarned(null);
    setBusy(true);
    setError(null);
    onRemove(remove).then(
      (message) => {
        setBusy(false);
        if (message) setError(message);
      },
      (err: unknown) => {
        setBusy(false);
        setError(failureMessage(err));
      },
    );
  };

  return (
    // Escape or a click outside never answers for the person: this review happens once, so
    // it closes only through Keep These Keys or a removal (passkeysweb-sec M1).
    <Modal titleId={titleId} wide onClose={() => undefined} className="pk-sheet">
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Password Changed. Check Your Passkeys.
      </h2>
      <p className="dlg-text">
        Your other sessions were signed out. If someone else knew your old password, they may have
        added a passkey or key. Keep the ones you recognise and remove the rest. Nothing is removed
        until you choose below; keys can also be removed later on Sign-In Methods.
      </p>
      <ul className="dlg-list pk-review" aria-label="Your Passkeys And Security Keys">
        {keys.map((k) => {
          const remove = marked.has(k.id);
          return (
            <li key={k.id} className={remove ? "with-act gone" : "with-act"}>
              <Icon name={kindTag(k) === "Passkey" ? "passkey" : "usbKey"} size="sm" />
              <span>
                <b>{k.name}</b> · {keyMeta(k)}
                {remove && <span className="tag tag-warn">Will Be Removed</span>}
              </span>
              <button
                type="button"
                className="btn btn-secondary"
                aria-label={remove ? `Keep ${k.name}` : `Remove ${k.name}`}
                disabled={busy}
                onClick={() => {
                  setWarned(null);
                  setMarked((m) => {
                    const next = new Set(m);
                    if (next.has(k.id)) next.delete(k.id);
                    else next.add(k.id);
                    return next;
                  });
                }}
              >
                {remove ? "Keep" : "Remove"}
              </button>
            </li>
          );
        })}
      </ul>
      <div className="dlg-body">
        {warned !== null && (
          <div className="callout warn" role="alert">
            <Icon name="alert" />
            <p>
              <b>
                {warned === "all" ? "These keys are" : "The keys you chose are"} your only second
                step.
              </b>{" "}
              Two-step verification stays on, and you would pass it only with a recovery code (
              {codesLeft === 1 ? "1 left" : `${String(codesLeft)} left`}) until you add a key or an
              authenticator app.
            </p>
          </div>
        )}
        <ErrorLine id={`${id}-err`} message={error} />
      </div>
      <div className="acts">
        {warned !== null ? (
          <>
            <button
              type="button"
              className="btn btn-secondary"
              data-autofocus
              disabled={busy}
              onClick={() => {
                setWarned(null);
              }}
            >
              Go Back
            </button>
            <button
              type="button"
              className="btn btn-danger"
              disabled={busy}
              onClick={() => {
                send(warned);
              }}
            >
              {busy ? "Removing…" : "Remove Anyway"}
            </button>
          </>
        ) : (
          <>
            <button
              type="button"
              className="btn btn-secondary"
              disabled={busy}
              onClick={() => {
                send("all");
              }}
            >
              Remove All Keys
            </button>
            {marked.size > 0 ? (
              <button
                type="button"
                className="btn btn-danger"
                disabled={busy}
                onClick={() => {
                  send([...marked]);
                }}
              >
                {busy
                  ? "Removing…"
                  : `Remove ${String(marked.size)} Key${marked.size === 1 ? "" : "s"}, Keep The Rest`}
              </button>
            ) : (
              <button
                type="button"
                className="btn btn-primary"
                data-autofocus
                disabled={busy}
                onClick={onKeepAll}
              >
                Keep These Keys
              </button>
            )}
          </>
        )}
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
