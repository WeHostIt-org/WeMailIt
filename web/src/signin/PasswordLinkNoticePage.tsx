/**
 * The one-time notice after a WeMailIt password was set with an administrator's link
 * (design/mockups/admin-password-reset.html view 6, D17): who made the link, when, and
 * when and where the password was set. It comes after the sign-in and the second step,
 * before Mail, once. With keys, Review My Passkeys opens Account Security, where the
 * person's keys are listed.
 */

import { useEffect, useRef, useState } from "react";

import type { PasswordLinkNotice } from "../api/passwordLinks.ts";
import { formatWhen } from "../twostep/text.ts";
import { Icon } from "../ui/Icon.tsx";
import { SignInFrame, StepLine } from "./SignInFrame.tsx";

function capitalFirst(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export function PasswordLinkNoticePage({
  notice,
  dismiss,
  onContinue,
  onReviewKeys,
  nowMs = Date.now,
}: {
  notice: PasswordLinkNotice;
  /** Records that it was seen (it is not shown again). */
  dismiss: () => Promise<unknown>;
  onContinue: () => void;
  onReviewKeys: () => void;
  nowMs?: () => number;
}) {
  const titleRef = useRef<HTMLHeadingElement>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    titleRef.current?.focus();
  }, []);

  const go = async (next: () => void) => {
    if (busy) return;
    setBusy(true);
    // Whether or not the server records it, the person goes on; it would show once more.
    await dismiss().catch(() => undefined);
    next();
  };

  const from = [notice.fromLabel, notice.fromIp].filter(Boolean).join(" · ");
  const now = nowMs();
  return (
    <SignInFrame label="Your Password Was Set With A Link">
      <section className="signin signin--live" aria-labelledby="pwnotice-title">
        <StepLine>WeMailIt Password</StepLine>
        <h1 className="signin-title" id="pwnotice-title" tabIndex={-1} ref={titleRef}>
          Your Password Was Set With A Link
        </h1>
        <p className="signin-note">
          <span>
            Your administrator made a one-time link for your WeMailIt password, and it was used.
          </span>
        </p>
        <dl className="change-kv">
          <dt>Link Made By</dt>
          <dd>{notice.madeBy}</dd>
          <dt>Made</dt>
          <dd>{capitalFirst(formatWhen(notice.madeAt, now))}</dd>
          <dt>Password Set</dt>
          <dd>{capitalFirst(formatWhen(notice.setAt, now))}</dd>
          {from && (
            <>
              <dt>From</dt>
              <dd>{from}</dd>
            </>
          )}
        </dl>
        <div className="callout">
          <Icon name="info" />
          <p>
            <b>Was this not you?</b> Tell your administrator now: someone else may have used the
            link. Your Mailcow mailbox password was not changed.
          </p>
        </div>
        {notice.passkeys > 0 && (
          <p className="signin-note">
            <span>
              You have{" "}
              {notice.passkeys === 1
                ? "1 passkey or security key"
                : `${String(notice.passkeys)} passkeys and security keys`}
              . Someone who had your old password could have added a key. Keep the ones you
              recognise.
            </span>
          </p>
        )}
        <div className="acts">
          {notice.passkeys > 0 && (
            <button
              type="button"
              className="btn btn-secondary"
              disabled={busy}
              onClick={() => {
                void go(onReviewKeys);
              }}
            >
              Review My Passkeys
            </button>
          )}
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => {
              void go(onContinue);
            }}
          >
            Continue To Mail
          </button>
        </div>
      </section>
    </SignInFrame>
  );
}
