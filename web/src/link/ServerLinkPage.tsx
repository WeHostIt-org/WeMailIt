/**
 * Settings → WeMailIt Server in the desktop app (docs/desktop-link.md): Link To A WeMailIt
 * Server while standalone, the code to type in the browser while linking, and a read-only
 * Linked view afterwards. There is no Unlink button: once linked, only the administrator
 * can unlink this app (from the server). While linked, Your WeMailIt Account opens the
 * person's Mail Accounts and Sign-In Methods on the server in the browser (AccountPagesCard).
 */

import { useEffect, useId, useLayoutEffect, useRef, useState, type SubmitEvent } from "react";

import type { DesktopLinkClient, LinkState, PendingLink } from "../api/tauriLink.ts";
import { AccountError } from "../api/tauriAccounts.ts";
import { SERVER_BUSY } from "../api/types.ts";
import { describedBy } from "../setup/aria.ts";
import { FieldError } from "../setup/controls.tsx";
import { Icon } from "../ui/Icon.tsx";
import { AccountPagesCard } from "./AccountPagesCard.tsx";
import { LinkCodePanel } from "./LinkCodePanel.tsx";
import { useLinkState } from "./linkState.ts";
import {
  SERVER_BUSY_TAG,
  SERVER_BUSY_TITLE,
  checkResult,
  day,
  isServerBusy,
  serverName,
  signedInAs,
  timeLeft,
  when,
} from "./linkText.ts";
import "./link.css";

type Step =
  | { kind: "view" }
  | { kind: "form" }
  | { kind: "warn"; address: string; typed: string }
  | { kind: "code"; pending: PendingLink };

export interface ServerLinkPageProps {
  /** Used when there is no gate (tests); the gate's client otherwise. */
  client?: DesktopLinkClient | undefined;
  now?: (() => number) | undefined;
}

export function ServerLinkPage({ client, now }: ServerLinkPageProps) {
  return (
    <>
      <p className="crumbs">Settings</p>
      <div className="page-head">
        <div>
          <h1 className="page-title">WeMailIt Server</h1>
          <p className="lede">
            Link this app to your organisation&apos;s WeMailIt server, or keep using it on its own.
          </p>
        </div>
      </div>
      <ServerLinkFlow client={client} now={now} />
    </>
  );
}

export interface ServerLinkFlowProps extends ServerLinkPageProps {
  /**
   * First Time Setup step 3 (people-and-devices.html: "First Time Setup step 3 shows the same
   * form"). The person already chose to link with the step's choice, so a standalone app shows
   * the Server Address field at once, with Check Server beside it as first-time-setup.html
   * draws it, instead of the Not Linked card. The step is inside the setup's own form, so the
   * field is not a form of its own and Enter in it checks the address.
   */
  inSetup?: boolean;
  /**
   * Told true while Link And Sign In waits for the app (its native confirmation window may be
   * open, and the request cannot be cancelled cleanly yet), and false when that answer came.
   */
  onStarting?: ((starting: boolean) => void) | undefined;
}

/**
 * The link itself, shared by Settings → WeMailIt Server and First Time Setup: Not Linked (or
 * the address field), the warning with its tick, the code, and the read-only Linked view.
 *
 * A request waiting for the browser (`state.pending`) is always shown as its code, also when
 * the flow was left and opened again, so a second link cannot be started meanwhile.
 */
