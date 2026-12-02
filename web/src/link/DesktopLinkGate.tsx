/**
 * The desktop app's lock (docs/desktop-link.md): while the app is linked to a WeMailIt
 * server and that server locked it (or it was too long without the server), only the lock
 * screen is shown. The app refuses every mail, contacts and calendar command itself
 * (`403 forbidden`, `apps/desktop/src-tauri/src/commands/`); this screen is what the
 * person sees meanwhile.
 *
 * The state is asked at start, every `pollMs`, after each action, and at once when the app
 * says the lock changed (the `wemailit-link-changed` event).
 *
 * A mail window that was open when the lock came stays mounted, hidden and inert behind the
 * lock screen (nothing in it can be seen, reached or read out), so a message being written
 * is not lost; it is shown again as it was when the app unlocks. What it put into
 * `document.body` (sheets, dialogs, notes) is hidden and inert too (`useCoverOutside`), and
 * reminders neither sound nor notify while locked. When the app was locked from the start,
 * `onUnlocked` is called so the mail window is loaded.
 *
 * The countdown before an offline lock is in the status bar (`LinkStatusItem`).
 */

import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from "react";

import type { DesktopLinkClient, LinkState, PendingLink } from "../api/tauriLink.ts";
import { StartChecking } from "../start/StartMessage.tsx";
import { Icon } from "../ui/Icon.tsx";
import { LinkCodePanel } from "./LinkCodePanel.tsx";
import { LOCKED_NOT_DELETED, checkResult, lockTexts, signedInAs, when } from "./linkText.ts";
import { LinkStateContext, type LinkStateApi } from "./linkState.ts";
import "./link.css";

/** The DOM event the desktop app fires when the lock changes (`server_link::LINK_CHANGED_EVENT`). */
export const LINK_CHANGED_EVENT = "wemailit-link-changed";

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
  /** The mail window was shown unlocked: it is kept (hidden) through a lock. */
  const [mailShown, setMailShown] = useState(false);
  const mailShownRef = useRef(false);
  const wasLocked = useRef(false);
  const unlocked = useRef(onUnlocked);
  useEffect(() => {
    unlocked.current = onUnlocked;
  });

  const update = useCallback((next: LinkState) => {
    setState(next);
    setFailed(false);
    const locked = next.state === "locked";
    // Locked from the start: the mail window was never loaded, so load it now.
    if (wasLocked.current && !locked && !mailShownRef.current) unlocked.current();
    if (!locked) {
      mailShownRef.current = true;
      setMailShown(true);
    }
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
          if (cancelled) return;
          setFailed(true);
          if (!wasLocked.current) {
            mailShownRef.current = true;
            setMailShown(true);
          }
        },
      );
    };
    ask();
    const timer = setInterval(ask, pollMs);
    window.addEventListener(LINK_CHANGED_EVENT, ask);
    return () => {
      cancelled = true;
      clearInterval(timer);
      window.removeEventListener(LINK_CHANGED_EVENT, ask);
    };
  }, [client, pollMs, update]);

  const api: LinkStateApi = { client, state, update };
  const locked = state?.state === "locked";
  const anchor = useRef<HTMLSpanElement>(null);
  useCoverOutside(locked, anchor);

  let content: ReactNode;
  if (state === null && !failed) content = <StartChecking />;
  else
    content = (
      <>
        {(mailShown || !locked) && (
          // Hidden and inert while locked: not shown, not focusable, not read out.
          <div className="link-mail" hidden={locked} inert={locked}>
            {children}
          </div>
        )}
        {locked && (
          <>
            <span ref={anchor} hidden />
            <LockScreen api={api} now={now} />
          </>
        )}
      </>
    );

  return <LinkStateContext value={api}>{content}</LinkStateContext>;
}

/**
 * While locked, everything the mail window put directly into `document.body` (sheets,
 * dialogs, notes: portals) is hidden and inert as well, including what opens meanwhile;
 * only the page root that holds the lock screen (`anchor`) stays. Undone on unlock.
 */
function useCoverOutside(locked: boolean, anchor: RefObject<HTMLElement | null>) {
  useLayoutEffect(() => {
    const at = anchor.current;
    if (!locked || !at) return;
    let top: HTMLElement = at;
    while (top.parentElement && top.parentElement !== document.body) top = top.parentElement;
    // The attributes themselves (not the properties): what was there is put back exactly.
    const covered = new Map<
      HTMLElement,
      { hidden: string | null; inert: string | null; display: string }
    >();
    const cover = (node: Node) => {
      if (!(node instanceof HTMLElement) || node === top || covered.has(node)) return;
      if (node.tagName === "SCRIPT" || node.tagName === "STYLE" || node.tagName === "LINK") return;
      covered.set(node, {
        hidden: node.getAttribute("hidden"),
        inert: node.getAttribute("inert"),
        display: node.style.getPropertyValue("display"),
      });
      node.setAttribute("hidden", "");
      node.setAttribute("inert", "");
      // `hidden` alone loses to a class that sets `display`.
      node.style.setProperty("display", "none", "important");
    };
    for (const child of Array.from(document.body.children)) cover(child);
    const watch = new MutationObserver((records) => {
      for (const r of records) for (const n of Array.from(r.addedNodes)) cover(n);
    });
    watch.observe(document.body, { childList: true });
    return () => {
      watch.disconnect();
      for (const [node, was] of covered) {
        if (was.hidden === null) node.removeAttribute("hidden");
        else node.setAttribute("hidden", was.hidden);
        if (was.inert === null) node.removeAttribute("inert");
        else node.setAttribute("inert", was.inert);
        if (was.display) node.style.setProperty("display", was.display);
        else node.style.removeProperty("display");
      }
    };
  }, [locked, anchor]);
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
      if (next.state === "locked") setMessage(checkResult(next));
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
