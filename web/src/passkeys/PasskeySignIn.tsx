/**
 * The sign-in page's passkey pieces (design/mockups/passkeys.html, view 1): the Sign In
 * With A Passkey button with its waiting state, and the notice above the form. The logic
 * is in usePasskeySignIn.ts.
 */

import { useEffect, useRef } from "react";

import { throttleMessage } from "../signin/signInText.ts";
import { Icon } from "../ui/Icon.tsx";
import { SIGN_IN_TEXT, wrongAddressText } from "./text.ts";
import type { PasskeyNotice } from "./usePasskeySignIn.ts";

export function PasskeyButton({
  waiting,
  blocked,
  onPress,
}: {
  waiting: boolean;
  blocked: boolean;
  onPress: () => void;
}) {
  return (
    <>
      <button
        type="button"
        className="btn btn-secondary btn-block signin-sso signin-passkey"
        disabled={waiting || blocked}
        aria-busy={waiting}
        onClick={onPress}
      >
        {waiting ? (
          <Icon name="loader" size="sm" className="signin-spin" />
        ) : (
          <Icon name="passkey" size="sm" />
        )}
        {waiting ? "Waiting For Your Passkey…" : "Sign In With A Passkey"}
      </button>
      {waiting && (
        <p className="signin-busy-note" role="status">
          <Icon name="info" size="sm" />
          <span>{SIGN_IN_TEXT.waitingStatus}</span>
        </p>
      )}
    </>
  );
}

/** The result of a passkey sign-in: focus moves to it, as for a wrong password. */
export function PasskeyNoticeLine({ notice }: { notice: PasskeyNotice }) {
  const ref = useRef<HTMLParagraphElement>(null);
  useEffect(() => {
    ref.current?.focus();
  }, [notice]);
  switch (notice.kind) {
    case "cancelled":
      return (
        <p ref={ref} className="signin-info" role="alert" tabIndex={-1}>
          <Icon name="info" size="sm" />
          <span>
            <b>{SIGN_IN_TEXT.cancelledLead}</b> {SIGN_IN_TEXT.cancelled}
          </span>
        </p>
      );
    case "expired":
      return (
        <p ref={ref} className="signin-note" role="alert" tabIndex={-1}>
          <Icon name="clock" size="sm" />
          <span>
            <b>{SIGN_IN_TEXT.expiredLead}</b> {SIGN_IN_TEXT.expired}
          </span>
        </p>
      );
    case "wrongAddress": {
      const t = wrongAddressText(notice.rpId, notice.here);
      return (
        <p ref={ref} className="signin-note" role="alert" tabIndex={-1}>
          <Icon name="globe" size="sm" />
          <span>
            <b>{t.lead}</b> {t.text}
          </span>
        </p>
      );
    }
    case "refused":
    case "throttled":
    case "network":
      return (
        <p ref={ref} className="signin-error" role="alert" tabIndex={-1}>
          <Icon name="alert" size="sm" />
          <span>
            {notice.kind === "refused"
              ? SIGN_IN_TEXT.refused
              : notice.kind === "throttled"
                ? throttleMessage(notice.seconds)
                : "Cannot reach the server. Check your connection and try again."}
          </span>
        </p>
      );
  }
}