export function ServerLinkFlow({
  client: clientProp,
  now = Date.now,
  inSetup = false,
  onStarting,
}: ServerLinkFlowProps) {
  const gate = useLinkState();
  const client = gate?.client ?? clientProp;
  const [own, setOwn] = useState<LinkState | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const state = gate?.state ?? own;
  const [chosen, setStep] = useState<Step>({ kind: "view" });
  const [message, setMessage] = useState<string | null>(null);
  /** The link was just made here: the Linked heading takes the focus. */
  const [justLinked, setJustLinked] = useState(false);
  const pending = state?.pending ?? null;
  // A waiting request wins over the address and the Not Linked card.
  const step: Step =
    pending && (chosen.kind === "view" || chosen.kind === "form")
      ? { kind: "code", pending }
      : chosen;

  // The gate's update, read when an answer arrives (the page asks once when it opens;
  // the gate keeps the state current afterwards).
  const tellGate = useRef(gate?.update);
  useEffect(() => {
    tellGate.current = gate?.update;
  });

  const setState = (next: LinkState) => {
    setOwn(next);
    tellGate.current?.(next);
  };

  // Inside the gate its state is current already (it asks the app itself); only a page
  // without the gate asks once.
  const hasGate = gate !== null;
  useEffect(() => {
    if (!client || hasGate) return;
    let cancelled = false;
    client.state().then(
      (next) => {
        if (cancelled) return;
        setOwn(next);
        tellGate.current?.(next);
      },
      (err: unknown) => {
        if (!cancelled)
          setLoadError(err instanceof Error ? err.message : "The desktop app did not answer.");
      },
    );
    return () => {
      cancelled = true;
    };
  }, [client, hasGate]);

  let body;
  if (!client) {
    body = <p className="help">This app cannot be linked to a WeMailIt server.</p>;
  } else if (step.kind === "code") {
    const shown = step.pending;
    body = (
      <LinkCodePanel
        client={client}
        pending={shown}
        onLinked={(next) => {
          // Never a request still waiting after it ended (it would show the code again).
          setState({ ...next, pending: null });
          setStep({ kind: "view" });
          setJustLinked(true);
          setMessage(
            shown.kind === "sign_in"
              ? "You signed in again. This app is unlocked."
              : `This app is now linked to ${serverName(shown.server)}.`,
          );
        }}
        onEnded={(text, next) => {
          const after = next ?? state;
          if (after) setState({ ...after, pending: null });
          // In setup the address field shows again, with the focus (as Back in Settings).
          setStep({ kind: inSetup ? "form" : "view" });
          setMessage(text);
        }}
      />
    );
  } else if (
    (!inSetup && step.kind === "form") ||
    (inSetup && (step.kind === "view" || step.kind === "form") && state?.state === "standalone")
  ) {
    body = (
      <AddressForm
        client={client}
        inSetup={inSetup}
        // In setup the field appears with the choice first (focus stays on the choice); coming
        // back from the warning or the code, it takes the focus.
        focus={!inSetup || step.kind === "form"}
        onCancel={() => {
          setStep({ kind: "view" });
        }}
        onChecked={(address, typed) => {
          setMessage(null);
          setStep({ kind: "warn", address, typed });
        }}
      />
    );
  } else if (step.kind === "warn") {
    body = (
      <LinkWarning
        client={client}
        address={step.address}
        typed={step.typed}
        inSetup={inSetup}
        onStarting={onStarting}
        onBack={() => {
          setStep({ kind: "form" });
        }}
        onStarted={(started) => {
          setMessage(null);
          setStep({ kind: "code", pending: started });
          // The gate keeps the request, so leaving and coming back shows this code again.
          const base = state ?? gate?.state ?? null;
          if (base) setState({ ...base, pending: started });
        }}
      />
    );
  } else if (loadError) {
    body = (
      <div className="callout bad" role="alert">
        <Icon name="alert" />
        <div>
          <p>{loadError}</p>
        </div>
      </div>
    );
  } else if (!state) {
    body = (
      <p className="help" role="status">
        Loading…
      </p>
    );
  } else if (state.state === "standalone") {
    body = (
      <Standalone
        state={state}
        onLink={() => {
          setMessage(null);
          setStep({ kind: "form" });
        }}
      />
    );
  } else {
    body = (
      <>
        <Linked
          state={state}
          client={client}
          now={now}
          onState={setState}
          focusHeading={justLinked}
        />
        {/* Settings only, while linked and not locked; absent otherwise (D2). */}
        {!inSetup && state.state === "linked" && state.server && (
          <AccountPagesCard
            key={state.server}
            client={client}
            server={state.server}
            unreachable={state.unreachable}
          />
        )}
      </>
    );
  }

  return (
    <div className={inSetup ? "link-page link-page--setup" : "page-sections link-page"}>
      <p className="link-page__message" role="status">
        {message}
      </p>
      {body}
    </div>
  );
}

