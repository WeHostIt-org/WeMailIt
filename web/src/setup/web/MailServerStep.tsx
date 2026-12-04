import { useEffect, useRef, type ReactNode } from "react";

import { ChangedByYou } from "../../accounts/AccountFields.tsx";
import { FoundBox, TriedList } from "../../accounts/LookedUp.tsx";
import { useSetupClient } from "../../api/clientsContext.ts";
import {
  confirmed,
  emailDomain,
  imapChoice,
  lookingUpText,
  NO_CONFIRM,
  smtpChoice,
  sourceHost,
  stoppedText,
} from "../../api/lookup.ts";
import {
  ApiError,
  type DetectedService,
  type DetectResult,
  type LookupResult,
  type MailDetection,
} from "../../api/types.ts";
import { formatWait } from "../../signin/signInText.ts";
import { Icon } from "../../ui/Icon.tsx";
import { describedBy } from "../aria.ts";
import { Choice, FieldError, Result, SecretInput } from "../controls.tsx";
import { PanelHead } from "../PanelHead.tsx";
import {
  DETECT_SERVICES,
  FIELD,
  isEmail,
  normaliseHost,
  SECURITY_OPTIONS,
  withoutLookupFilled,
  type WebSetupState,
} from "./model.ts";
import type { StepProps } from "./stepProps.ts";

/** The address field of Look Up, and its button. */
const LOOKUP_EMAIL = "lookup-email";
const LOOKUP_BUTTON = "lookup-button";

function DetectStatus({ state }: { state: WebSetupState["mail"] }) {
  const { detect, detectedHost } = state;
  if (detect.kind === "idle") return null;
  if (detect.kind === "busy") return <Result tone="busy">Looking up {detectedHost}…</Result>;
  if (detect.kind === "error")
    return (
      <Result tone="bad">
        <strong>Could Not Check.</strong> {detect.message}
      </Result>
    );
  return <DetectAnswer host={detectedHost} result={detect.result} />;
}

type ServiceKey = (typeof DETECT_SERVICES)[number]["key"];

/** Where a service is looked for: the fixed Mailcow address (an IPv6 address in brackets). */
function address(host: string, key: ServiceKey, service: DetectedService): string {
  const h = host.includes(":") ? `[${host}]` : host;
  return key === "dav" ? `https://${h}/SOGo/dav/` : `${h}:${String(service.port)}`;
}

const SECURITY_LABEL: Record<DetectedService["security"], string> = {
  tls: "TLS",
  starttls: "STARTTLS",
  https: "HTTPS",
};

/** Why a service was not found, in plain words. */
function missingReason(key: ServiceKey, service: DetectedService): string {
  switch (service.result) {
    case "not_reachable":
      return key === "dav" ? "no answer over HTTPS" : `no answer on port ${String(service.port)}`;
    case "not_offered":
      return key === "dav"
        ? "no contacts and calendars service at /SOGo/dav/"
        : `port ${String(service.port)} answered, but not as this service with encryption`;
    case "certificate_problem":
      return "its certificate could not be verified";
    case "not_encrypted":
      return `port ${String(service.port)} answered without encryption`;
    case "tls_failed":
      return "the encrypted connection could not be set up";
    case "trust_store_unavailable":
      return "this WeMailIt server could not load the certificates it checks others against (see the server log)";
    case "found":
    case "not_checked":
      return "not checked";
  }
}

