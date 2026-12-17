/**
 * The second step of a sign-in (`/auth/two-step/*`), after the password was accepted:
 * the code prompt, a recovery code instead, the required set-up, and saving recovery
 * codes. Follows views 1 to 3 and 6 of design/mockups/two-step-verification.html.
 *
 * Nothing opens mail before the server answers with a session. Codes, the setup key and
 * the recovery codes are kept in this component's state only.
 */

import { useCallback, useEffect, useRef, useState, type ReactNode, type SubmitEvent } from "react";

import { useClients } from "../api/clientsContext.ts";
import { ApiError, type PendingSignIn, type SessionUser, type TwoStepSetup } from "../api/types.ts";
import { lastStep, rememberStep } from "../passkeys/lastStep.ts";
import { KEY_STEP_TEXT } from "../passkeys/text.ts";
import { passkeysSupported } from "../passkeys/webauthn.ts";
import { BusyStatus, GoLabel, SignInFrame, StepLine } from "../signin/SignInFrame.tsx";
import { Icon } from "../ui/Icon.tsx";
import { KeyPrompt, SetUpKeyPrompt } from "./KeyStep.tsx";
import {
  OneTimeCodeField,
  RecoveryCodeField,
  RecoveryCodesBlock,
  SetupScan,
  WhoLine,
} from "./parts.tsx";
import { useFocusOn, useLock } from "./hooks.ts";
import { LostDisclosure } from "./proof.tsx";
import { useProof } from "./useProof.tsx";
import {
  CODE_ERRORS,
  codeFormError,
  firstFactorLine,
  LOCK_HELP,
  lockedMessage,
  NETWORK_ERROR,
  normaliseRecoveryCode,
  RECOVERY_ERRORS,
} from "./text.ts";

interface TwoStepPageProps {
  pending: PendingSignIn;
  /** The first step was a passkey (it turned two-step on, or no recovery codes are left). */
  passkey?: boolean;
  host: string;
  /** The session is open: show the mail window. */
  onSignedIn: (user: SessionUser) => void;
  /** Back to the sign-in page (signed out, or the pending sign-in ended). */
  onRestart: () => void;
}

type View =
  | { kind: "loading" }
  | { kind: "code" }
  /** Use Your Security Key (passkeys.html, view 2). */
  | { kind: "key" }
  /** Two-step verification is on, but no app and no usable key: a recovery code only (D9). */
  | { kind: "noUsable" }
  /** Stage `set_up` with keys allowed: a security key or the app (D30). */
  | { kind: "setUpChoice" }
  | { kind: "setUpKey" }
  | { kind: "recovery" }
  | { kind: "scan"; setup: TwoStepSetup }
  | { kind: "codes"; codes: string[]; reason: "set_up" | "none_left" }
  /** Stage `codes` after the last recovery code: make new ones first. */
  | { kind: "noneLeft" }
  /** Signed in with a recovery code; some are left. */
  | { kind: "afterRecovery"; user: SessionUser; left: number }
  /** New codes made after a recovery code sign-in (Account Security's route). */
  | { kind: "renewed"; user: SessionUser; codes: string[] }
  | { kind: "done"; user: SessionUser }
  | { kind: "expired" }
  /** The key must turn two-step verification on, and this browser has no passkeys. */
  | { kind: "keyBrowser" }
  | { kind: "failed"; message: string };

/** The server offers a key and this browser can use one. */
function keysHere(pending: PendingSignIn): boolean {
  return pending.securityKeyOffered && passkeysSupported();
}

function initialView(pending: PendingSignIn): View {
  if (pending.stage === "code") {
    // A usable key is offered first, unless a code was used last in this browser.
    if (keysHere(pending))
      return pending.appOffered && lastStep() === "code" ? { kind: "code" } : { kind: "key" };
    // Keys exist but this browser cannot use them: the app, or a recovery code. While two-step
    // verification is still off (`codeOffered` false) only the key can turn it on: no code
    // field that could never work (passkeysweb-cr M4, passkeysweb-sec L7).
    if (pending.securityKeyOffered) {
      if (pending.appOffered) return { kind: "code" };
      return pending.codeOffered ? { kind: "recovery" } : { kind: "keyBrowser" };
    }
    if (!pending.appOffered && pending.codeOffered) return { kind: "noUsable" };
    return { kind: "code" };
  }
  if (pending.stage === "set_up" && keysHere(pending)) return { kind: "setUpChoice" };
  if (pending.stage === "codes" && pending.codesReason === "none_left") return { kind: "noneLeft" };
  return { kind: "loading" };
}

