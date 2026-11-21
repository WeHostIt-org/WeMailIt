import { useSetupClient } from "../../api/clientsContext.ts";
import type { CheckResult } from "../../api/types.ts";
import { Icon } from "../../ui/Icon.tsx";
import { describedBy } from "../aria.ts";
import { Choice, FieldError, Result, SecretInput } from "../controls.tsx";
import { PanelHead } from "../PanelHead.tsx";
import { FIELD, normaliseHost, SECURITY_OPTIONS, type WebSetupState } from "./model.ts";
import type { StepProps } from "./stepProps.ts";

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
  return <DetectOutcome host={detectedHost} result={detect.result} />;
}

function DetectOutcome({ host, result }: { host: string; result: CheckResult }) {
  switch (result.kind) {
    case "notAvailable":
      return (
        <Result tone="info">
          <strong>Detection Is Not Available Yet.</strong> This server cannot look up mail settings
          yet. The host name {host} is saved as you entered it; WeMailIt does not check it now.
        </Result>
      );
    case "invalid":
      return (
        <Result tone="bad">
          <strong>Check The Host Name.</strong> {result.message}
        </Result>
      );
  }
}

export function MailServerStep({ state, update, errors }: StepProps) {
  const setup = useSetupClient();
  const { mail } = state;
  const set = (patch: Partial<WebSetupState["mail"]>) => {
    update((s) => ({ ...s, mail: { ...s.mail, ...patch } }));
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
    set({ detect: { kind: "busy" }, detectedHost: host });
    try {
      const result = await setup.detectMailServer(host);
      update((s) =>
        s.mail.detectedHost === host && s.mail.detect.kind === "busy"
          ? { ...s, mail: { ...s.mail, detect: { kind: "done", result } } }
          : s,
      );
    } catch {
      update((s) =>
        s.mail.detectedHost === host
          ? {
              ...s,
              mail: {
                ...s.mail,
                detect: { kind: "error", message: "Cannot reach the WeMailIt server. Try again." },
              },
            }
          : s,
      );
    }
  };

  const fieldError = (id: string) => errors[id];

  return (
    <section className="panel" aria-labelledby="h-web-mail">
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
                    set({ mailcowHost: e.target.value, detect: { kind: "idle" } });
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
                      set({ imapHost: e.target.value });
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
                      if (v) set({ imapSecurity: v.value });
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
                      set({ smtpHost: e.target.value });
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
                      if (v) set({ smtpSecurity: v.value });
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
              set({ privateNetwork: e.target.checked });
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