function Standalone({ state, onLink }: { state: LinkState; onLink: () => void }) {
  return (
    <>
      {state.unlinked && (
        <div className="callout ok">
          <Icon name="info" />
          <div>
            <p>
              <strong>Your Administrator Unlinked This App on {day(state.unlinked.at)}.</strong> It
              was linked to {serverName(state.unlinked.server)}. Your mail and mail accounts stay on
              this computer and keep working.
            </p>
          </div>
        </div>
      )}
      <section className="set-card" aria-labelledby="link-sa-h">
        <header className="set-head">
          <span className="set-icon">
            <Icon name="server" />
          </span>
          <div>
            <h2 className="set-title" id="link-sa-h">
              Not Linked
            </h2>
            <p className="set-desc">
              This app works on its own: it reads and sends your mail directly with your mail
              server. Linking is only needed if your organisation runs a WeMailIt server and asks
              you to link.
            </p>
          </div>
          <span className="head-act">
            <span className="tag">Standalone</span>
          </span>
        </header>
        <footer className="set-foot">
          <button type="button" className="btn btn-primary" onClick={onLink}>
            <Icon name="link" size="sm" />
            Link To A WeMailIt Server
          </button>
        </footer>
      </section>
    </>
  );
}

function AddressForm({
  client,
  inSetup,
  focus,
  onCancel,
  onChecked,
}: {
  client: DesktopLinkClient;
  inSetup: boolean;
  /** Take the focus when shown. */
  focus: boolean;
  onCancel: () => void;
  onChecked: (address: string, typed: string) => void;
}) {
  const id = useId();
  const inputRef = useRef<HTMLInputElement>(null);
  const [typed, setTyped] = useState("");
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  // Only when it is shown: a later change of `focus` does not move the focus.
  const focusFirst = useRef(focus);
  useLayoutEffect(() => {
    if (focusFirst.current) inputRef.current?.focus();
  }, []);

  const check = async () => {
    if (busy) return;
    setBusy(true);
    setProblem(null);
    try {
      const address = await client.checkAddress(typed);
      onChecked(address, typed);
    } catch (err) {
      const field = err instanceof AccountError ? err.field("serverAddress") : undefined;
      setProblem(
        field?.message ?? (err instanceof Error ? err.message : "The desktop app did not answer."),
      );
      inputRef.current?.focus();
    } finally {
      setBusy(false);
    }
  };

  const help = problem ? (
    <FieldError id={`${id}-err`} message={problem} />
  ) : (
    <p className="help" id={`${id}-help`}>
      For example webmail.example.com. Only https is used.
    </p>
  );

  if (inSetup)
    return (
      <div className="setup-card" aria-busy={busy}>
        <div className="field">
          <label htmlFor={`${id}-addr`}>Server Address</label>
          <div className="input-row input-row--wide">
            <input
              ref={inputRef}
              id={`${id}-addr`}
              className="input mono"
              type="text"
              inputMode="url"
              autoComplete="url"
              spellCheck={false}
              value={typed}
              readOnly={busy}
              aria-invalid={problem ? true : undefined}
              aria-describedby={describedBy(problem ? `${id}-err` : `${id}-help`)}
              onChange={(e) => {
                setTyped(e.target.value);
              }}
              onKeyDown={(e) => {
                // Enter checks the address instead of continuing to the next step.
                if (e.key !== "Enter") return;
                e.preventDefault();
                void check();
              }}
            />
            <button
              type="button"
              className="btn btn-secondary"
              disabled={busy}
              onClick={() => {
                void check();
              }}
            >
              {busy ? (
                <Icon name="loader" size="sm" className="spin" />
              ) : (
                <Icon name="plug" size="sm" />
              )}
              Check Server
            </button>
          </div>
          {help}
        </div>
      </div>
    );

  return (
    <section className="set-card" aria-labelledby={`${id}-h`}>
      <header className="set-head">
        <span className="set-icon on">
          <Icon name="link" />
        </span>
        <div>
          <h2 className="set-title" id={`${id}-h`}>
            Link To A WeMailIt Server
          </h2>
          <p className="set-desc">The address your administrator gave you.</p>
        </div>
      </header>
      <form
        noValidate
        onSubmit={(e: SubmitEvent) => {
          e.preventDefault();
          void check();
        }}
        aria-busy={busy}
      >
        <div className="set-body">
          <div className="field">
            <label htmlFor={`${id}-addr`}>Server Address</label>
            <input
              ref={inputRef}
              id={`${id}-addr`}
              className="input mono"
              type="text"
              inputMode="url"
              autoComplete="url"
              spellCheck={false}
              value={typed}
              disabled={busy}
              aria-invalid={problem ? true : undefined}
              aria-describedby={describedBy(problem ? `${id}-err` : `${id}-help`)}
              onChange={(e) => {
                setTyped(e.target.value);
              }}
            />
            {help}
          </div>
        </div>
        <footer className="set-foot">
          <button type="submit" className="btn btn-primary" disabled={busy}>
            Continue
          </button>
          <button type="button" className="btn btn-ghost" disabled={busy} onClick={onCancel}>
            Cancel
          </button>
        </footer>
      </form>
    </section>
  );
}