function DetectedTable({
  detection,
  caption,
  found,
}: {
  detection: MailDetection;
  caption: string;
  found: readonly (typeof DETECT_SERVICES)[number][];
}) {
  return (
    <div className="detected">
      <div className="detected-head">
        <Icon name="checkCircle" />
        <strong>{caption}</strong>
        <span className="detected-head__spacer" />
        <span className="detected-head__src">Checked without signing in.</span>
      </div>
      <table className="endpoints">
        <thead>
          <tr>
            <th scope="col">Service</th>
            <th scope="col">Address</th>
            <th scope="col">Security</th>
          </tr>
        </thead>
        <tbody>
          {found.map((s) => (
            <tr key={s.key}>
              <td className="svc">
                <span className="ok-dot" aria-hidden="true" />
                {s.name}
              </td>
              <td className="addr" data-sec={SECURITY_LABEL[detection[s.key].security]}>
                {address(detection.host, s.key, detection[s.key])}
              </td>
              <td className="sec">{SECURITY_LABEL[detection[s.key].security]}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function DetectAnswer({ host, result }: { host: string; result: DetectResult }) {
  switch (result.kind) {
    case "invalid":
      return (
        <Result tone="bad">
          <strong>Check The Host Name.</strong> {result.message}
        </Result>
      );
    case "throttled":
      return (
        <Result tone="info">
          <strong>
            {result.retryAfterSeconds < 60 ? "Try Again Shortly." : "Try Again Later."}
          </strong>{" "}
          {result.message} You can try again in {formatWait(result.retryAfterSeconds)}. Your
          settings can still be saved.
        </Result>
      );
    case "sessionExpired":
      return (
        <Result tone="bad">
          <strong>The Setup Session Has Ended.</strong> Go back to Welcome and enter the Setup Code
          again; your other choices are kept.
        </Result>
      );
    case "alreadyComplete":
      return (
        <Result tone="info">
          <strong>Setup Is Already Complete.</strong> Someone finished setting up this server.
          Reload this page to sign in.
        </Result>
      );
    case "done":
      return <DetectionOutcome host={host} detection={result.detection} />;
  }
}

function DetectionOutcome({ host, detection }: { host: string; detection: MailDetection }) {
  const shown = detection.host || host;
  switch (detection.outcome) {
    case "address_not_allowed":
      return (
        <Result tone="bad">
          <strong>WeMailIt Does Not Connect To This Address.</strong> {shown} points to a local or
          reserved address (such as this machine, a link-local or a cloud metadata address), so
          nothing was contacted. Enter the mail server&apos;s own host name.
        </Result>
      );
    case "private_network_needed":
      return (
        <Result tone="info">
          <strong>{shown} Is On A Private Network.</strong> Nothing was contacted. If that is right,
          tick This Mail Server Is On A Private Network below and detect again.
        </Result>
      );
    case "too_many_addresses":
      return (
        <Result tone="bad">
          <strong>Too Many Addresses.</strong> {shown} has more addresses than Detect Settings looks
          at, so nothing was contacted. Enter the mail server&apos;s own host name, or enter the
          settings by hand under Use A Different Mail Server.
        </Result>
      );
    case "not_allowed_by_policy":
      return (
        <Result tone="bad">
          <strong>Not Allowed By This Server&apos;s Connection Rules.</strong> WeMailIt&apos;s
          connection settings do not allow connecting to {shown}, so nothing was contacted. The host
          name is saved as you entered it.
        </Result>
      );
    case "name_not_found":
      return (
        <Result tone="bad">
          <strong>Host Not Found.</strong> No address was found for {shown}. Check the spelling. The
          host name is saved as you entered it.
        </Result>
      );
    case "checked":
      break;
  }
  const found = DETECT_SERVICES.filter((s) => detection[s.key].result === "found");
  const missing = DETECT_SERVICES.filter((s) => detection[s.key].result !== "found");
  const reasons = missing
    .map((s) => `${s.name}: ${missingReason(s.key, detection[s.key])}.`)
    .join(" ");
  if (found.length === 0)
    return (
      <Result tone="bad">
        <strong>No Mailcow Services Found At {shown}.</strong> {reasons} The host name is saved as
        you entered it; check it, and that this server can reach Mailcow.
      </Result>
    );
  return (
    <div className="stack">
      <DetectedTable
        detection={detection}
        found={found}
        caption={
          missing.length === 0 ? `Mailcow Detected At ${shown}` : `Mailcow Found At ${shown}`
        }
      />
      {missing.length > 0 ? (
        <Result tone="info">
          <strong>Not Found.</strong> {reasons} The host name is saved as you entered it; the
          features that use these services stay off until they answer.
        </Result>
      ) : null}
    </div>
  );
}

/** The answer of Look Up (Use A Different Mail Server), except Settings Found. */
function LookupAnswer({ result }: { result: LookupResult }) {
  switch (result.kind) {
    case "invalid":
      return (
        <Result tone="bad">
          <strong>Check The Address.</strong> {result.message}
        </Result>
      );
    case "throttled":
      // Under a minute: one is still running (a moment); otherwise the limit on lookups.
      return (
        <Result tone="bad">
          <strong>
            {result.retryAfterSeconds < 60 ? "Try Again Shortly." : "Too Many Lookups."}
          </strong>{" "}
          {result.message} You can try again in {formatWait(result.retryAfterSeconds)}, or enter the
          servers below.
        </Result>
      );
    case "sessionExpired":
      return (
        <Result tone="bad">
          <strong>The Setup Session Has Ended.</strong> Go back to Welcome and enter the Setup Code
          again; your other choices are kept.
        </Result>
      );
    case "alreadyComplete":
      return (
        <Result tone="info">
          <strong>Setup Is Already Complete.</strong> Someone finished setting up this server.
          Reload this page to sign in.
        </Result>
      );
    case "done": {
      const { lookup } = result;
      const stopped = stoppedText(lookup);
      return (
        <Result tone="bad">
          <strong>{stopped ? stopped.title : "No Settings Found."}</strong>{" "}
          {stopped
            ? stopped.text
            : `${lookup.domain} publishes no mail settings. Enter the servers below.`}
          <TriedList domain={lookup.domain} tried={lookup.tried} />
        </Result>
      );
    }
  }
}

/** Requests of running lookups, by `lookupRequest` (as `running` for detections). */
const lookups = new Map<number, AbortController>();
let lastLookupRequest = 0;

/**
 * The requests of running detections, by `detectRequest`. Kept outside the component so
 * a detection can still be stopped after the step was left and opened again.
 */
const running = new Map<number, AbortController>();
/** Detection numbers are unique in the page, so an old answer never matches a new one. */
let lastDetectRequest = 0;

/** Why Detect Settings could not ask the server, in plain words. */
function requestFailure(error: unknown): string {
  if (error instanceof ApiError && error.status > 0)
    return `The WeMailIt server answered with an unexpected error (HTTP ${String(error.status)}). Try again; if it keeps happening, see the server log.`;
  return "Cannot reach the WeMailIt server. Check the connection and try again.";
}

export function MailServerStep({ state, update, errors }: StepProps) {
  const setup = useSetupClient();
  const { mail } = state;
  /** After Stop, Look Up takes the focus once it is enabled again. */
  const focusLookUp = useRef(false);
  useEffect(() => {
    if (!focusLookUp.current || mail.lookup.kind === "busy") return;
    focusLookUp.current = false;
    document.getElementById(LOOKUP_BUTTON)?.focus();
  });
  const set = (patch: Partial<WebSetupState["mail"]>) => {
    update((s) => ({ ...s, mail: { ...s.mail, ...patch } }));
  };

  /**
   * The host or the Private Network box changed: any detection running for the old
   * values is stopped (the server stops it too), and its answer will not be shown.
   */
  const forgetDetection = (patch: Partial<WebSetupState["mail"]>) => {
    running.get(mail.detectRequest)?.abort();
    running.delete(mail.detectRequest);
    lastDetectRequest += 1;
    set({ ...patch, detect: { kind: "idle" }, detectRequest: lastDetectRequest });
  };

  const detect = async () => {
    const host = normaliseHost(mail.mailcowHost);
    if (!host) {
      set({
        detect: { kind: "error", message: "Enter the host name of your Mailcow server first." },
      });
      document.getElementById(FIELD.mailcowHost)?.focus();
      return;
    }
    running.get(mail.detectRequest)?.abort();
    running.delete(mail.detectRequest);
    lastDetectRequest += 1;
    const id = lastDetectRequest;
    const controller = new AbortController();
    running.set(id, controller);
    set({ detect: { kind: "busy" }, detectedHost: host, detectRequest: id });
    // Only the answer of this very detection, still current, is shown.
    const answer = (
      next: (s: WebSetupState) => WebSetupState,
    ): ((s: WebSetupState) => WebSetupState) => {
      return (s) => (s.mail.detectRequest === id && s.mail.detect.kind === "busy" ? next(s) : s);
    };
    try {
      const result = await setup.detectMailServer(host, mail.privateNetwork, controller.signal);
      update(
        answer((s) => ({
          ...s,
          // As at Finish Setup: back to Welcome for the code, everything else kept.
          ...(result.kind === "sessionExpired" ? { codeVerified: false } : {}),
          mail: { ...s.mail, detect: { kind: "done", result } },
        })),
      );
    } catch (error) {
      if (controller.signal.aborted) return;
      update(
        answer((s) => ({
          ...s,
          mail: { ...s.mail, detect: { kind: "error", message: requestFailure(error) } },
        })),
      );
    } finally {
      running.delete(id);
    }
  };

  /**
   * The address changed, or Stop: any running lookup is stopped and its answer dropped,
   * and the servers an earlier Use These Settings filled in are cleared (sec L1).
   */
  const forgetLookup = (patch: Partial<WebSetupState["mail"]>) => {
    lookups.get(mail.lookupRequest)?.abort();
    lookups.delete(mail.lookupRequest);
    lastLookupRequest += 1;
    set({
      ...withoutLookupFilled(mail),
      ...patch,
      lookup: { kind: "idle" },
      lookupRequest: lastLookupRequest,
      lookupConfirm: NO_CONFIRM,
      lookupUsed: false,
    });
  };

  const lookUp = async () => {
    const email = mail.lookupEmail.trim();
    if (!isEmail(email)) {
      set({
        lookup: { kind: "error", message: "Enter a full email address, such as name@example.com." },
      });
      document.getElementById(LOOKUP_EMAIL)?.focus();
      return;
    }
    lookups.get(mail.lookupRequest)?.abort();
    lookups.delete(mail.lookupRequest);
    lastLookupRequest += 1;
    const id = lastLookupRequest;
    const controller = new AbortController();
    lookups.set(id, controller);
    set({
      ...withoutLookupFilled(mail),
      lookup: { kind: "busy" },
      lookupRequest: id,
      lookupConfirm: NO_CONFIRM,
      lookupUsed: false,
    });
    const answer =
      (next: (s: WebSetupState) => WebSetupState) =>
      (s: WebSetupState): WebSetupState =>
        s.mail.lookupRequest === id && s.mail.lookup.kind === "busy" ? next(s) : s;
    try {
      const result = await setup.lookUpMailSettings(email, controller.signal);
      update(
        answer((s) => ({
          ...s,
          ...(result.kind === "sessionExpired" ? { codeVerified: false } : {}),
          mail: { ...s.mail, lookup: { kind: "done", result } },
        })),
      );
    } catch (error) {
      if (controller.signal.aborted) return;
      update(
        answer((s) => ({
          ...s,
          mail: { ...s.mail, lookup: { kind: "error", message: requestFailure(error) } },
        })),
      );
    } finally {
      lookups.delete(id);
    }
  };

  /**
   * Use These Settings: the confirmed servers go into the fields below. The Private
   * Network box is cleared: an allowance for private addresses is never applied silently
   * to a looked-up host (the administrator can tick it again deliberately).
   */
  const useFound = () => {
    if (mail.lookup.kind !== "done" || mail.lookup.result.kind !== "done") return;
    const found = mail.lookup.result.lookup.found;
    if (!found || !confirmed(found, mail.lookupConfirm)) return;
    const filled = {
      imapHost: found.imap.host,
      imapSecurity: imapChoice(found.imap),
      smtpHost: found.smtp.host,
      smtpSecurity: smtpChoice(found.smtp),
    };
    set({ ...filled, lookupFilled: filled, lookupUsed: true, privateNetwork: false });
    document.getElementById(FIELD.otherImap)?.focus();
  };

  /**
   * A server field changed. After Use These Settings this is D5: the found box, its ticks
   * and its "published by" go, and Changed By You is shown instead.
   */
  const setServer = (patch: Partial<WebSetupState["mail"]>) => {
    set(
      mail.lookupUsed && !mail.lookupChanged
        ? { ...patch, lookupChanged: true, lookupConfirm: NO_CONFIRM }
        : patch,
    );
  };

  let lookupStatus: ReactNode = null;
  const lk = mail.lookup;
  if (lk.kind === "busy") {
    lookupStatus = <Result tone="busy">{lookingUpText(emailDomain(mail.lookupEmail))}</Result>;
  } else if (lk.kind === "error")
    lookupStatus = (
      <Result tone="bad">
        <strong>Could Not Look Up.</strong> {lk.message}
      </Result>
    );
  else if (lk.kind === "done") {
    const r = lk.result;
    if (r.kind === "done" && r.lookup.found && mail.lookupChanged) {
      lookupStatus = <ChangedByYou from={sourceHost(r.lookup.found.source, r.lookup.domain)} />;
    } else if (r.kind === "done" && r.lookup.found) {
      lookupStatus = (
        <div className="stack">
          <FoundBox
            idPrefix="web"
            lookup={{ ...r.lookup, found: r.lookup.found }}
            confirm={mail.lookupConfirm}
            onConfirm={(patch) => {
              set({ lookupConfirm: { ...mail.lookupConfirm, ...patch } });
            }}
            onUse={useFound}
            used={mail.lookupUsed}
            passwordNote="Mailbox Login sends people's passwords to these servers when they sign in."
            showLogin={false}
          />
          {mail.lookupUsed && !mail.privateNetwork && (
            <Result tone="info">
              The servers were filled in below. This Mail Server Is On A Private Network is off;
              looked-up servers are public.
            </Result>
          )}
        </div>
      );
    } else lookupStatus = <LookupAnswer result={r} />;
  }

  const fieldError = (id: string) => errors[id];

  return (
    <section className="panel mail-step" aria-labelledby="h-web-mail">
      <PanelHead eyebrow="Step 3 Of 5 · Optional" id="h-web-mail" title="Connect Your Mail Server">
        WeMailIt works best with Mailcow. Enter its host name and WeMailIt finds the rest. You can
        skip this and add it later; Mailbox Login on the next step then needs a server of its own.
      </PanelHead>

      <fieldset className="section">
        <legend className="visually-hidden">Mail Server Type</legend>
        <div className="choices two">
          <Choice
            name="mail-kind"
            id="mail-kind-mailcow"
            checked={mail.kind === "mailcow"}
            onSelect={() => {
              set({ kind: "mailcow" });
            }}
            icon={<Icon name="server" />}
            title="Mailcow"
            description="Detect settings automatically. Optional API access adds Quarantine and spam controls."
          />
          <Choice
            name="mail-kind"
            id="mail-kind-other"
            checked={mail.kind === "other"}
            onSelect={() => {
              set({ kind: "other" });
            }}
            icon={<Icon name="settings" />}
            title="Use A Different Mail Server"
            description="Any IMAP and SMTP server. Enter the settings by hand."
          />
        </div>
      </fieldset>

      {mail.kind === "mailcow" ? (
        <div className="section">
          <div className="section setup-card">
            <div className="field">
              <label htmlFor={FIELD.mailcowHost}>Mailcow Host Name</label>
              <div className="input-row input-row--wide">
                <input
                  className="input mono"
                  id={FIELD.mailcowHost}
                  type="text"
                  placeholder="mail.example.com"
                  spellCheck={false}
                  autoComplete="off"
                  value={mail.mailcowHost}
                  aria-invalid={Boolean(fieldError(FIELD.mailcowHost))}
                  aria-describedby={describedBy(
                    fieldError(FIELD.mailcowHost) && "mailcow-host-err",
                    "mailcow-host-help",
                  )}
                  onChange={(e) => {
                    forgetDetection({ mailcowHost: e.target.value });
                  }}
                />
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={mail.detect.kind === "busy"}
                  onClick={() => {
                    void detect();
                  }}
                >
                  <Icon name="wand" size="sm" />
                  Detect Settings
                </button>
              </div>
              <FieldError id="mailcow-host-err" message={fieldError(FIELD.mailcowHost)} />
              <p className="help" id="mailcow-host-help">
                The name you use for the Mailcow admin page, without https://.
              </p>
            </div>
            <div className="detect-status" role="status" aria-live="polite">
              <DetectStatus state={mail} />
            </div>
          </div>

          <div className="section setup-card">
            <div className="field">
              <label htmlFor="mailcow-key">
                Mailcow API Key <span className="opt">(Optional)</span>
              </label>
              <div className="field-max">
                <SecretInput
                  id={FIELD.mailcowKey}
                  label="Mailcow API Key"
                  autoComplete="off"
                  mono
                  value={mail.apiKey}
                  invalid={Boolean(fieldError(FIELD.mailcowKey))}
                  describedBy={describedBy(
                    fieldError(FIELD.mailcowKey) && "mailcow-key-err",
                    "mailcow-key-help",
                  )}
                  onChange={(apiKey) => {
                    set({ apiKey });
                  }}
                />
              </div>
              <FieldError id="mailcow-key-err" message={fieldError(FIELD.mailcowKey)} />
              <p className="help" id="mailcow-key-help">
                Create one in Mailcow under System → Configuration → Access → API, and allow this
                server's IP address there. A read-only key shows Quarantine and spam scores; a
                read-write key also lets people release quarantined mail and manage aliases. Stored
                encrypted.
              </p>
            </div>
          </div>
        </div>
      ) : (
        <div className="section">
          <div className="section setup-card">
            <div className="field">
              <label htmlFor={LOOKUP_EMAIL}>
                Find The Settings From An Email Address <span className="opt">(Optional)</span>
              </label>
              <div className="input-row input-row--wide">
                <input
                  className="input"
                  id={LOOKUP_EMAIL}
                  type="email"
                  placeholder="name@example.com"
                  spellCheck={false}
                  autoComplete="off"
                  value={mail.lookupEmail}
                  aria-describedby="lookup-email-help"
                  onChange={(e) => {
                    forgetLookup({ lookupEmail: e.target.value });
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      if (mail.lookup.kind !== "busy") void lookUp();
                    }
                  }}
                />
                <button
                  type="button"
                  className="btn btn-secondary"
                  id={LOOKUP_BUTTON}
                  disabled={mail.lookup.kind === "busy"}
                  onClick={() => {
                    void lookUp();
                  }}
                >
                  <Icon name="wand" size="sm" />
                  Look Up
                </button>
                {mail.lookup.kind === "busy" && (
                  <button
                    type="button"
                    className="btn btn-ghost"
                    onClick={() => {
                      // Stop: the lookup ends; the focus goes back to Look Up (CR L5).
                      forgetLookup({});
                      focusLookUp.current = true;
                    }}
                  >
                    <Icon name="x" size="sm" />
                    Stop
                  </button>
                )}
              </div>
              <p className="help" id="lookup-email-help">
                An address on this mail server. The WeMailIt server asks its domain for the
                settings; the address is sent to that domain only. No password is needed.
              </p>
            </div>
            <div className="detect-status" role="status" aria-live="polite">
              {lookupStatus}
            </div>
          </div>
          <div className="section setup-card">
            <div className="stack">
              <div className="fields two">
                <div className="field">
                  <label htmlFor={FIELD.otherImap}>IMAP Host</label>
                  <input
                    className="input mono"
                    id={FIELD.otherImap}
                    type="text"
                    placeholder="imap.example.org"
                    spellCheck={false}
                    autoComplete="off"
                    value={mail.imapHost}
                    aria-invalid={Boolean(fieldError(FIELD.otherImap))}
                    aria-describedby={describedBy(fieldError(FIELD.otherImap) && "other-imap-err")}
                    onChange={(e) => {
                      setServer({ imapHost: e.target.value });
                    }}
                  />
                  <FieldError id="other-imap-err" message={fieldError(FIELD.otherImap)} />
                </div>
                <div className="field">
                  <label htmlFor="other-imap-sec">IMAP Port And Security</label>
                  <select
                    className="select"
                    id="other-imap-sec"
                    value={mail.imapSecurity}
                    onChange={(e) => {
                      const v = SECURITY_OPTIONS.imap.find((o) => o.value === e.target.value);
                      if (v) setServer({ imapSecurity: v.value });
                    }}
                  >
                    {SECURITY_OPTIONS.imap.map((o) => (
                      <option key={o.value} value={o.value}>
                        {o.label}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="field">
                  <label htmlFor={FIELD.otherSmtp}>SMTP Host</label>
                  <input
                    className="input mono"
                    id={FIELD.otherSmtp}
                    type="text"
                    placeholder="smtp.example.org"
                    spellCheck={false}
                    autoComplete="off"
                    value={mail.smtpHost}
                    aria-invalid={Boolean(fieldError(FIELD.otherSmtp))}
                    aria-describedby={describedBy(fieldError(FIELD.otherSmtp) && "other-smtp-err")}
                    onChange={(e) => {
                      setServer({ smtpHost: e.target.value });
                    }}
                  />
                  <FieldError id="other-smtp-err" message={fieldError(FIELD.otherSmtp)} />
                </div>
                <div className="field">
                  <label htmlFor="other-smtp-sec">SMTP Port And Security</label>
                  <select
                    className="select"
                    id="other-smtp-sec"
                    value={mail.smtpSecurity}
                    onChange={(e) => {
                      const v = SECURITY_OPTIONS.smtp.find((o) => o.value === e.target.value);
                      if (v) setServer({ smtpSecurity: v.value });
                    }}
                  >
                    {SECURITY_OPTIONS.smtp.map((o) => (
                      <option key={o.value} value={o.value}>
                        {o.label}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="other-sieve">
                    Sieve Host <span className="opt">(Optional)</span>
                  </label>
                  <input
                    className="input mono"
                    id={FIELD.otherSieve}
                    type="text"
                    placeholder="imap.example.org"
                    spellCheck={false}
                    autoComplete="off"
                    value={mail.sieveHost}
                    aria-invalid={Boolean(fieldError(FIELD.otherSieve))}
                    aria-describedby={describedBy(
                      fieldError(FIELD.otherSieve) && "other-sieve-err",
                      "other-sieve-help",
                    )}
                    onChange={(e) => {
                      set({ sieveHost: e.target.value });
                    }}
                  />
                  <FieldError id="other-sieve-err" message={fieldError(FIELD.otherSieve)} />
                  <p className="help" id="other-sieve-help">
                    For server-side filters and vacation replies. Port 4190.
                  </p>
                </div>
                <div className="field">
                  <label htmlFor={FIELD.otherDav}>
                    CalDAV And CardDAV URL <span className="opt">(Optional)</span>
                  </label>
                  <input
                    className="input mono"
                    id={FIELD.otherDav}
                    type="url"
                    placeholder="https://dav.example.org/"
                    spellCheck={false}
                    autoComplete="off"
                    value={mail.davUrl}
                    aria-invalid={Boolean(fieldError(FIELD.otherDav))}
                    aria-describedby={describedBy(fieldError(FIELD.otherDav) && "other-dav-err")}
                    onChange={(e) => {
                      set({ davUrl: e.target.value });
                    }}
                  />
                  <FieldError id="other-dav-err" message={fieldError(FIELD.otherDav)} />
                </div>
              </div>
              <p className="help">Connections without TLS or STARTTLS are not offered.</p>
            </div>
          </div>
        </div>
      )}

      <div className="section setup-card">
        <div className="check">
          <input
            type="checkbox"
            id={FIELD.mailPrivateNetwork}
            checked={mail.privateNetwork}
            aria-describedby="mail-private-network-help"
            onChange={(e) => {
              // A detection ran (or runs) with the other answer: it no longer applies.
              // Sec N4: ticked after Use These Settings, the looked-up servers may now be
              // reached at private addresses, which the found box never said: it goes, as
              // for any other change (D5, Changed By You).
              const ticked = e.target.checked;
              forgetDetection(
                ticked && mail.lookupUsed && !mail.lookupChanged
                  ? { privateNetwork: true, lookupChanged: true, lookupConfirm: NO_CONFIRM }
                  : { privateNetwork: ticked },
              );
            }}
          />
          <label htmlFor={FIELD.mailPrivateNetwork}>This Mail Server Is On A Private Network</label>
          <p className="help" id="mail-private-network-help">
            Tick this when the mail server is on the same private network as WeMailIt, such as a
            Mailcow on a 10.x or 192.168.x address. It lets WeMailIt connect to private addresses
            for this server only.
          </p>
        </div>
      </div>
    </section>
  );
}
