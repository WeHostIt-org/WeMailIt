/**
 * The desktop app's lock (docs/desktop-link.md): while the app is linked to a WeMailIt
 * server and that server locked it (or it was too long without the server), only the lock
 * screen is shown. The app refuses every mail, contacts and calendar command itself
 * (`403 forbidden`, `apps/desktop/src-tauri/src/commands/`); this screen is what the
 * person sees meanwhile.
 *
 * The state is asked at start, every `pollMs` and after each action. When the app
 * unlocks, `onUnlocked` is called so the mail window is loaded again.
 *
 * While linked and too long without the server, a short note counts down to the lock.
 */

import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";

import type { DesktopLinkClient, LinkState, PendingLink } from "../api/tauriLink.ts";
import { StartChecking } from "../start/StartMessage.tsx";
import { Icon } from "../ui/Icon.tsx";
import { LinkCodePanel } from "./LinkCodePanel.tsx";
import {
  LOCKED_NOT_DELETED,
  day,
  lockTexts,
  serverName,
  signedInAs,
  timeLeft,
  when,
} from "./linkText.ts";
import { LinkStateContext, type LinkStateApi } from "./linkState.ts";
import "./link.css";

export interface DesktopLinkGateProps {
  client: DesktopLinkClient;
  /** The app was locked and is not any more: load the mail again. */
  onUnlocked: () => void;
  children: ReactNode;
  /** How often the state is asked (the app checks in by itself every 5 minutes). */
  pollMs?: number;
  now?: () => number;
}

