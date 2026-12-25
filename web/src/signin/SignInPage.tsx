import { useEffect, useState } from "react";

import { useClients } from "../api/clientsContext.ts";
import type { PendingSignIn, SessionUser, SignInMethods } from "../api/types.ts";
import { PasskeyButton, PasskeyNoticeLine } from "../passkeys/PasskeySignIn.tsx";
import { usePasskeySignIn } from "../passkeys/usePasskeySignIn.ts";
import { Icon } from "../ui/Icon.tsx";
import { SignInCard } from "./SignInCard.tsx";
import { SignInFrame, StepLine } from "./SignInFrame.tsx";

interface SignInPageProps {
  methods: SignInMethods;
  onSignedIn: (user: SessionUser) => void;
  /** The password was right and a second step is needed (`passkey`: after a passkey). */
  onTwoStep: (pending: PendingSignIn, passkey?: boolean) => void;
}

/**
 * The server sends the browser back to `/?sso=failed` when single sign-on did not work,
 * for whatever reason (the reason is in the audit log, never in the address bar).
 */
const SSO_FAILED = "Single sign-on did not work. Try again, or ask your administrator for help.";

/** `/?sso=no_access`: the provider's groups do not let this person in. */
function NoAccess({ methods }: { methods: SignInMethods }) {
  const only = methods.sso.length === 1 ? methods.sso[0]?.name : undefined;
  return (
    <span>
      <strong>You Do Not Have Access Yet.</strong> {only ?? "The provider"} signed you in, but your
      account there is not allowed to use WeMailIt. Ask your administrator for access, then try
      again.
    </span>
  );
}

function ssoAnswerInAddress(): "failed" | "no_access" | null {
  const sso = new URLSearchParams(window.location.search).get("sso");
  return sso === "failed" || sso === "no_access" ? sso : null;
}

/** The web sign-in page: shown when the server is set up and nobody is signed in. */
export function SignInPage({ methods, onSignedIn, onTwoStep }: SignInPageProps) {
  const { auth, passkeys } = useClients();
  const [ssoAnswer] = useState(ssoAnswerInAddress);
  const nothingOn =
    methods.local === "off" && methods.mailbox === "off" && methods.sso.length === 0;
  // A passkey signs in through the WeMailIt password (D33): offered only while it is on.
  const passkey = usePasskeySignIn(
    passkeys,
    onSignedIn,
    (pending) => {
      onTwoStep(pending, true);
    },
    methods.local === "on",
  );

  // Show the message once: a reload or a bookmark must not repeat it.
  useEffect(() => {
    if (ssoAnswerInAddress() === null) return;
    window.history.replaceState(window.history.state, "", window.location.pathname);
  }, []);

  return (
    <SignInFrame label="Sign In">
      {nothingOn ? (
        <section className="signin signin--live">
          <StepLine>Welcome Back</StepLine>
          <h1 className="signin-title">Sign In</h1>
          <p className="host">{window.location.host}</p>
          <p className="signin-error" role="alert">
            <Icon name="alert" size="sm" />
            This server has no sign-in method turned on. Ask your administrator to use the recovery
            sign-in.
          </p>
        </section>
      ) : (
        <SignInCard
          methods={methods}
          host={window.location.host}
          mode="live"
          notice={
            ssoAnswer === "no_access" ? (
              <NoAccess methods={methods} />
            ) : ssoAnswer === "failed" ? (
              SSO_FAILED
            ) : undefined
          }
          passkey={
            passkey.offered ? (
              <PasskeyButton
                waiting={passkey.waiting}
                blocked={passkey.blockedUntil !== null}
                onPress={passkey.start}
              />
            ) : undefined
          }
          passkeyNotice={passkey.notice ? <PasskeyNoticeLine notice={passkey.notice} /> : undefined}
          passkeyAutofill={passkey.autofill}
          onSignIn={async (kind, email, password) => {
            // The password form answers for itself: an older passkey notice would sit above
            // its own error as a second alert.
            passkey.clearNotice();
            const result = await auth.login(kind, email, password);
            if (result.kind === "ok") onSignedIn(result.user);
            else if (result.kind === "twoStep") onTwoStep(result.pending);
            return result;
          }}
          onSso={(slug) => {
            auth.startSso(slug);
          }}
        />
      )}
    </SignInFrame>
  );
}