function LinkWarning({
  client,
  address,
  typed,
  inSetup,
  onStarting,
  onBack,
  onStarted,
}: {
  client: DesktopLinkClient;
  inSetup: boolean;
  onStarting: ((starting: boolean) => void) | undefined;
  address: string;
  typed: string;
  onBack: () => void;
  onStarted: (pending: PendingLink) => void;
}) {
  const id = useId();
  const headingRef = useRef<HTMLHeadingElement>(null);
  const [understood, setUnderstood] = useState(false);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  /** The server answered `503 server_busy`: its own title, a warning, not an error. */
  const [serverBusy, setServerBusy] = useState(false);

  useLayoutEffect(() => {
    headingRef.current?.focus();
  }, []);

  const start = async () => {
    setBusy(true);
    setProblem(null);
    setServerBusy(false);
    onStarting?.(true);
    try {
      onStarted(await client.start(typed));
    } catch (err) {
      const isBusy = isServerBusy(err);
      setServerBusy(isBusy);
      setProblem(
        isBusy
          ? SERVER_BUSY
          : err instanceof Error
            ? err.message
            : "The desktop app did not answer.",
      );
      setBusy(false);
    } finally {
      onStarting?.(false);
    }
  };

  return (
    <section className="set-card" aria-labelledby={`${id}-h`}>
      <header className="set-head">
        <span className="set-icon">
          <Icon name="alert" />
        </span>
        <div>
          <h2 className="set-title" id={`${id}-h`} ref={headingRef} tabIndex={-1}>
            Linking Cannot Be Undone From This Computer
          </h2>
          <p className="set-desc">
            Server: <span className="mono">{address}</span>
          </p>
        </div>
      </header>
      <div className="set-body">
        <ul className="link-warn-list">
          <li>Only your administrator can unlink this app. There is no Unlink button here.</li>
          <li>
            Your administrator sees this computer&apos;s name, its Windows version, the WeMailIt
            version, the last check-in and how many mail accounts the app has. Not their addresses,
            and never your mail.
          </li>
          <li>
            Your administrator can lock this app. Your mail stays on this computer, locked, not
            deleted.
          </li>
          <li>
            The app checks in with the server when it starts and every 5 minutes. After 7 days
            without reaching the server, it locks itself until it reaches the server again.
          </li>
          <li>Your mail still goes directly between this computer and your mail server.</li>
          <li>
            Before anything is sent, WeMailIt asks you in a separate window to confirm this server.
            Confirm only if it is the address your administrator gave you.
          </li>
          <li>
            Linking does not encrypt the files on this computer. Someone who can use this Windows
            account could install WeMailIt again without the link.
          </li>
        </ul>
        <div className="check">
          <input
            type="checkbox"
            id={`${id}-ok`}
            checked={understood}
            disabled={busy}
            onChange={(e) => {
              setUnderstood(e.target.checked);
            }}
          />
          <label htmlFor={`${id}-ok`}>
            I Understand That Only My Administrator Can Unlink This App
          </label>
        </div>
        {problem && (
          <div className={serverBusy ? "callout warn" : "callout bad"} role="alert">
            <Icon name={serverBusy ? "clock" : "alert"} />
            <div>
              <p>
                {serverBusy ? (
                  <>
                    <strong>{SERVER_BUSY_TITLE}.</strong> {problem}
                  </>
                ) : (
                  problem
                )}
              </p>
            </div>
          </div>
        )}
      </div>
      <footer className="set-foot">
        <button
          type="button"
          className="btn btn-primary"
          disabled={!understood || busy}
          onClick={() => {
            void start();
          }}
        >
          {busy && <Icon name="loader" size="sm" className="spin" />}
          Link And Sign In
        </button>
        <button type="button" className="btn btn-ghost" disabled={busy} onClick={onBack}>
          {/* In setup the footer has Back already; the mockup's word here is Cancel. */}
          {inSetup ? "Cancel" : "Back"}
        </button>
      </footer>
    </section>
  );
}

