import { useEffect, useRef, useState } from "react";

import type { PreferencesApi } from "../../preferences/usePreferences.ts";
import { Icon } from "../../ui/Icon.tsx";
import { InertButton } from "../../ui/Inert.tsx";
import { inertProps } from "../../ui/inertProps.ts";
import { describedBy } from "../aria.ts";
import { Choice, FieldError, SecretInput } from "../controls.tsx";
import { LanguageSelect } from "../LanguageSelect.tsx";
import { THEME_LABELS } from "../languages.ts";
import { PanelHead } from "../PanelHead.tsx";
import { SetupFrame, WizardFooter } from "../SetupFrame.tsx";
import { SECURITY_OPTIONS } from "../web/model.ts";
import {
  DESKTOP_FIELD,
  DESKTOP_STEPS,
  initialDesktopState,
  validateDesktopStep,
  type DesktopState,
  type DesktopStepId,
} from "./model.ts";

interface DesktopSetupProps {
  prefs: PreferencesApi;
  /** "Desktop App · Version 0.1" */
  chip: string;
  onFinish: () => void;
}

/**
 * The desktop app's first run: Welcome → Add Mail Account → WeMailIt Server →
 * Appearance → Done. The account form is checked but not connected or saved yet.
 */
export function DesktopSetup({ prefs, chip, onFinish }: DesktopSetupProps) {
  const [state, setState] = useState<DesktopState>(initialDesktopState);
  const [current, setCurrent] = useState(0);
  const [reached, setReached] = useState(0);
  const [attempted, setAttempted] = useState<ReadonlySet<DesktopStepId>>(new Set());
  const contentRef = useRef<HTMLDivElement>(null);
  const focusNext = useRef<string | null>(null);

  useEffect(() => {
    const target = focusNext.current;
    if (!target) return;
    focusNext.current = null;
    if (target === "heading") {
      if (contentRef.current) contentRef.current.scrollTop = 0;
      contentRef.current?.querySelector<HTMLElement>("h1")?.focus();
    } else {
      document.getElementById(target)?.focus();
    }
  });

  const stepId: DesktopStepId = DESKTOP_STEPS[current]?.id ?? "welcome";
  const errors = attempted.has(stepId) ? validateDesktopStep(stepId, state) : {};
  const last = current === DESKTOP_STEPS.length - 1;

  const goTo = (index: number) => {
    const next = Math.max(0, Math.min(DESKTOP_STEPS.length - 1, index));
    setCurrent(next);
    setReached((r) => Math.max(r, next));
    focusNext.current = "heading";
  };

  const next = () => {
    if (last) {
      // Nothing from the account form is kept.
      setState(initialDesktopState);
      onFinish();
      return;
    }
    const found = validateDesktopStep(stepId, state);
    if (Object.keys(found).length > 0) {
      setAttempted((a) => new Set(a).add(stepId));
      focusNext.current = Object.keys(found)[0] ?? null;
      return;
    }
    if (stepId === "server")
      setState((s) => ({ ...s, server: { ...s.server, decided: true, skipped: false } }));
    goTo(current + 1);
  };

  const skipServer = () => {
    setState((s) => ({
      ...s,
      server: { ...s.server, mode: "alone", decided: true, skipped: true },
    }));
    goTo(current + 1);
  };

  const setAccount = (patch: Partial<DesktopState["account"]>) => {
    setState((s) => ({ ...s, account: { ...s.account, ...patch } }));
  };
  const setServer = (patch: Partial<DesktopState["server"]>) => {
    setState((s) => ({ ...s, server: { ...s.server, ...patch } }));
  };

  const serverSub = state.server.skipped
    ? "Skipped"
    : state.server.mode === "server"
      ? "Connect To Server"
      : state.server.decided
        ? "This Computer Only"
        : "Optional";
  const subs: Record<DesktopStepId, string> = {
    welcome: "Language",
    account: "Detect Settings",
    server: serverSub,
    appearance: "Theme And Density",
    done: "Open WeMailIt",
  };

  const a = state.account;
  const err = (id: string) => errors[id];

  let panel;
  switch (stepId) {
    case "welcome":
      panel = (
        <section className="panel" aria-labelledby="h-d-welcome">
          <PanelHead eyebrow="Step 1 Of 5" id="h-d-welcome" title="Welcome To WeMailIt">
            Let's get your mail on this computer. Add a mail account, optionally connect to your
            organisation's WeMailIt server, and pick how it looks.
          </PanelHead>
          <div className="section">
            <ul className="plan">
              <li>
                <Icon name="mail" />
                <div>
                  <b>Add A Mail Account</b>
                  <span>
                    Enter your address and WeMailIt detects the settings. Mailcow servers are
                    recognised automatically.
                  </span>
                </div>
              </li>
              <li>
                <Icon name="server" />
                <div>
                  <b>Connect To A Server (Optional)</b>
                  <span>
                    If your organisation runs a WeMailIt server, sign in to it instead of working on
                    your own.
                  </span>
                </div>
              </li>
              <li>
                <Icon name="palette" />
                <div>
                  <b>Choose The Look</b>
                  <span>Light or dark, comfortable or compact.</span>
                </div>
              </li>
              <li>
                <Icon name="lock" />
                <div>
                  <b>Private By Default</b>
                  <span>Your passwords stay in the system keychain on this computer.</span>
                </div>
              </li>
            </ul>
          </div>
          <div className="callout callout--spaced">
            <Icon name="info" />
            <div>
              <p>
                <strong>Early version.</strong> WeMailIt cannot connect to mail servers from this
                app yet. Setup checks what you enter, but does not save the account or connect to
                it; the mail window shows sample data until mail sync arrives.
              </p>
            </div>
          </div>
          <div className="section">
            <div className="field narrow">
              <label htmlFor="d-language">Language</label>
              <LanguageSelect
                id="d-language"
                value={state.language}
                onChange={(language) => {
                  setState((s) => ({ ...s, language }));
                }}
              />
            </div>
          </div>
        </section>
      );
      break;

    case "account":
      panel = (
        <section className="panel" aria-labelledby="h-d-account">
          <PanelHead eyebrow="Step 2 Of 5" id="h-d-account" title="Add Your Mail Account">
            Enter your email address and WeMailIt looks up the server settings for you.
          </PanelHead>
          <div className="setup-card">
            <div className="stack">
              <div className="field narrow">
                <label htmlFor={DESKTOP_FIELD.name}>Your Name</label>
                <input
                  className="input"
                  id={DESKTOP_FIELD.name}
                  type="text"
                  autoComplete="name"
                  value={a.name}
                  aria-invalid={Boolean(err(DESKTOP_FIELD.name))}
                  aria-describedby={describedBy(
                    err(DESKTOP_FIELD.name) && "d-name-err",
                    "d-name-help",
                  )}
                  onChange={(e) => {
                    setAccount({ name: e.target.value });
                  }}
                />
                <FieldError id="d-name-err" message={err(DESKTOP_FIELD.name)} />
                <p className="help" id="d-name-help">
                  Shown to people who receive your mail.
                </p>
              </div>
              <div className="field">
                <label htmlFor={DESKTOP_FIELD.email}>Email Address</label>
                <div className="input-row input-row--wide">
                  <input
                    className="input"
                    id={DESKTOP_FIELD.email}
                    type="email"
                    autoComplete="username"
                    spellCheck={false}
                    value={a.email}
                    aria-invalid={Boolean(err(DESKTOP_FIELD.email))}
                    aria-describedby={describedBy(err(DESKTOP_FIELD.email) && "d-email-err")}
                    onChange={(e) => {
                      setAccount({ email: e.target.value });
                    }}
                  />
                  <InertButton label="Detect Settings" className="btn btn-secondary">
                    <Icon name="wand" size="sm" />
                    Detect Settings
                  </InertButton>
                </div>
                <FieldError id="d-email-err" message={err(DESKTOP_FIELD.email)} />
              </div>
              <div className="field narrow">
                <label htmlFor={DESKTOP_FIELD.password}>Password</label>
                <SecretInput
                  id={DESKTOP_FIELD.password}
                  label="Password"
                  autoComplete="current-password"
                  value={a.password}
                  invalid={Boolean(err(DESKTOP_FIELD.password))}
                  describedBy={describedBy(
                    err(DESKTOP_FIELD.password) && "d-password-err",
                    "d-password-help",
                  )}
                  onChange={(password) => {
                    setAccount({ password });
                  }}
                />
                <FieldError id="d-password-err" message={err(DESKTOP_FIELD.password)} />
                <p className="help" id="d-password-help">
                  Your mailbox password or an app password. In this version it is not saved:
                  WeMailIt forgets it when setup closes.
                </p>
              </div>
              <div className="check">
                <input
                  type="checkbox"
                  id="d-dav"
                  checked={a.dav}
                  aria-describedby="d-dav-help"
                  onChange={(e) => {
                    setAccount({ dav: e.target.checked });
                  }}
                />
                <label htmlFor="d-dav">Also Sync Calendars And Contacts</label>
                <p className="help" id="d-dav-help">
                  Uses CalDAV and CardDAV when the server offers them.
                </p>
              </div>
              <div>
                <button
                  type="button"
                  className="link-btn"
                  aria-expanded={a.manual}
                  aria-controls="d-manual"
                  onClick={() => {
                    setAccount({ manual: !a.manual });
                  }}
                >
                  Enter Settings Manually
                </button>
              </div>
              {a.manual && (
                <div className="fields two" id="d-manual">
                  <div className="field">
                    <label htmlFor={DESKTOP_FIELD.imap}>IMAP Host</label>
                    <input
                      className="input mono"
                      id={DESKTOP_FIELD.imap}
                      type="text"
                      placeholder="imap.example.org"
                      spellCheck={false}
                      autoComplete="off"
                      value={a.imapHost}
                      aria-invalid={Boolean(err(DESKTOP_FIELD.imap))}
                      aria-describedby={describedBy(err(DESKTOP_FIELD.imap) && "d-imap-err")}
                      onChange={(e) => {
                        setAccount({ imapHost: e.target.value });
                      }}
                    />
                    <FieldError id="d-imap-err" message={err(DESKTOP_FIELD.imap)} />
                  </div>
                  <div className="field">
                    <label htmlFor="d-imap-sec">IMAP Port And Security</label>
                    <select
                      className="select"
                      id="d-imap-sec"
                      value={a.imapSecurity}
                      onChange={(e) => {
                        const v = SECURITY_OPTIONS.imap.find((o) => o.value === e.target.value);
                        if (v) setAccount({ imapSecurity: v.value });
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
                    <label htmlFor={DESKTOP_FIELD.smtp}>SMTP Host</label>
                    <input
                      className="input mono"
                      id={DESKTOP_FIELD.smtp}
                      type="text"
                      placeholder="smtp.example.org"
                      spellCheck={false}
                      autoComplete="off"
                      value={a.smtpHost}
                      aria-invalid={Boolean(err(DESKTOP_FIELD.smtp))}
                      aria-describedby={describedBy(err(DESKTOP_FIELD.smtp) && "d-smtp-err")}
                      onChange={(e) => {
                        setAccount({ smtpHost: e.target.value });
                      }}
                    />
                    <FieldError id="d-smtp-err" message={err(DESKTOP_FIELD.smtp)} />
                  </div>
                  <div className="field">
                    <label htmlFor="d-smtp-sec">SMTP Port And Security</label>
                    <select
                      className="select"
                      id="d-smtp-sec"
                      value={a.smtpSecurity}
                      onChange={(e) => {
                        const v = SECURITY_OPTIONS.smtp.find((o) => o.value === e.target.value);
                        if (v) setAccount({ smtpSecurity: v.value });
                      }}
                    >
                      {SECURITY_OPTIONS.smtp.map((o) => (
                        <option key={o.value} value={o.value}>
                          {o.label}
                        </option>
                      ))}
                    </select>
                  </div>
                </div>
              )}
            </div>
          </div>
          <p className="help help--after-card">
            You can add more accounts later in Settings → Accounts.
          </p>
        </section>
      );
      break;

    case "server":
      panel = (
        <section className="panel" aria-labelledby="h-d-server">
          <PanelHead
            eyebrow="Step 3 Of 5 · Optional"
            id="h-d-server"
            title="Connect To A WeMailIt Server"
          >
            Most people use WeMailIt on its own. If your organisation runs a WeMailIt web server,
            you can sign in to it so your accounts, rules and settings follow you between devices.
          </PanelHead>
          <fieldset className="section">
            <legend className="visually-hidden">How To Use WeMailIt</legend>
            <div className="choices two">
              <Choice
                name="d-mode"
                id="d-mode-alone"
                checked={state.server.mode === "alone"}
                onSelect={() => {
                  setServer({ mode: "alone" });
                }}
                icon={<Icon name="monitor" />}
                title="Use On This Computer Only"
                description="Accounts and settings stay on this computer. Recommended for personal use."
              />
              <Choice
                name="d-mode"
                id="d-mode-server"
                checked={state.server.mode === "server"}
                onSelect={() => {
                  setServer({ mode: "server", skipped: false });
                }}
                icon={<Icon name="server" />}
                title="Connect To A WeMailIt Server"
                description="Sign in with the account your organisation gave you. Settings sync from the server."
              />
            </div>
          </fieldset>
          {state.server.mode === "server" && (
            <div className="section setup-card">
              <div className="stack">
                <div className="field">
                  <label htmlFor={DESKTOP_FIELD.server}>Server Address</label>
                  <div className="input-row input-row--wide">
                    <input
                      className="input mono"
                      id={DESKTOP_FIELD.server}
                      type="url"
                      placeholder="https://webmail.example.com"
                      spellCheck={false}
                      autoComplete="url"
                      value={state.server.address}
                      aria-invalid={Boolean(err(DESKTOP_FIELD.server))}
                      aria-describedby={describedBy(
                        err(DESKTOP_FIELD.server) && "d-server-err",
                        "d-server-help",
                      )}
                      onChange={(e) => {
                        setServer({ address: e.target.value });
                      }}
                    />
                    <InertButton label="Check Server" className="btn btn-secondary">
                      <Icon name="plug" size="sm" />
                      Check Server
                    </InertButton>
                  </div>
                  <FieldError id="d-server-err" message={err(DESKTOP_FIELD.server)} />
                  <p className="help" id="d-server-help">
                    The address you open WeMailIt at in a browser.
                  </p>
                </div>
                <div className="callout">
                  <Icon name="info" />
                  <p>
                    Signing in to a WeMailIt server from the desktop app is not available yet. The
                    address is not saved; this computer keeps working on its own.
                  </p>
                </div>
              </div>
            </div>
          )}
        </section>
      );
      break;

    case "appearance":
      panel = (
        <section className="panel" aria-labelledby="h-d-appearance">
          <PanelHead eyebrow="Step 4 Of 5" id="h-d-appearance" title="Choose The Look">
            Changes apply straight away so you can see them.
          </PanelHead>
          <fieldset className="section">
            <legend className="section-title">Theme</legend>
            <div className="choices">
              {(
                [
                  ["system", "monitor", "Follows the Windows or desktop setting."],
                  ["light", "sun", "Near-white surfaces."],
                  ["dark", "moon", "Charcoal surfaces."],
                ] as const
              ).map(([value, icon, description]) => (
                <Choice
                  key={value}
                  name="d-theme"
                  id={`d-theme-${value}`}
                  checked={prefs.theme === value}
                  onSelect={() => {
                    prefs.setTheme(value);
                  }}
                  icon={<Icon name={icon} />}
                  title={THEME_LABELS[value]}
                  description={description}
                />
              ))}
            </div>
          </fieldset>
          <fieldset className="section">
            <legend className="section-title">Density</legend>
            <div className="choices two">
              <Choice
                name="d-density"
                id="d-density-comfortable"
                checked={prefs.density === "comfortable"}
                onSelect={() => {
                  prefs.setDensity("comfortable");
                }}
                title="Comfortable"
                description="Avatars and a preview line in the message list."
              />
              <Choice
                name="d-density"
                id="d-density-compact"
                checked={prefs.density === "compact"}
                onSelect={() => {
                  prefs.setDensity("compact");
                }}
                title="Compact"
                description="More messages on screen, smaller controls."
              />
            </div>
          </fieldset>
          <div className="section">
            <div className="check">
              <input
                type="checkbox"
                id="d-notify"
                checked={false}
                {...inertProps("Show Notifications For New Mail")}
                onChange={() => undefined}
                onClick={(e) => {
                  e.preventDefault();
                }}
              />
              <label htmlFor="d-notify">Show Notifications For New Mail</label>
            </div>
            <div className="check">
              <input
                type="checkbox"
                id="d-startup"
                checked={false}
                {...inertProps("Start WeMailIt When I Sign In To This Computer")}
                onChange={() => undefined}
                onClick={(e) => {
                  e.preventDefault();
                }}
              />
              <label htmlFor="d-startup">Start WeMailIt When I Sign In To This Computer</label>
            </div>
          </div>
        </section>
      );
      break;

    case "done":
      panel = (
        <section className="panel" aria-labelledby="h-d-done">
          <div className="done-mark">
            <Icon name="check" size="lg" />
          </div>
          <PanelHead id="h-d-done" title="WeMailIt Is Ready">
            Setup is finished on this computer. Connecting to your mail server is not available in
            this version yet, so the account below was checked but not saved, and the mail window
            shows sample data.
          </PanelHead>
          <div className="review-group">
            <dl className="review-kv">
              {(
                [
                  ["Mail Account", `${a.email.trim() || "—"} · Not connected yet`],
                  ["Calendars And Contacts", a.dav ? "Not connected yet" : "Off"],
                  [
                    "WeMailIt Server",
                    state.server.mode === "server"
                      ? `${state.server.address.trim()} · Not connected, not available yet`
                      : "Not connected, this computer only",
                  ],
                  ["Theme", THEME_LABELS[prefs.theme]],
                  ["Density", prefs.density === "compact" ? "Compact" : "Comfortable"],
                ] as const
              ).map(([key, value]) => (
                <div className="review-kv__row" key={key}>
                  <dt>{key}</dt>
                  <dd>{value}</dd>
                </div>
              ))}
            </dl>
          </div>
        </section>
      );
      break;
  }

  return (
    <SetupFrame
      heading="Get Started"
      steps={DESKTOP_STEPS.map((s) => ({ name: s.name, sub: subs[s.id] }))}
      current={current}
      reached={reached}
      onGoTo={goTo}
      chip={chip}
      contentRef={contentRef}
      onSubmit={next}
      help={
        <section className="help-box" aria-labelledby="help-desk-title">
          <h2 id="help-desk-title">Everything Can Change Later</h2>
          Theme and density are in the top bar of the mail window. Accounts and the server
          connection will be in Settings when they are available.
        </section>
      }
      footer={
        <WizardFooter
          index={current}
          total={DESKTOP_STEPS.length}
          name={DESKTOP_STEPS[current]?.name ?? ""}
          onBack={() => {
            goTo(current - 1);
          }}
          onSkip={stepId === "server" ? skipServer : undefined}
          nextLabel={last ? "Open WeMailIt" : "Continue"}
          last={last}
        />
      }
    >
      {panel}
    </SetupFrame>
  );
}
