/**
 * Before Setup and Connection (design/mockups/mailcow-control.html, views 1 and 2): the
 * Mailcow address, the API key (sent once, never shown again), Test (changes nothing in
 * Mailcow) and the switch that lets WeMailIt change things. Saving a new key or turning
 * the switch on asks Confirm It Is You every time.
 */

import { useId, useState, type RefObject } from "react";

import type {
  ConnectionInput,
  KeySource,
  MailcowClient,
  MailcowFailure,
  MailcowResult,
  MailcowStatus,
  TestResult,
} from "../../api/mailcow.ts";
import { Icon } from "../../ui/Icon.tsx";
import { ErrorLine } from "../../twostep/parts.tsx";
import { McDialog } from "./Dialog.tsx";
import { clock, failureText } from "./text.ts";

const KEY_HELP =
  "In Mailcow: System → Configuration → Access → your administrator → API. A read-only key lets WeMailIt view; a read-write key lets it make changes. Add this WeMailIt server's address to the key's allowed addresses. WeMailIt keeps the key encrypted and never shows it again.";

/** The server's words for a key refused because of this server's address (not the key). */
function addressRefused(message: string): boolean {
  return message.includes("does not allow API access from this WeMailIt server");
}

function hostOf(address: string): string {
  return address.replace(/^https:\/\//, "").replace(/\/$/, "");
}

export function EntryView({
  status,
  titleRef,
  onSetUp,
}: {
  status: MailcowStatus;
  titleRef: RefObject<HTMLHeadingElement | null>;
  onSetUp: () => void;
}) {
  const [about, setAbout] = useState(false);
  const aboutId = useId();
  const host = status.suggestedAddress ? hostOf(status.suggestedAddress) : "No Mail Server set";
  return (
    <>
      <p className="crumbs">Administration · Mail Server</p>
      <h1 className="page-title" tabIndex={-1} ref={titleRef}>
        Mailcow
      </h1>
      <p className="lede">{host} · Mailcow Control is off</p>
      <div className="page-sections">
        <section className="set-card" aria-labelledby={`${aboutId}-h`}>
          <div className="mc-empty">
            <div className="mc-empty-icon">
              <Icon name="server" size="lg" />
            </div>
            <h2 id={`${aboutId}-h`}>Control Mailcow From WeMailIt</h2>
            <p>
              With a Mailcow API key, administrators can see and manage Mailcow here, without
              opening Mailcow&rsquo;s own admin page. It is off until you set it up, and everything
              else in WeMailIt works without it.
            </p>
            <ul className="mc-ticks">
              <li>
                <Icon name="eye" />
                <span>
                  See Mailcow at a glance: version, domains, mailboxes, quota used, the mail queue
                  and quarantine.
                </span>
              </li>
              <li>
                <Icon name="pen" />
                <span>
                  With changes allowed: add mailboxes and aliases, change names and quotas, block or
                  allow sign-in, make password reset links, make app passwords and release
                  quarantined mail. Every change asks first and is recorded.
                </span>
              </li>
              <li>
                <Icon name="users" />
                <span>
                  Show on People which WeMailIt people have a Mailcow mailbox, and let Block Person
                  block sign-in in Mailcow too.
                </span>
              </li>
              <li className="no">
                <Icon name="x" />
                <span>
                  <b>Never from here:</b> deleting a mailbox, a domain or any mail. That stays in
                  Mailcow&rsquo;s own admin page.
                </span>
              </li>
            </ul>
            {status.setupKeyAvailable && !status.recoverySession && (
              <div className="callout accent">
                <Icon name="key" />
                <p>
                  An API key was saved during First Time Setup. Set Up tests it first; nothing in
                  Mailcow is changed by the test.
                </p>
              </div>
            )}
            {status.recoverySession && (
              <div className="callout warn">
                <Icon name="lock" />
                <p>
                  <strong>Recovery session.</strong> Mailcow Control cannot be set up or changed
                  from the recovery sign-in. Sign in normally to set it up.
                </p>
              </div>
            )}
            <div className="acts-row">
              <button
                type="button"
                className="btn btn-primary"
                disabled={status.recoverySession}
                onClick={onSetUp}
              >
                Set Up Mailcow Control
              </button>
              <button
                type="button"
                className="btn btn-ghost"
                aria-expanded={about}
                aria-controls={`${aboutId}-about`}
                onClick={() => {
                  setAbout((a) => !a);
                }}
              >
                <Icon name="info" size="sm" />
                About Mailcow API Keys
              </button>
            </div>
            <p className="help" id={`${aboutId}-about`} hidden={!about}>
              {KEY_HELP}
            </p>
          </div>
        </section>
      </div>
    </>
  );
}

type TestState =
  | { kind: "none" }
  | { kind: "testing" }
  | { kind: "ok"; result: TestResult }
  | { kind: "failed"; failure: MailcowFailure };

interface ConnectionViewProps {
  client: MailcowClient;
  status: MailcowStatus;
  proof: <T>(action: string, fn: () => Promise<T>) => Promise<T | null>;
  titleRef: RefObject<HTMLHeadingElement | null>;
  nowMs: number;
  /** Inside the Mailcow tabs (the page head is already shown). */
  embedded?: boolean;
  onSaved: (status: MailcowStatus, message: string) => void;
  onRemoved: (status: MailcowStatus) => void;
  onCancel: () => void;
  onStatus: (status: MailcowStatus) => void;
}

export function ConnectionView({
  client,
  status,
  proof,
  titleRef,
  nowMs,
  embedded = false,
  onSaved,
  onRemoved,
  onCancel,
  onStatus,
}: ConnectionViewProps) {
  const id = useId();
  const saved = status.connection;
  const [address, setAddress] = useState(() =>
    hostOf(saved?.address ?? status.suggestedAddress ?? ""),
  );
  // The saved key, the key from First Time Setup, or a new one typed here.
  const [replacing, setReplacing] = useState(!saved && !status.setupKeyAvailable);
  const [apiKey, setApiKey] = useState("");
  const [test, setTest] = useState<TestState>({ kind: "none" });
  const [changes, setChanges] = useState(saved?.changesAllowed ?? false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [addressError, setAddressError] = useState<string | null>(null);
  const [keyError, setKeyError] = useState<string | null>(null);
  const [removing, setRemoving] = useState(false);

  const fullAddress = /^[a-z]+:\/\//i.test(address.trim())
    ? address.trim()
    : `https://${address.trim()}`;
  const sameAddress = saved !== null && hostOf(saved.address) === hostOf(fullAddress);
  const source: KeySource = replacing
    ? "new"
    : saved && sameAddress
      ? "saved"
      : status.setupKeyAvailable
        ? "setup"
        : "new";
  const input = (): ConnectionInput => ({
    address: fullAddress,
    keySource: source,
    ...(source === "new" ? { apiKey } : {}),
    changesAllowed: changes,
  });

  // What the key may do: from this test, else from the saved connection.
  const access =
    test.kind === "ok"
      ? test.result.keyAccess
      : source === "saved" && saved && !saved.keyRefused
        ? saved.keyAccess
        : null;
  const tested = access !== null;
  const readOnly = access === "read_only";
  const testing = test.kind === "testing";

  const fieldProblems = (f: MailcowFailure): boolean => {
    let shown = false;
    for (const p of f.fields) {
      if (p.field === "address") {
        setAddressError(p.message);
        shown = true;
      }
      if (p.field === "apiKey" || p.field === "keySource") {
        setKeyError(p.message);
        shown = true;
      }
    }
    return shown;
  };

  const runTest = async () => {
    setError(null);
    setAddressError(null);
    setKeyError(null);
    if (source === "new" && apiKey.trim() === "") {
      setKeyError("Paste the API key from Mailcow.");
      return;
    }
    setTest({ kind: "testing" });
    const r = await client.test(input());
    if (r.kind === "ok") {
      setTest({ kind: "ok", result: r.value });
      if (r.value.keyAccess === "read_only") setChanges(false);
      if (source === "saved") {
        const s = await client.status();
        if (s.kind === "ok") onStatus(s.value);
      }
      return;
    }
    if (r.kind === "failed") {
      if (fieldProblems(r.failure)) setTest({ kind: "none" });
      else setTest({ kind: "failed", failure: r.failure });
    }
  };

  const save = async () => {
    setError(null);
    setSaving(true);
    try {
      // A new key, or turning changes on, needs a fresh Confirm It Is You.
      const needsProof = source !== "saved" || (changes && !(saved?.changesAllowed ?? false));
      const call = () => client.saveConnection(input());
      let r: MailcowResult<MailcowStatus> | null = needsProof
        ? await proof(
            changes ? "allow WeMailIt to change things in Mailcow" : "save a Mailcow API key",
            call,
          )
        : await call();
      if (r?.kind === "confirmRequired") r = await proof("save the Mailcow connection", call);
      if (!r || r.kind === "confirmRequired") return;
      if (r.kind === "ok") {
        setApiKey("");
        onSaved(
          r.value,
          r.value.connection?.changesAllowed
            ? "Mailcow connection saved. Changes are allowed; each one asks first."
            : "Mailcow connection saved. WeMailIt only reads from Mailcow.",
        );
        return;
      }
      if (!fieldProblems(r.failure)) setError(failureText(r.failure));
    } finally {
      setSaving(false);
    }
  };

  const swWhy = !tested
    ? "Test the connection first."
    : readOnly
      ? "Needs a read-write key. This key is read-only."
      : "";

  const result = (() => {
    if (test.kind === "testing")
      return (
        <p className="help mc-loading" role="status">
          <Icon name="loader" size="sm" className="spin" />
          Testing the connection to {hostOf(fullAddress)}… This can take up to 30 seconds.
        </p>
      );
    if (test.kind === "failed") {
      const f = test.failure;
      if (f.code === "mailcow_key_refused")
        return (
          <div className="callout bad" role="alert">
            <Icon name="alert" />
            <div>
              {/* The server tells a wrong key from an address Mailcow does not allow,
                  each with what to do; nothing else is guessed here. */}
              <p>
                <strong>
                  {addressRefused(f.message)
                    ? "Mailcow Does Not Allow This Server."
                    : "Mailcow Refused The Key."}
                </strong>{" "}
                {f.message} Nothing was saved.
              </p>
              <div className="acts-row">
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => {
                    void runTest();
                  }}
                >
                  <Icon name="refresh" size="sm" />
                  Try Again
                </button>
              </div>
            </div>
          </div>
        );
      if (f.code === "mailcow_unreachable" || f.code === "network")
        return (
          <div className="callout warn" role="alert">
            <Icon name="alert" />
            <div>
              <p>
                <strong>Mailcow Could Not Be Reached.</strong> WeMailIt could not connect to{" "}
                {fullAddress}. {f.code === "network" ? "" : `${f.message} `}
                Check the address, and that this server can reach it (a firewall between them is the
                usual cause). Nothing was saved.
              </p>
              <div className="acts-row">
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => {
                    void runTest();
                  }}
                >
                  <Icon name="refresh" size="sm" />
                  Try Again
                </button>
              </div>
            </div>
          </div>
        );
      return (
        <div className="callout warn" role="alert">
          <Icon name="alert" />
          <p>
            <strong>Not Tested.</strong> {failureText(f)}
          </p>
        </div>
      );
    }
    if (test.kind === "ok") {
      const r = test.result;
      const counts = `Mailcow ${r.mailcowVersion ?? ""} answered, with ${String(r.domains)} ${
        r.domains === 1 ? "domain" : "domains"
      }.`;
      return r.keyAccess === "read_only" ? (
        <div className="callout ok" role="status">
          <Icon name="checkCircle" />
          <p>
            <strong>Connected: Read-Only Key.</strong> {counts} This key can read but not change, so
            WeMailIt can show Mailcow&rsquo;s state and People&rsquo;s mailbox list. To make
            changes, use a read-write key.
          </p>
        </div>
      ) : (
        <div className="callout ok" role="status">
          <Icon name="checkCircle" />
          <p>
            <strong>Connected: Read-Write Key.</strong> {counts} This key could change anything in
            Mailcow; WeMailIt changes things only while the switch below is on.
          </p>
        </div>
      );
    }
    return null;
  })();

  const keyField = !replacing ? (
    <div className="mc-saved-key">
      <Icon name="key" />
      <span>
        {source === "saved" && saved ? (
          <>
            <b>Saved</b> · {saved.keyAccess === "read_only" ? "read-only" : "read-write"} key,
            tested {clock(saved.keyTestedAt, nowMs)}
            {saved.keyRefused &&
              (saved.keyRefused.reason === "address_not_allowed"
                ? " · Mailcow does not allow this server's address"
                : " · refused by Mailcow")}
          </>
        ) : (
          <>
            <b>From First Time Setup</b> · not tested yet
          </>
        )}
      </span>
      <span className="spacer" />
      <button
        type="button"
        className="btn btn-secondary"
        disabled={testing}
        onClick={() => {
          setReplacing(true);
          setTest({ kind: "none" });
        }}
      >
        Replace
      </button>
      {saved && (
        <button
          type="button"
          className="btn btn-ghost"
          disabled={testing || status.recoverySession}
          onClick={() => {
            setRemoving(true);
          }}
        >
          Remove
        </button>
      )}
    </div>
  ) : (
    <div className="field narrow">
      <label htmlFor={`${id}-key`}>API Key</label>
      <div className="mc-key-row">
        <input
          className="input mono"
          id={`${id}-key`}
          type="password"
          autoComplete="off"
          spellCheck={false}
          placeholder="Paste the key from Mailcow"
          disabled={testing}
          value={apiKey}
          aria-invalid={keyError !== null}
          aria-describedby={`${id}-key-help${keyError ? ` ${id}-key-err` : ""}`}
          onChange={(e) => {
            setApiKey(e.target.value);
            setTest({ kind: "none" });
          }}
        />
        {(saved || status.setupKeyAvailable) && (
          <button
            type="button"
            className="btn btn-ghost"
            onClick={() => {
              setReplacing(false);
              setApiKey("");
              setKeyError(null);
              setTest({ kind: "none" });
            }}
          >
            Cancel
          </button>
        )}
      </div>
      <p className="help" id={`${id}-key-help`}>
        {KEY_HELP}
      </p>
      <ErrorLine id={`${id}-key-err`} message={keyError} />
    </div>
  );

  return (
    <>
      {!embedded && (
        <>
          <p className="crumbs">Administration · Mail Server · Mailcow</p>
          <h1 className="page-title" tabIndex={-1} ref={titleRef}>
            Set Up Mailcow Control
          </h1>
          <p className="lede">
            How WeMailIt reaches Mailcow, and whether it may change things there.
          </p>
        </>
      )}
      <div className={embedded ? undefined : "page-sections"}>
        <section className="set-card" aria-labelledby={`${id}-h`}>
          <h2 className="visually-hidden" id={`${id}-h`}>
            Connection
          </h2>
          {status.recoverySession && (
            <div className="mc-card-body">
              <div className="callout warn">
                <Icon name="lock" />
                <p>
                  <strong>Recovery session.</strong> The connection cannot be changed from the
                  recovery sign-in.
                </p>
              </div>
            </div>
          )}
          <ol className="mc-steps">
            <li className="mc-step done">
              <span className="mc-step-n" aria-hidden="true">
                1
              </span>
              <div className="mc-step-b">
                <h3>Mailcow Address</h3>
                <div className="field narrow">
                  <input
                    className="input"
                    id={`${id}-host`}
                    value={address}
                    aria-label="Mailcow Address"
                    disabled={testing}
                    aria-invalid={addressError !== null}
                    aria-describedby={`${id}-host-help${addressError ? ` ${id}-host-err` : ""}`}
                    onChange={(e) => {
                      setAddress(e.target.value);
                      setAddressError(null);
                      setTest({ kind: "none" });
                    }}
                  />
                  <p className="help" id={`${id}-host-help`}>
                    {status.suggestedAddress
                      ? "From the Mail Server set in First Time Setup. "
                      : ""}
                    WeMailIt calls {fullAddress.replace(/\/$/, "")}/api/v1/ over HTTPS and checks
                    its certificate.
                  </p>
                  <ErrorLine id={`${id}-host-err`} message={addressError} />
                </div>
              </div>
            </li>
            <li className={!replacing ? "mc-step done" : "mc-step"}>
              <span className="mc-step-n" aria-hidden="true">
                2
              </span>
              <div className="mc-step-b">
                <h3>API Key</h3>
                {keyField}
              </div>
            </li>
            <li className={tested ? "mc-step done" : "mc-step"}>
              <span className="mc-step-n" aria-hidden="true">
                3
              </span>
              <div className="mc-step-b">
                <h3>Test</h3>
                <p className="help">
                  Reads Mailcow&rsquo;s version and domains and finds out what the key may do. The
                  test changes nothing in Mailcow.
                </p>
                <div>
                  <button
                    type="button"
                    className="btn btn-secondary"
                    disabled={testing || status.recoverySession}
                    onClick={() => {
                      void runTest();
                    }}
                  >
                    {!testing && <Icon name="refresh" size="sm" />}
                    {testing ? "Testing…" : "Test Connection"}
                  </button>
                </div>
                {result}
              </div>
            </li>
            <li className={changes && !readOnly ? "mc-step done" : "mc-step"}>
              <span className="mc-step-n" aria-hidden="true">
                4
              </span>
              <div className="mc-step-b">
                <h3>Changes</h3>
                <div className="mc-sw-row">
                  <button
                    type="button"
                    className="switch"
                    role="switch"
                    id={`${id}-sw`}
                    aria-checked={changes && !readOnly}
                    aria-labelledby={`${id}-sw-l`}
                    aria-describedby={`${id}-sw-h${swWhy ? ` ${id}-sw-why` : ""}`}
                    disabled={swWhy !== "" || status.recoverySession}
                    onClick={() => {
                      setChanges((v) => !v);
                    }}
                  />
                  <div>
                    <span className="field-l" id={`${id}-sw-l`}>
                      Let WeMailIt Change Things In Mailcow
                    </span>
                    <p className="help" id={`${id}-sw-h`}>
                      Off: WeMailIt only reads from Mailcow. On: administrators can add and change
                      mailboxes, aliases and app passwords, and release quarantined mail. Every
                      change asks first and is recorded under Changes. WeMailIt never deletes
                      anything in Mailcow.
                    </p>
                    {swWhy && (
                      <p className="why" id={`${id}-sw-why`}>
                        <Icon name="lock" size="sm" />
                        {swWhy}
                      </p>
                    )}
                  </div>
                </div>
              </div>
            </li>
          </ol>
          <div className="mc-form-foot">
            <button
              type="button"
              className="btn btn-primary"
              disabled={!tested || saving || testing || status.recoverySession}
              onClick={() => {
                void save();
              }}
            >
              {saving ? "Saving…" : "Save"}
            </button>
            <button type="button" className="btn btn-ghost" onClick={onCancel}>
              Cancel
            </button>
            <span className="spacer" />
            {tested && <span className="help">Saving with changes on asks Confirm It Is You.</span>}
          </div>
          {error && (
            <div className="mc-card-body">
              <ErrorLine id={`${id}-err`} message={error} />
            </div>
          )}
        </section>
      </div>
      {removing && saved && (
        <RemoveDialog
          host={hostOf(saved.address)}
          remove={() => client.removeConnection()}
          onCancel={() => {
            setRemoving(false);
          }}
          onDone={(next) => {
            setRemoving(false);
            onRemoved(next);
          }}
        />
      )}
    </>
  );
}

function RemoveDialog({
  host,
  remove,
  onCancel,
  onDone,
}: {
  host: string;
  remove: () => Promise<MailcowResult<MailcowStatus>>;
  onCancel: () => void;
  onDone: (status: MailcowStatus) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <McDialog
      title="Remove The Mailcow Connection?"
      onClose={onCancel}
      error={error}
      actions={
        <>
          <button type="button" className="btn btn-secondary" data-autofocus onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-danger"
            disabled={busy}
            onClick={() => {
              setBusy(true);
              void remove().then((r) => {
                setBusy(false);
                if (r.kind === "ok") onDone(r.value);
                else if (r.kind === "failed") setError(failureText(r.failure));
              });
            }}
          >
            Remove Connection
          </button>
        </>
      }
    >
      <p>
        WeMailIt deletes its copy of the API key for {host} and stops reading from Mailcow. Nothing
        in Mailcow changes, and the key itself stays in Mailcow until you delete it there.
      </p>
    </McDialog>
  );
}