function Linked({
  state,
  client,
  now,
  onState,
  focusHeading,
}: {
  state: LinkState;
  client: DesktopLinkClient;
  now: () => number;
  onState: (next: LinkState) => void;
  /** Just linked here: the code panel that had the focus is gone, so the heading takes it. */
  focusHeading: boolean;
}) {
  const headingRef = useRef<HTMLHeadingElement>(null);
  const focusFirst = useRef(focusHeading);
  useLayoutEffect(() => {
    if (focusFirst.current) headingRef.current?.focus();
  }, []);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<string | null>(null);
  // Settings is shown only while unlocked (the gate shows the lock screen otherwise).
  const offline = state.offline;
  const checkNow = async () => {
    setBusy(true);
    setResult(null);
    try {
      const next = await client.checkNow();
      onState(next);
      setResult(checkResult(next));
    } catch (err) {
      setResult(err instanceof Error ? err.message : "The desktop app did not answer.");
    } finally {
      setBusy(false);
    }
  };
  const nowMs = now();
  return (
    <section className="set-card" aria-labelledby="link-ln-h">
      <header className="set-head">
        <span className="set-icon on">
          <Icon name="link" />
        </span>
        <div>
          <h2 className="set-title" id="link-ln-h" ref={headingRef} tabIndex={-1}>
            Linked
          </h2>
          <p className="set-desc">Only your administrator can unlink this app.</p>
        </div>
        <span className="head-act">
          {state.busy ? (
            <span className="tag tag-warn">{SERVER_BUSY_TAG}</span>
          ) : state.unreachable ? (
            <span className="tag tag-warn">Cannot Reach The Server</span>
          ) : (
            <span className="tag tag-on">Linked</span>
          )}
        </span>
      </header>
      {state.busy ? (
        // The server answered, busy for a moment: not "has not reached" (it was reached).
        <div className="set-body">
          <div className="callout warn">
            <Icon name="clock" />
            <div>
              <p>
                <strong>{SERVER_BUSY_TITLE}.</strong> {SERVER_BUSY}{" "}
                {offline
                  ? `If it cannot check in by then, this app locks itself in ${timeLeft(offline.secondsLeft)}, on ${day(offline.lockAt)}.`
                  : "WeMailIt tries again by itself."}{" "}
                Your mail stays on this computer.
              </p>
            </div>
          </div>
        </div>
      ) : (
        (state.unreachable || offline) && (
          <div className="set-body">
            <div className="callout warn">
              <Icon name="clock" />
              <div>
                <p>
                  <strong>
                    WeMailIt has not reached the server since {when(state.lastCheckIn, nowMs)}.
                  </strong>{" "}
                  {offline
                    ? `If it still cannot reach it, this app locks itself in ${timeLeft(offline.secondsLeft)}, on ${day(offline.lockAt)}.`
                    : "It keeps trying by itself. Check that this computer is online, then press Try Again."}{" "}
                  Your mail stays on this computer.
                </p>
              </div>
            </div>
          </div>
        )
      )}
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
          <dt>Linked Since</dt>
          <dd>{state.linkedAt === null ? "Not known" : day(state.linkedAt)}</dd>
        </div>
        <div className="kv-row">
          <dt>Last Check-In</dt>
          <dd>{when(state.lastCheckIn, nowMs)}</dd>
        </div>
      </dl>
      <footer className="set-foot">
        <p className="help">
          Only your administrator can unlink this app. If this computer is lost or no longer yours,
          tell them.
        </p>
        <p className="link-page__message" role="status">
          {busy ? "Checking…" : result}
        </p>
        <button
          type="button"
          className="btn btn-secondary"
          disabled={busy}
          onClick={() => {
            void checkNow();
          }}
        >
          {state.unreachable || state.busy ? "Try Again" : "Check Now"}
        </button>
      </footer>
    </section>
  );
}