/** How two-step verification was just set up, for the words after it. */
type Via = "app" | "key" | null;

export function TwoStepPage({
  pending: initial,
  passkey = false,
  host,
  onSignedIn,
  onRestart,
}: TwoStepPageProps) {
  const { twoStep, account } = useClients();
  const [pending, setPending] = useState(initial);
  const [view, setView] = useState<View>(() => initialView(initial));
  const [via, setVia] = useState<Via>(null);
  /** The last recovery code was used on this page (not a key or a passkey). */
  const [usedLastCode, setUsedLastCode] = useState(false);
  const [lockSeconds, lock] = useLock();
  // Its only proof is for Make New Codes right after signing in with a recovery code.
  const proof = useProof(account, true);
  const recovery = pending.kind === "recovery";
  const started = useRef(false);
  /**
   * A button's request is on its way (Make New Codes, Continue after the codes, Try
   * Again): the button shows the spinner and a second press sends nothing. The ref closes
   * the gap before the re-render.
   */
  const [working, setWorking] = useState(false);
  const workingRef = useRef(false);
  const once = async (run: () => Promise<void>) => {
    if (workingRef.current) return;
    workingRef.current = true;
    setWorking(true);
    try {
      await run();
    } finally {
      workingRef.current = false;
      setWorking(false);
    }
  };

  const fail = useCallback((err: unknown) => {
    setView({
      kind: "failed",
      message: err instanceof ApiError && err.status !== 0 ? err.message : NETWORK_ERROR,
    });
  }, []);

  /** After `wrong_step`: ask the server where the sign-in stands and continue there. */
  const resync = useCallback(async () => {
    try {
      const fresh = await twoStep.getPending();
      if (!fresh) {
        setView({ kind: "expired" });
        return;
      }
      started.current = false;
      setPending(fresh);
      setView(initialView(fresh));
    } catch (err: unknown) {
      fail(err);
    }
  }, [twoStep, fail]);

  // Stages that need the server first: the set-up key, or codes after a reload.
  useEffect(() => {
    if (view.kind !== "loading" || started.current) return;
    started.current = true;
    const load = async () => {
      if (pending.stage === "set_up") {
        const result = await twoStep.startSetup();
        if (result.kind === "ok") setView({ kind: "scan", setup: result.setup });
        else if (result.kind === "expired") setView({ kind: "expired" });
        else await resync();
      } else {
        const result = await twoStep.newRecoveryCodes();
        if (result.kind === "ok")
          setView({ kind: "codes", codes: result.codes, reason: pending.codesReason ?? "set_up" });
        else if (result.kind === "expired") setView({ kind: "expired" });
        else await resync();
      }
    };
    load().catch(fail);
  }, [view.kind, pending, twoStep, resync, fail]);

  const signOut = async () => {
    try {
      await twoStep.cancel();
    } catch {
      // Ended on the server or not: the sign-in page is the right place now.
    }
    onRestart();
  };

  const makeNewCodes = async () => {
    try {
      const result = await twoStep.newRecoveryCodes();
      if (result.kind === "ok")
        setView({ kind: "codes", codes: result.codes, reason: "none_left" });
      else if (result.kind === "expired") setView({ kind: "expired" });
      else await resync();
    } catch (err: unknown) {
      fail(err);
    }
  };

  const finish = async (after: "done" | "mail") => {
    try {
      const result = await twoStep.finish();
      if (result.kind === "ok") {
        if (after === "done") setView({ kind: "done", user: result.user });
        else onSignedIn(result.user);
      } else if (result.kind === "expired") setView({ kind: "expired" });
      else await resync();
    } catch (err: unknown) {
      fail(err);
    }
  };

  /** "Make New Codes" after signing in with a recovery code: Account Security's route. */
  const renewSignedIn = async (user: SessionUser) => {
    try {
      const result = await proof.run("make new recovery codes", () => account.newRecoveryCodes());
      if (result?.kind === "ok") setView({ kind: "renewed", user, codes: result.codes });
    } catch (err: unknown) {
      fail(err);
    }
  };

  const who = (sub: string) => (
    <WhoLine name={pending.user.name} email={pending.user.email} sub={sub} />
  );
  const firstFactor = passkey ? "WeMailIt Account · Passkey Accepted" : firstFactorLine(pending);
  const recoveryCodeLine = firstFactorLine(pending).replace(
    "Password Accepted",
    "Recovery Code Accepted",
  );
  const keyHandlers = {
    onExpired: () => {
      setView({ kind: "expired" });
    },
    onWrongStep: () => {
      void resync();
    },
    onUnavailable: () => {
      void resync();
    },
  };
  /** After a key: a session, or (null) the codes stage, where the server now stands. */
  const afterKey = (user: SessionUser | null) => {
    if (user) onSignedIn(user);
    else void resync();
  };
  const signOutFoot = (lead: string) => (
    <div className="row">
      {lead}
      <button
        type="button"
        className="link-btn"
        onClick={() => {
          void signOut();
        }}
      >
        <Icon name="signOut" size="sm" />
        Sign Out
      </button>
    </div>
  );
  const lockedHelp = <p className="help">{LOCK_HELP}</p>;

  let card: ReactNode;
  switch (view.kind) {
    case "loading":
      card = (
        <AuthCard title="Two-Step Verification" host={host} recovery={recovery} focusKey="loading">
          <p className="help" role="status">
            Loading…
          </p>
        </AuthCard>
      );
      break;
    case "code":
      card = (
        <AuthCard
          title="Enter Your Code"
          host={host}
          recovery={recovery}
          focusKey="code"
          who={who(firstFactor)}
          foot={signOutFoot(recovery ? "Not now?" : "Wrong account or not now?")}
        >
          <CodePrompt
            pending={pending}
            locked={lockSeconds}
            lockedHelp={lockedHelp}
            onLock={lock}
            onSignedIn={onSignedIn}
            onExpired={() => {
              setView({ kind: "expired" });
            }}
            onWrongStep={() => {
              void resync();
            }}
            onUseRecovery={() => {
              setView({ kind: "recovery" });
            }}
            onUseKey={
              keysHere(pending)
                ? () => {
                    setView({ kind: "key" });
                  }
                : undefined
            }
          />
          {recovery && <LostDisclosure email={pending.user.email} />}
        </AuthCard>
      );
      break;
    case "key":
      card = (
        <AuthCard
          title="Use Your Security Key"
          host={host}
          recovery={recovery}
          focusKey="key"
          who={who(firstFactor)}
          foot={signOutFoot(recovery ? "Not now?" : "Wrong account or not now?")}
        >
          <KeyPrompt
            pending={pending}
            locked={lockSeconds}
            lockedHelp={lockedHelp}
            onLock={lock}
            onDone={afterKey}
            {...keyHandlers}
            onUseCode={() => {
              setView({ kind: "code" });
            }}
            onUseRecovery={() => {
              setView({ kind: "recovery" });
            }}
          />
          {recovery && <LostDisclosure email={pending.user.email} />}
        </AuthCard>
      );
      break;
    case "noUsable":
      card = (
        <AuthCard
          eyebrow={recovery ? undefined : "Step 2 Of 2"}
          title="Use A Recovery Code"
          host={host}
          recovery={recovery}
          focusKey="no-usable"
          who={who(firstFactor)}
          foot={signOutFoot(recovery ? "Not now?" : "Wrong account or not now?")}
        >
          <div className="callout warn" role="alert">
            <Icon name="alert" />
            <div>
              <p>
                <strong>{KEY_STEP_TEXT.noUsableLead}</strong> {KEY_STEP_TEXT.noUsable}
              </p>
            </div>
          </div>
          <RecoveryCodePrompt
            locked={lockSeconds}
            lockedHelp={lockedHelp}
            onLock={lock}
            onResult={(user, left) => {
              if (user === null) {
                setUsedLastCode(true);
                setView({ kind: "noneLeft" });
              } else if (recovery) onSignedIn(user);
              else setView({ kind: "afterRecovery", user, left });
            }}
            onExpired={() => {
              setView({ kind: "expired" });
            }}
            onWrongStep={() => {
              void resync();
            }}
          />
          <p className="help">{KEY_STEP_TEXT.noUsableHint}</p>
        </AuthCard>
      );
      break;
    case "setUpChoice":
      card = (
        <AuthCard
          eyebrow="Step 1 Of 2"
          title="Set Up A Second Step"
          host={host}
          recovery={recovery}
          focusKey="set-up-choice"
          who={who(firstFactor)}
          foot={signOutFoot("You cannot open mail until this is set up.")}
        >
          <RequiredCallout pending={pending} />
          <p className="help">
            {pending.method === "single_sign_on"
              ? "Your single sign-on provider signed you in. WeMailIt also asks for a second step from people like you. Choose how; you can add the other later."
              : "WeMailIt asks for a second step after your password. Choose how; you can add the other later."}
          </p>
          <div className="auth-form">
            <button
              type="button"
              className="btn btn-primary btn-block signin-sso"
              onClick={() => {
                setView({ kind: "setUpKey" });
              }}
            >
              <Icon name="usbKey" size="sm" />
              Use A Security Key Or Passkey
            </button>
            <button
              type="button"
              className="btn btn-secondary btn-block signin-sso"
              onClick={() => {
                started.current = false;
                setView({ kind: "loading" });
              }}
            >
              <Icon name="shield" size="sm" />
              Set Up Authenticator App
            </button>
          </div>
          <p className="help">
            The key is your second step only;{" "}
            {pending.method === "single_sign_on"
              ? "your single sign-on provider stays how you sign in"
              : pending.method === "mailbox_login"
                ? "your mailbox password stays how you sign in"
                : "your password stays how you sign in"}
            . Recovery codes are shown next, as for an app.
          </p>
        </AuthCard>
      );
      break;
    case "setUpKey":
      card = (
        <AuthCard
          eyebrow="Step 1 Of 2"
          title="Add A Security Key"
          host={host}
          recovery={recovery}
          focusKey="set-up-key"
          who={who(firstFactor)}
          foot={signOutFoot("You cannot open mail until this is set up.")}
        >
          <SetUpKeyPrompt
            locked={lockSeconds}
            onLock={lock}
            {...keyHandlers}
            onAdded={() => {
              setVia("key");
              started.current = false;
              setPending((p) => ({ ...p, stage: "codes", codesReason: "set_up" }));
              setView({ kind: "loading" });
            }}
          />
          <div className="row-links">
            <button
              type="button"
              className="link-btn"
              onClick={() => {
                setView({ kind: "setUpChoice" });
              }}
            >
              Choose Another Way
            </button>
          </div>
        </AuthCard>
      );
      break;
    case "recovery":
      card = (
        <AuthCard
          title="Use A Recovery Code"
          host={host}
          recovery={recovery}
          focusKey="recovery"
          who={who(firstFactor)}
          foot={signOutFoot(recovery ? "Not now?" : "Wrong account or not now?")}
        >
          <RecoveryCodePrompt
            locked={lockSeconds}
            lockedHelp={lockedHelp}
            onLock={lock}
            onResult={(user, left) => {
              if (user === null) {
                setUsedLastCode(true);
                setView({ kind: "noneLeft" });
              } else if (recovery) onSignedIn(user);
              else setView({ kind: "afterRecovery", user, left });
            }}
            onExpired={() => {
              setView({ kind: "expired" });
            }}
            onWrongStep={() => {
              void resync();
            }}
            onUseApp={
              pending.appOffered
                ? () => {
                    setView({ kind: "code" });
                  }
                : undefined
            }
            onUseKey={
              keysHere(pending)
                ? () => {
                    setView({ kind: "key" });
                  }
                : undefined
            }
          />
          <p className="help">
            {pending.securityKeyOffered
              ? "Lost your keys, your app and your codes? Ask your administrator to reset two-step verification for your account."
              : "Lost your app and your codes? Ask your administrator to reset two-step verification for your account."}
          </p>
        </AuthCard>
      );
      break;
    case "afterRecovery": {
      const { user, left } = view;
      card = (
        <AuthCard
          title="Signed In With A Recovery Code"
          host={host}
          recovery={recovery}
          focusKey="after"
          who={who(recoveryCodeLine)}
        >
          {left > 3 ? (
            <>
              <div className="callout ok">
                <Icon name="checkCircle" />
                <div>
                  <p>
                    <strong>Signed in. That code is now used up.</strong>
                  </p>
                  <p>You have {left} recovery codes left.</p>
                </div>
              </div>
              <p className="help">
                Lost your phone? After signing in, replace your authenticator app in Account
                Security.
              </p>
              <div className="btn-row">
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => {
                    onSignedIn(user);
                  }}
                >
                  Continue To Mail
                </button>
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => {
                    void renewSignedIn(user);
                  }}
                >
                  Make New Codes
                </button>
              </div>
            </>
          ) : (
            <>
              <div className="callout warn">
                <Icon name="alert" />
                <div>
                  <p>
                    <strong>
                      Only {left} recovery code{left === 1 ? "" : "s"} left.
                    </strong>
                  </p>
                  <p>Make new codes now, so you are not locked out if you use them up.</p>
                </div>
              </div>
              <div className="btn-row">
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => {
                    void renewSignedIn(user);
                  }}
                >
                  Make New Codes
                </button>
                <button
                  type="button"
                  className="btn btn-ghost"
                  onClick={() => {
                    onSignedIn(user);
                  }}
                >
                  Remind Me Later
                </button>
              </div>
            </>
          )}
        </AuthCard>
      );
      break;
    }
    case "noneLeft":
      card = (
        <AuthCard
          title={usedLastCode ? "Signed In With A Recovery Code" : "Make New Recovery Codes"}
          host={host}
          recovery={recovery}
          focusKey="none-left"
          who={who(usedLastCode ? recoveryCodeLine : firstFactor)}
          foot={signOutFoot("Not now?")}
        >
          <div className="callout bad">
            <Icon name="alert" />
            <div>
              {usedLastCode ? (
                <>
                  <p>
                    <strong>That was your last recovery code.</strong>
                  </p>
                  <p>
                    Make new codes before you continue. Your authenticator app, if you still have
                    it, keeps working.
                  </p>
                </>
              ) : (
                <>
                  <p>
                    <strong>You have no recovery codes left.</strong>
                  </p>
                  <p>
                    Make new codes before you continue, so you can still get in if you lose your
                    keys.
                  </p>
                </>
              )}
            </div>
          </div>
          <button
            type="button"
            className="btn btn-primary btn-block signin-go"
            disabled={working}
            aria-busy={working}
            onClick={() => {
              void once(makeNewCodes);
            }}
          >
            <GoLabel busy={working} label="Make New Codes" busyLabel="Making New Codes…" />
          </button>
        </AuthCard>
      );
      break;
    case "scan":
      card = (
        <AuthCard
          eyebrow="Step 1 Of 2"
          title="Set Up Two-Step Verification"
          host={host}
          recovery={recovery}
          focusKey="scan"
          who={who(firstFactor)}
          foot={signOutFoot("You cannot open mail until this is set up.")}
        >
          <RequiredCallout pending={pending} />
          <SetupScan
            setup={view.setup}
            idPrefix="en"
            go
            locked={lockSeconds !== null}
            lockedHelp={lockedHelp}
            onVerify={async (code) => {
              try {
                const result = await twoStep.confirmSetup(code);
                switch (result.kind) {
                  case "ok":
                    setVia("app");
                    setView({ kind: "codes", codes: result.recoveryCodes, reason: "set_up" });
                    return null;
                  case "invalid":
                    return CODE_ERRORS.wrong;
                  case "alreadyUsed":
                    return CODE_ERRORS.used;
                  case "throttled":
                    lock(result.retryAfterSeconds);
                    return lockedMessage(result.retryAfterSeconds);
                  case "expired":
                    setView({ kind: "expired" });
                    return null;
                  case "wrongStep":
                    await resync();
                    return null;
                }
              } catch {
                return NETWORK_ERROR;
              }
            }}
          />
        </AuthCard>
      );
      break;
    case "codes": {
      const afterSetUp = view.reason === "set_up";
      card = (
        <AuthCard
          eyebrow={afterSetUp ? "Step 2 Of 2" : undefined}
          title={afterSetUp ? "Save Your Recovery Codes" : "Your New Recovery Codes"}
          host={host}
          recovery={recovery}
          focusKey={`codes-${view.reason}`}
          who={who(afterSetUp || !usedLastCode ? firstFactor : recoveryCodeLine)}
          foot={afterSetUp ? signOutFoot("You cannot open mail until this is set up.") : undefined}
        >
          {afterSetUp ? (
            <div className="callout ok">
              <Icon name="checkCircle" />
              <div>
                <p>
                  <strong>
                    {via === "app"
                      ? "Authenticator app added."
                      : via === "key"
                        ? "Security key added."
                        : "Two-step verification is now on."}
                  </strong>{" "}
                  One more step.
                </p>
              </div>
            </div>
          ) : (
            <div className="callout warn">
              <Icon name="alert" />
              <div>
                <p>
                  <strong>Your old recovery codes no longer work.</strong> Replace the saved copy
                  with these.
                </p>
              </div>
            </div>
          )}
          <p className="lede-sm">
            If you lose your phone, each code signs you in once instead of a code from the app. Keep
            them somewhere safe, such as your password manager or on paper. They are not shown
            again.
          </p>
          <RecoveryCodesBlock
            codes={view.codes}
            account={pending.user.email}
            host={host}
            submitLabel={afterSetUp ? "Continue" : "Continue To Mail"}
            go
            busy={working}
            onSaved={() => once(() => finish(afterSetUp ? "done" : "mail"))}
          />
        </AuthCard>
      );
      break;
    }
    case "renewed": {
      const { user, codes } = view;
      card = (
        <AuthCard
          title="Your New Recovery Codes"
          host={host}
          recovery={recovery}
          focusKey="renewed"
          who={who(recoveryCodeLine)}
        >
          <div className="callout warn">
            <Icon name="alert" />
            <div>
              <p>
                <strong>Your old recovery codes no longer work.</strong> Replace the saved copy with
                these.
              </p>
            </div>
          </div>
          <RecoveryCodesBlock
            codes={codes}
            account={pending.user.email}
            host={host}
            submitLabel="Continue To Mail"
            go
            onSaved={() => {
              onSignedIn(user);
            }}
          />
        </AuthCard>
      );
      break;
    }
    case "done": {
      const { user } = view;
      card = (
        <AuthCard
          title="Two-Step Verification Is On"
          host={host}
          recovery={recovery}
          focusKey="done"
          who={who(firstFactor.replace("Password Accepted", "Two-Step Verification On"))}
        >
          <span className="done-mark">
            <Icon name="check" />
          </span>
          <p className="lede-sm">
            {via === "app"
              ? "From now on WeMailIt asks for a code from your app after your password. Keep your recovery codes safe."
              : via === "key"
                ? "From now on WeMailIt asks for your security key after you sign in. Keep your recovery codes safe."
                : "From now on WeMailIt asks for a second step when you sign in with your password. Keep your recovery codes safe."}
          </p>
          <button
            type="button"
            className="btn btn-primary btn-block signin-go"
            onClick={() => {
              onSignedIn(user);
            }}
          >
            <GoLabel label={recovery ? "Continue" : "Continue To Mail"} />
          </button>
        </AuthCard>
      );
      break;
    }
    case "keyBrowser":
      // Two-step verification must be turned on with the person's key (D9), and this
      // browser cannot use keys: no code or recovery code can work here, so none is asked.
      card = (
        <AuthCard
          title="This Browser Cannot Use Your Key"
          host={host}
          recovery={recovery}
          focusKey="keyBrowser"
          who={who(firstFactor)}
        >
          <div className="callout warn" role="alert">
            <Icon name="alert" />
            <div>
              <p>
                <strong>This server now needs a second step, and yours is your passkey.</strong>{" "}
                This browser cannot use passkeys or security keys. Sign in from a browser that has
                them, such as a current Edge, Chrome, Firefox or Safari, or ask your administrator
                for help.
              </p>
            </div>
          </div>
          <button
            type="button"
            className="btn btn-primary btn-block signin-go"
            onClick={() => {
              void signOut();
            }}
          >
            <GoLabel label="Back To Sign In" />
          </button>
        </AuthCard>
      );
      break;
    case "expired":
      card = (
        <AuthCard title="Sign In Again" host={host} recovery={recovery} focusKey="expired">
          <div className="callout warn">
            <Icon name="alert" />
            <div>
              <p>
                <strong>This sign-in has ended.</strong> It waits a few minutes for the second step,
                or it was ended in another tab. Sign in again with your password.
              </p>
            </div>
          </div>
          <button type="button" className="btn btn-primary btn-block signin-go" onClick={onRestart}>
            <GoLabel label="Sign In Again" />
          </button>
        </AuthCard>
      );
      break;
    case "failed":
      card = (
        <AuthCard
          title="Something Went Wrong"
          host={host}
          recovery={recovery}
          focusKey="failed"
          foot={signOutFoot("Not now?")}
        >
          <p className="signin-error" role="alert">
            <Icon name="alert" size="sm" />
            {view.message}
          </p>
          <button
            type="button"
            className="btn btn-primary btn-block signin-go"
            disabled={working}
            aria-busy={working}
            onClick={() => {
              void once(resync);
            }}
          >
            <GoLabel busy={working} label="Try Again" busyLabel="Trying Again…" />
          </button>
        </AuthCard>
      );
      break;
  }

  return (
    <SignInFrame
      label="Two-Step Verification"
      mainClassName="twostep-page"
      wide={view.kind === "scan"}
    >
      <div className="auth-wrap">{card}</div>
      <BusyStatus busy={working} text="Checking with the server." />
      {proof.dialog}
    </SignInFrame>
  );
}

