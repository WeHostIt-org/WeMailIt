/**
 * What a finished send leaves behind in the reading pane (design/mockups/composer.html):
 * a toast for "sent to everyone", a result card when some recipients were refused, and
 * the in-page pop-out window with its placeholder.
 *
 * The wording is deliberately exact: "accepted" means the receiving mail server took the
 * message, not that it was delivered; the Sent copy is reported as the server said.
 */

import { useLayoutEffect, useRef, type ReactNode } from "react";

import type { SentCopyStatus } from "../api/types.ts";
import { Icon } from "../ui/Icon.tsx";
import { useCompose } from "./composeApi.ts";
import type { DraftRemoval, Notice } from "./composeState.ts";

function copySentence(copy: SentCopyStatus): string {
  switch (copy) {
    case "saved":
      return "A copy is in Sent.";
    case "no_sent_folder":
      return "The account has no Sent folder, so no copy was saved. There is no need to send it again.";
    case "pending":
      return "The copy for Sent is still being saved.";
    case "failed":
      return "Saving a copy to Sent failed. There is no need to send it again.";
    case "unknown":
      return "WeMailIt could not confirm the copy in Sent. There is no need to send it again.";
  }
}

/** What became of the saved draft it was sent from (drafts.html, view 7); "" for none. */
function draftSentence(removal: DraftRemoval | null | undefined): string {
  switch (removal) {
    case "removed":
      return "Its draft was removed from Drafts.";
    case "kept_here":
      return "Its draft stays in Drafts as your copy, marked Sent · Kept Here.";
    case "removing":
      return "Its draft could not be removed from Drafts yet; WeMailIt tries again at the next sync.";
    case "not_removed":
      return "Its draft was not removed from Drafts: it was changed elsewhere meanwhile, or could not be moved. What is in Drafts stays there.";
    default:
      return "";
  }
}

function recipients(n: number): string {
  return n === 1 ? "the recipient" : `all ${String(n)} recipients`;
}

/** The toast after a send that every recipient accepted. */
export function SentToast({ notice }: { notice: Extract<Notice, { kind: "sent" }> }) {
  const compose = useCompose();
  const copyMissing = notice.copy !== "saved" && notice.copy !== "pending";
  const heading = copyMissing
    ? notice.reply
      ? "Reply Sent, Copy Not Confirmed"
      : "Message Sent, Copy Not Confirmed"
    : notice.reply
      ? "Reply Sent"
      : "Message Sent";
  return (
    <div className={copyMissing ? "toast warn" : "toast"} role="status">
      <Icon name={copyMissing ? "alert" : "checkCircle"} />
      <div>
        <strong>{heading}</strong>
        <p>
          Accepted for {recipients(notice.accepted)}. {copySentence(notice.copy)}
          {draftSentence(notice.draftRemoval) && ` ${draftSentence(notice.draftRemoval)}`}
        </p>
        {(notice.copy === "saved" || notice.copy === "pending") && (
          <div className="acts">
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              onClick={() => {
                compose.openSentFolder(notice.accountId);
              }}
            >
              Open Sent Folder
            </button>
          </div>
        )}
      </div>
      <button
        type="button"
        className="icon-btn close"
        aria-label="Dismiss"
        title="Dismiss"
        onClick={compose.dismissNotice}
      >
        <Icon name="x" size="sm" />
      </button>
    </div>
  );
}

/** The card after a send that some recipients refused. Nothing is resent automatically. */
export function PartialResult({ notice }: { notice: Extract<Notice, { kind: "partial" }> }) {
  const compose = useCompose();
  const heading = useRef<HTMLHeadingElement>(null);
  useLayoutEffect(() => {
    heading.current?.focus();
  }, []);
  const nameOf = (address: string) =>
    notice.recipients.find((r) => r.address.toLowerCase() === address.toLowerCase())?.name;
  const total = notice.accepted.length + notice.rejected.length;
  const subject = notice.subject.trim() === "" ? "(No Subject)" : notice.subject;
  return (
    <div className="result">
      <section className="card result-card" role="status" aria-labelledby="send-result-title">
        <h2 id="send-result-title" ref={heading} tabIndex={-1}>
          <Icon name="alert" size="lg" />
          Sent To {notice.accepted.length} Of {total} Recipients
        </h2>
        <p>
          The mail server accepted “{subject}” for the recipients marked Accepted and refused the
          others. {copySentence(notice.copy)}
          {draftSentence(notice.draftRemoval) && ` ${draftSentence(notice.draftRemoval)}`} Nothing
          more will be sent automatically.
        </p>
        <ul className="rcpt-list" aria-label="Result Per Recipient">
          {notice.accepted.map((address) => (
            <li key={`a-${address}`}>
              <Icon name="checkCircle" className="ok" />
              <Who name={nameOf(address)} address={address} />
              <span className="st">Accepted</span>
            </li>
          ))}
          {notice.rejected.map((r) => (
            <li key={`r-${r.address}`} className="refused">
              <Icon name="xCircle" className="no" />
              <Who name={nameOf(r.address)} address={r.address}>
                <span className="why">{r.reason}</span>
                <span className="code mono">{r.code}</span>
              </Who>
              <span className="st">Refused</span>
            </li>
          ))}
        </ul>
        <div className="acts">
          {(notice.copy === "saved" || notice.copy === "pending") && (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                compose.openSentFolder(notice.accountId);
              }}
            >
              <Icon name="send" size="sm" />
              Open Sent Folder
            </button>
          )}
          <button type="button" className="btn btn-ghost" onClick={compose.dismissNotice}>
            Close
          </button>
        </div>
      </section>
    </div>
  );
}

function Who({
  name,
  address,
  children,
}: {
  name: string | undefined;
  address: string;
  children?: ReactNode;
}) {
  return (
    <span>
      {name ? (
        <>
          {name} <span className="ad">{address}</span>
        </>
      ) : (
        address
      )}
      {children}
    </span>
  );
}

/** Shown where a composer was while it is open in the pop-out window. */
export function PopPlaceholder() {
  const compose = useCompose();
  return (
    <div className="pop-placeholder">
      <div>
        <Icon name="popout" />
        <p>This message is open in its own window.</p>
        <button
          type="button"
          className="btn btn-secondary"
          onClick={() => {
            compose.setPopped(null);
          }}
        >
          <Icon name="dock" size="sm" />
          Bring It Back Here
        </button>
      </div>
    </div>
  );
}

/**
 * The pop-out: a separate-window-style view inside the page (a browser cannot open a real
 * window without a pop-up and a second copy of the app). The rest of the app is inert
 * while it is open; Shift+Ctrl+O or the Dock button brings the composer back.
 */
export function PopOutWindow({ title, children }: { title: string; children: ReactNode }) {
  return (
    <>
      <div className="pop-scrim" aria-hidden="true" />
      <div className="popwin" role="dialog" aria-modal="true" aria-labelledby="popout-title">
        <div className="win-title">
          <span className="brand" aria-hidden="true">
            <Icon name="logo" size="sm" />
          </span>
          <span className="t" id="popout-title">
            {title} — WeMailIt
          </span>
        </div>
        <div className="dock-slot">{children}</div>
      </div>
    </>
  );
}
