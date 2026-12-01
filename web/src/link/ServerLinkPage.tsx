/**
 * Settings → WeMailIt Server in the desktop app (docs/desktop-link.md): Link To A WeMailIt
 * Server while standalone, the code to type in the browser while linking, and a read-only
 * Linked view afterwards. There is no Unlink button: once linked, only the administrator
 * can unlink this app (from the server).
 */

import { useEffect, useId, useLayoutEffect, useRef, useState, type SubmitEvent } from "react";

import type { DesktopLinkClient, LinkState, PendingLink } from "../api/tauriLink.ts";
import { AccountError } from "../api/tauriAccounts.ts";
import { describedBy } from "../setup/aria.ts";
import { FieldError } from "../setup/controls.tsx";
import { Icon } from "../ui/Icon.tsx";
import { LinkCodePanel } from "./LinkCodePanel.tsx";
import { useLinkState } from "./linkState.ts";
import { checkResult, day, serverName, signedInAs, timeLeft, when } from "./linkText.ts";
import "./link.css";

type Step =
  | { kind: "view" }
  | { kind: "form" }
  | { kind: "warn"; address: string; typed: string }
  | { kind: "code"; pending: PendingLink };

export interface ServerLinkPageProps {
  /** Used when there is no gate (tests); the gate's client otherwise. */
  client?: DesktopLinkClient | undefined;
  now?: () => number;
}

export function ServerLinkPage({ client: clientProp, now = Date.now }: ServerLinkPageProps) {
  const gate = useLinkState();
  const client = gate?.client ?? clientProp;
  const [own, setOwn] = useState<LinkState | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const state = gate?.state ?? own;
  const [step, setStep] = useState<Step>(() =>
    state?.pending ? { kind: "code", pending: state.pending } : { kind: "view" },
  );
  const [message, setMessage] = useState<string | null>(null);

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
        if (next.pending) setStep({ kind: "code", pending: next.pending });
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
    body = (
      <LinkCodePanel
        client={client}
        pending={step.pending}
        onLinked={(next) => {
          setState(next);
          setStep({ kind: "view" });
          setMessage(
            step.pending.kind === "sign_in"
              ? "You signed in again. This app is unlocked."
              : `This app is now linked to ${serverName(step.pending.server)}.`,
          );
        }}
        onEnded={(text, next) => {
          if (next) setState(next);
          setStep({ kind: "view" });
          setMessage(text);
        }}
      />
    );
  } else if (step.kind === "form") {
    body = (
      <AddressForm
        client={client}
        onCancel={() => {
          setStep({ kind: "view" });
        }}
        onChecked={(address, typed) => {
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
        onBack={() => {
          setStep({ kind: "form" });
        }}
        onStarted={(pending) => {
          setMessage(null);
          setStep({ kind: "code", pending });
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
    body = <Linked state={state} client={client} now={now} onState={setState} />;
  }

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
      <div className="page-sections link-page">
        <p className="link-page__message" role="status">
          {message}
        </p>
        {body}
      </div>
    </>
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
  onCancel,
  onChecked,
}: {
  client: DesktopLinkClient;
  onCancel: () => void;
  onChecked: (address: string, typed: string) => void;
}) {
  const id = useId();
  const inputRef = useRef<HTMLInputElement>(null);
  const [typed, setTyped] = useState("");
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useLayoutEffect(() => {
    inputRef.current?.focus();
  }, []);

  const submit = async (e: SubmitEvent) => {
    e.preventDefault();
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
        onSubmit={(e) => {
          void submit(e);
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
            {problem ? (
              <FieldError id={`${id}-err`} message={problem} />
            ) : (
              <p className="help" id={`${id}-help`}>
                For example webmail.example.com. Only https is used.
              </p>
            )}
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
  onBack,
  onStarted,
}: {
  client: DesktopLinkClient;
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

  useLayoutEffect(() => {
    headingRef.current?.focus();
  }, []);

  const start = async () => {
    setBusy(true);
    setProblem(null);
    try {
      onStarted(await client.start(typed));
    } catch (err) {
      setProblem(err instanceof Error ? err.message : "The desktop app did not answer.");
      setBusy(false);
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
          <div className="callout bad" role="alert">
            <Icon name="alert" />
            <div>
              <p>{problem}</p>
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
          Back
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
}: {
  state: LinkState;
  client: DesktopLinkClient;
  now: () => number;
  onState: (next: LinkState) => void;
}) {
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
          <h2 className="set-title" id="link-ln-h">
            Linked
          </h2>
          <p className="set-desc">Only your administrator can unlink this app.</p>
        </div>
        <span className="head-act">
          {state.unreachable ? (
            <span className="tag tag-warn">Cannot Reach The Server</span>
          ) : (
            <span className="tag tag-on">Linked</span>
          )}
        </span>
      </header>
      {(state.unreachable || offline) && (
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
          {state.unreachable ? "Try Again" : "Check Now"}
        </button>
      </footer>
    </section>
  );
}