function RequiredCallout({ pending }: { pending: PendingSignIn }) {
  const opens =
    pending.kind === "recovery"
      ? "the recovery session starts when you are done."
      : "your mail opens when you are done.";
  return (
    <div className="callout">
      <Icon name="shield" />
      <div>
        {pending.requiredFor === "you" ? (
          <p>
            <strong>You chose this during setup.</strong> Set up two-step verification now; {opens}
          </p>
        ) : (
          <p>
            <strong>Required on this server.</strong> This server requires two-step verification for{" "}
            {pending.requiredFor === "everyone" ? "everyone" : "administrators"}. Set it up now;{" "}
            {opens}
          </p>
        )}
      </div>
    </div>
  );
}

interface AuthCardProps {
  title: string;
  eyebrow?: string | undefined;
  host: string;
  /** The recovery sign-in: labelled as such. */
  recovery: boolean;
  /** The heading takes the focus whenever this changes (a new step). */
  focusKey: string;
  who?: ReactNode;
  foot?: ReactNode;
  children: ReactNode;
}

/** The sign-in card of the two-step screens (the sign-in page's card family). */
function AuthCard({
  title,
  eyebrow,
  host,
  recovery,
  focusKey,
  who,
  foot,
  children,
}: AuthCardProps) {
  const titleRef = useFocusOn<HTMLHeadingElement>(focusKey);
  return (
    <section className="auth" aria-labelledby="twostep-title">
      <div className="auth-stepline">
        <StepLine warn={recovery}>
          {recovery ? "Administrator Recovery" : "Two-Step Verification"}
        </StepLine>
        {recovery && <span className="tag tag-warn">Recovery Sign-In</span>}
      </div>
      {eyebrow && <p className="auth-eyebrow">{eyebrow}</p>}
      <h1 className="auth-title signin-title" id="twostep-title" tabIndex={-1} ref={titleRef}>
        {title}
      </h1>
      <p className="host">{host}</p>
      {who}
      <div className="auth-body">{children}</div>
      {foot && <div className="auth-foot">{foot}</div>}
    </section>
  );
}

