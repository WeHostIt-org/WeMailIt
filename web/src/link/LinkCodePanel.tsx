/**
 * "Finish Signing In In Your Browser": the code the person types on the page the browser
 * opened (approved change of 2026-11-30: the app shows the code, the person types it).
 * Waits for the browser step (`link_wait`) while it is shown.
 */

import { useEffect, useLayoutEffect, useRef, useState } from "react";

import type { DesktopLinkClient, LinkState, PendingLink } from "../api/tauriLink.ts";
import { Icon } from "../ui/Icon.tsx";
import { serverName, spelledCode } from "./linkText.ts";

export interface LinkCodePanelProps {
  client: DesktopLinkClient;
  pending: PendingLink;
  /** Linked (or signed in again): the state after it. */
  onLinked: (state: LinkState) => void;
  /** Refused, too late or cancelled: a sentence to show, and the state after it. */
  onEnded: (message: string | null, state: LinkState | null) => void;
}

const DENIED =
  "The request was refused in the browser, or the code was typed wrong too many times. Nothing was linked. You can start again.";
const EXPIRED = "The code is no longer valid. Nothing was linked. You can start again.";

export function LinkCodePanel({ client, pending, onLinked, onEnded }: LinkCodePanelProps) {
  const headingRef = useRef<HTMLHeadingElement>(null);
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const callbacks = useRef({ onLinked, onEnded });
  useEffect(() => {
    callbacks.current = { onLinked, onEnded };
  });
  // Told once: Cancel answers, and the wait then ends as cancelled too.
  const ended = useRef(false);
  const done = useRef({
    onLinked: (state: LinkState) => {
      if (ended.current) return;
      ended.current = true;
      callbacks.current.onLinked(state);
    },
    onEnded: (message: string | null, state: LinkState | null) => {
      if (ended.current) return;
      ended.current = true;
      callbacks.current.onEnded(message, state);
    },
  });

  useLayoutEffect(() => {
    headingRef.current?.focus();
  }, []);

  useEffect(() => {
    let cancelled = false;
    client.wait().then(
      ({ outcome, state }) => {
        if (cancelled) return;
        if (outcome === "linked") done.current.onLinked(state);
        else if (outcome === "denied") done.current.onEnded(DENIED, state);
        else if (outcome === "expired") done.current.onEnded(EXPIRED, state);
        else done.current.onEnded(null, state);
      },
      (err: unknown) => {
        if (cancelled) return;
        done.current.onEnded(
          err instanceof Error ? err.message : "The desktop app did not answer.",
          null,
        );
      },
    );
    return () => {
      cancelled = true;
    };
  }, [client, pending]);

  const openAgain = async () => {
    setBusy(true);
    try {
      await client.openBrowser();
      setNote("The page was opened again in your browser.");
    } catch (err) {
      setNote(err instanceof Error ? err.message : "The browser could not be opened.");
    } finally {
      setBusy(false);
    }
  };

  const cancel = async () => {
    setBusy(true);
    try {
      const state = await client.cancel();
      done.current.onEnded(null, state);
    } catch {
      done.current.onEnded(null, null);
    }
  };

  return (
    <section className="set-card link-code" aria-labelledby="link-code-h">
      <header className="set-head">
        <span className="set-icon on">
          <Icon name="globe" />
        </span>
        <div>
          <h2 className="set-title" id="link-code-h" ref={headingRef} tabIndex={-1}>
            Finish Signing In In Your Browser
          </h2>
          <p className="set-desc">
            Your browser opened {serverName(pending.server)}. Sign in there with your WeMailIt
            account.
          </p>
        </div>
      </header>
      <div className="set-body indent">
        <p className="link-code__label">Type This Code In Your Browser</p>
        <p className="link-code__code mono">
          {/* Read out one character at a time, as the mockup spells it. */}
          <span aria-hidden="true">{pending.code}</span>
          <span className="visually-hidden">{spelledCode(pending.code)}</span>
        </p>
        <p className="help">
          Only type it on the page your browser opened just now. The code works once, for 10
          minutes.
        </p>
        <p className="help">
          If no page opened, go to <span className="mono">{pending.browserAddress}</span> in your
          browser.
        </p>
        <p className="link-code__status" role="status">
          <Icon name="loader" size="sm" className="spin" />
          Waiting For The Browser…
        </p>
        {note && (
          <p className="help" role="status">
            {note}
          </p>
        )}
      </div>
      <footer className="set-foot">
        <button
          type="button"
          className="btn btn-secondary"
          disabled={busy}
          onClick={() => {
            void openAgain();
          }}
        >
          Open The Browser Again
        </button>
        <button
          type="button"
          className="btn btn-ghost"
          disabled={busy}
          onClick={() => {
            void cancel();
          }}
        >
          Cancel
        </button>
      </footer>
    </section>
  );
}