export function DesktopLinkGate({
  client,
  onUnlocked,
  children,
  pollMs = 30_000,
  now = Date.now,
}: DesktopLinkGateProps) {
  const [state, setState] = useState<LinkState | null>(null);
  const [failed, setFailed] = useState(false);
  const wasLocked = useRef(false);
  const unlocked = useRef(onUnlocked);
  useEffect(() => {
    unlocked.current = onUnlocked;
  });

  const update = useCallback((next: LinkState) => {
    setState(next);
    setFailed(false);
    const locked = next.state === "locked";
    if (wasLocked.current && !locked) unlocked.current();
    wasLocked.current = locked;
  }, []);

  useEffect(() => {
    let cancelled = false;
    const ask = () => {
      client.state().then(
        (next) => {
          if (!cancelled) update(next);
        },
        () => {
          // The app did not answer: keep what is shown; the first time, open as usual
          // (the commands refuse mail themselves while locked).
          if (!cancelled) setFailed(true);
        },
      );
    };
    ask();
    const timer = setInterval(ask, pollMs);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, [client, pollMs, update]);

  const api: LinkStateApi = { client, state, update };

  let content: ReactNode;
  if (state === null && !failed) content = <StartChecking />;
  else if (state?.state === "locked") content = <LockScreen api={api} now={now} />;
  else
    content = (
      <>
        {children}
        {state?.state === "linked" && state.offline && (
          <OfflineNote state={state} client={client} update={update} />
        )}
      </>
    );

  return <LinkStateContext value={api}>{content}</LinkStateContext>;
}

/** The countdown while linked and too long without the server. */
function OfflineNote({
  state,
  client,
  update,
}: {
  state: LinkState;
  client: DesktopLinkClient;
  update: (next: LinkState) => void;
}) {
  const [busy, setBusy] = useState(false);
  const offline = state.offline;
  if (!offline) return null;
  return (
    <aside className="link-offline-note callout warn" aria-labelledby="link-offline-h">
      <Icon name="clock" />
      <div>
        <p role="status">
          <strong id="link-offline-h">Cannot Reach The Server.</strong> This app locks itself in{" "}
          {timeLeft(offline.secondsLeft)} ({day(offline.lockAt)}) unless it reaches{" "}
          {state.server ? serverName(state.server) : "your WeMailIt server"}. Your mail stays on
          this computer.
        </p>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          disabled={busy}
          onClick={() => {
            setBusy(true);
            client.checkNow().then(
              (next) => {
                setBusy(false);
                update(next);
              },
              () => {
                setBusy(false);
              },
            );
          }}
        >
          Try Again
        </button>
      </div>
    </aside>
  );
}

/** Only this while locked: why, what stays, and the way out. */
function LockScreen({ api, now }: { api: LinkStateApi; now: () => number }) {
  const { client, update } = api;
  const state = api.state;
  const headingRef = useRef<HTMLHeadingElement>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [contactShown, setContactShown] = useState(false);
  const [pending, setPending] = useState<PendingLink | null>(state?.pending ?? null);
  const reason = state?.lock?.reason;

  useLayoutEffect(() => {
    if (!pending) headingRef.current?.focus();
  }, [reason, pending]);

  if (!state) return null;
  const texts = lockTexts(state);

  const run = async (step: () => Promise<void>) => {
    setBusy(true);
    setMessage(null);
    try {
      await step();
    } catch (err) {
      setMessage(err instanceof Error ? err.message : "The desktop app did not answer.");
    } finally {
      setBusy(false);
    }
  };

  const tryAgain = () =>
    run(async () => {
      const next = await client.checkNow();
      update(next);
      if (next.state === "locked")
        setMessage(
          next.unreachable
            ? "The server could not be reached. The app stays locked."
            : "The server answered: the app is still locked.",
        );
    });

  const signInAgain = () =>
    run(async () => {
      setPending(await client.signInAgain());
    });

  const linkAgain = () =>
    run(async () => {
      if (!state.server) return;
      setPending(await client.start(state.server));
    });

  if (pending)
    return (
      <main className="start-message link-lock" id="main">
        <div className="link-lock__flow">
          <LinkCodePanel
            client={client}
            pending={pending}
            onLinked={(next) => {
              setPending(null);
              update(next);
            }}
            onEnded={(text, next) => {
              setPending(null);
              setMessage(text);
              if (next) update(next);
            }}
          />
        </div>
      </main>
    );

  const contact = state.lock?.administratorContact ?? null;

  return (
    <main className="start-message link-lock" id="main">
      <section className="start-card link-lock__card" role="alert" aria-labelledby="link-lock-h">
        <span className="start-card__icon">
          <Icon name="lock" size="lg" />
        </span>
        <h1 id="link-lock-h" ref={headingRef} tabIndex={-1}>
          {texts.title}
        </h1>
        <p className="start-card__text">{texts.text}</p>
        <p className="start-card__text">{LOCKED_NOT_DELETED}</p>
        <dl className="link-kv">
          <div className="kv-row">
            <dt>Server</dt>
            <dd className="mono">{state.server ?? "Not known"}</dd>
          </div>
          <div className="kv-row">
            <dt>Signed In As</dt>
            <dd>{signedInAs(state)}</dd>
          </div>
          <div className="kv-row">
            <dt>Last Check-In</dt>
            <dd>{when(state.lastCheckIn, now())}</dd>
          </div>
        </dl>
        <p className="link-lock__message" role="status">
          {busy ? "Checking…" : message}
        </p>
        <div className="link-lock__acts">
          {reason === "sign_in_required" ? (
            <button
              type="button"
              className="btn btn-primary"
              disabled={busy}
              onClick={() => {
                void signInAgain();
              }}
            >
              Sign In Again
            </button>
          ) : reason === "unknown_to_server" ? (
            <button
              type="button"
              className="btn btn-primary"
              disabled={busy || !state.server}
              onClick={() => {
                void linkAgain();
              }}
            >
              Link Again
            </button>
          ) : null}
          <button
            type="button"
            className={
              reason === "sign_in_required" || reason === "unknown_to_server"
                ? "btn btn-secondary"
                : "btn btn-primary"
            }
            disabled={busy}
            onClick={() => {
              void tryAgain();
            }}
          >
            Try Again
          </button>
          <button
            type="button"
            className="btn btn-ghost"
            aria-expanded={contactShown}
            aria-controls="link-lock-contact"
            onClick={() => {
              setContactShown((v) => !v);
            }}
          >
            Contact Your Administrator
          </button>
        </div>
        <div id="link-lock-contact" hidden={!contactShown}>
          <p className="start-card__text">
            {contact ? (
              <>
                Your administrator: <span className="mono">{contact}</span>
              </>
            ) : (
              "The server did not give an address. Ask the person who set up WeMailIt for you."
            )}
          </p>
        </div>
      </section>
    </main>
  );
}