interface PromptProps {
  locked: number | null;
  lockedHelp: ReactNode;
  onLock: (seconds: number) => void;
  onExpired: () => void;
  onWrongStep: () => void;
}

function CodePrompt({
  pending,
  locked,
  lockedHelp,
  onLock,
  onSignedIn,
  onExpired,
  onWrongStep,
  onUseRecovery,
  onUseKey,
}: PromptProps & {
  pending: PendingSignIn;
  onSignedIn: (user: SessionUser) => void;
  onUseRecovery: () => void;
  /** Only when the person has a usable key. */
  onUseKey?: (() => void) | undefined;
}) {
  const { twoStep } = useClients();
  const [code, setCode] = useState("");
  const [trust, setTrust] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const isLocked = locked !== null;

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy || isLocked) return;
    const local = codeFormError(code);
    if (local) {
      setError(local);
      inputRef.current?.focus();
      return;
    }
    setBusy(true);
    try {
      const result = await twoStep.submitCode(code, trust);
      switch (result.kind) {
        case "ok":
          rememberStep("code");
          onSignedIn(result.user);
          return;
        case "invalid":
          setError(CODE_ERRORS.wrong);
          break;
        case "alreadyUsed":
          setError(CODE_ERRORS.used);
          break;
        case "throttled":
          onLock(result.retryAfterSeconds);
          setError(lockedMessage(result.retryAfterSeconds));
          break;
        case "expired":
          onExpired();
          return;
        case "wrongStep":
          onWrongStep();
          return;
      }
    } catch {
      setError(NETWORK_ERROR);
    } finally {
      setBusy(false);
    }
    setCode("");
    inputRef.current?.focus();
  };

  const shownError = isLocked ? lockedMessage(locked) : error;
  return (
    <form
      className="auth-form"
      noValidate
      aria-label="Enter Your Code"
      onSubmit={(e) => {
        void submit(e);
      }}
    >
      <OneTimeCodeField
        id="tsv-otp"
        value={code}
        inputRef={inputRef}
        disabled={isLocked}
        onChange={(v) => {
          setCode(v);
        }}
        help="Open your authenticator app and enter the code shown for WeMailIt."
        error={shownError}
      />
      {isLocked && lockedHelp}
      {pending.trustBrowserOffered && (
        <div className="check">
          <input
            type="checkbox"
            id="tsv-trust"
            checked={trust}
            disabled={isLocked}
            aria-describedby="tsv-trust-help"
            onChange={(e) => {
              setTrust(e.target.checked);
            }}
          />
          <label htmlFor="tsv-trust">Trust This Browser For 30 Days</label>
          <p className="help" id="tsv-trust-help">
            Skips the code on this browser, not the password. Do not choose this on a shared
            computer.
          </p>
        </div>
      )}
      <button
        type="submit"
        className="btn btn-primary btn-block signin-go"
        disabled={busy || isLocked}
        aria-busy={busy}
      >
        <GoLabel busy={busy} label="Verify" busyLabel="Checking…" />
      </button>
      <BusyStatus busy={busy} text="Checking the code with the server." />
      <div className="row-links">
        {onUseKey && (
          <button type="button" className="link-btn" onClick={onUseKey}>
            <Icon name="usbKey" size="sm" />
            Use Your Security Key Instead
          </button>
        )}
        <button type="button" className="link-btn" disabled={isLocked} onClick={onUseRecovery}>
          Use A Recovery Code Instead
        </button>
      </div>
    </form>
  );
}

function RecoveryCodePrompt({
  locked,
  lockedHelp,
  onLock,
  onResult,
  onExpired,
  onWrongStep,
  onUseApp,
  onUseKey,
}: PromptProps & {
  onResult: (user: SessionUser | null, left: number) => void;
  /** Only when the person has an app / a usable key. */
  onUseApp?: (() => void) | undefined;
  onUseKey?: (() => void) | undefined;
}) {
  const { twoStep } = useClients();
  const [code, setCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const isLocked = locked !== null;

  const submit = async (e: SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy || isLocked) return;
    const value = normaliseRecoveryCode(code);
    if (!value) {
      setError(RECOVERY_ERRORS.empty);
      inputRef.current?.focus();
      return;
    }
    setBusy(true);
    try {
      const result = await twoStep.submitRecoveryCode(value);
      switch (result.kind) {
        case "ok":
          onResult(result.user, result.recoveryCodesLeft);
          return;
        case "invalid":
        case "alreadyUsed":
          setError(RECOVERY_ERRORS.wrong);
          break;
        case "throttled":
          onLock(result.retryAfterSeconds);
          setError(lockedMessage(result.retryAfterSeconds));
          break;
        case "expired":
          onExpired();
          return;
        case "wrongStep":
          onWrongStep();
          return;
      }
    } catch {
      setError(NETWORK_ERROR);
    } finally {
      setBusy(false);
    }
    inputRef.current?.focus();
  };

  const shownError = isLocked ? lockedMessage(locked) : error;
  return (
    <form
      className="auth-form"
      noValidate
      aria-label="Use A Recovery Code"
      onSubmit={(e) => {
        void submit(e);
      }}
    >
      <RecoveryCodeField
        id="tsv-rc"
        value={code}
        inputRef={inputRef}
        disabled={isLocked}
        onChange={(v) => {
          setCode(v);
          setError(null);
        }}
        error={shownError}
      />
      {isLocked && lockedHelp}
      <button
        type="submit"
        className="btn btn-primary btn-block signin-go"
        disabled={busy || isLocked}
        aria-busy={busy}
      >
        <GoLabel busy={busy} label="Verify" busyLabel="Checking…" />
      </button>
      <BusyStatus busy={busy} text="Checking the recovery code with the server." />
      {(onUseApp || onUseKey) && (
        <div className="row-links">
          {onUseKey && (
            <button type="button" className="link-btn" onClick={onUseKey}>
              Use Your Security Key Instead
            </button>
          )}
          {onUseApp && (
            <button type="button" className="link-btn" onClick={onUseApp}>
              Use Authenticator App Instead
            </button>
          )}
        </div>
      )}
    </form>
  );
}
