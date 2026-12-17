import type { ThemePreference } from "../../preferences/preferences.ts";
import { BusyStatus, GoLabel, StepLine } from "../../signin/SignInFrame.tsx";
import { Icon } from "../../ui/Icon.tsx";
import { describedBy } from "../aria.ts";
import { FieldError } from "../controls.tsx";
import { LanguageSelect } from "../LanguageSelect.tsx";
import { asLanguage, THEME_LABELS } from "../languages.ts";
import { FIELD } from "./model.ts";
import type { StepProps } from "./stepProps.ts";

interface WelcomeStepProps extends StepProps {
  /** The server refused the code (shown even before Continue validation). */
  codeError: string | null;
  theme: ThemePreference;
  onTheme: (theme: ThemePreference) => void;
  /** "webmail.example.com · Version 0.1" */
  chip: string;
  /** The server is checking the Setup Code. */
  busy: boolean;
  /**
   * The person came back to Welcome from a later step (the code still accepted): a way
   * straight back there, as the step list gives on the other steps.
   */
  resume?: { stepName: string; onResume: () => void } | undefined;
}

/**
 * Step 1, in the sign-in frame (SetupSplit): the Setup Code, language and theme, what
 * setup will do, then Continue.
 */
export function WelcomeStep({
  state,
  update,
  errors,
  codeError,
  theme,
  onTheme,
  chip,
  busy,
  resume,
}: WelcomeStepProps) {
  const error = errors[FIELD.setupCode] ?? codeError ?? undefined;
  return (
    <section className="setup-welcome" aria-labelledby="h-web-welcome">
      <StepLine>Step 1 Of 5 · Welcome</StepLine>
      <h1 className="signin-title" id="h-web-welcome" tabIndex={-1}>
        Set Up This WeMailIt Server
      </h1>
      <p className="signin-lead">
        This server has not been set up yet. Setup takes about five minutes, and every choice can be
        changed later.
      </p>
      <p className="host">{chip}</p>

      <div className="setup-welcome__part">
        <h2 className="setup-welcome__title">Prove You Run This Server</h2>
        <p className="help">
          Until setup is finished, anyone who can reach this address sees this page. The Setup Code
          makes sure only the person with access to the server can claim it.
        </p>
        <div className="field">
          <label htmlFor={FIELD.setupCode}>Setup Code</label>
          <input
            className="input mono"
            id={FIELD.setupCode}
            type="text"
            inputMode="text"
            autoComplete="one-time-code"
            spellCheck={false}
            autoCapitalize="characters"
            placeholder="XXXX-XXXX-XXXX"
            value={state.setupCode}
            aria-invalid={Boolean(error)}
            aria-describedby={describedBy(
              error && "setup-code-err",
              state.codeVerified && "setup-code-ok",
              "setup-code-help",
            )}
            onChange={(e) => {
              const setupCode = e.target.value;
              update((s) => ({ ...s, setupCode, codeVerified: false }));
            }}
          />
          <FieldError id="setup-code-err" message={error} />
          {state.codeVerified && (
            <p className="field-ok" id="setup-code-ok">
              <Icon name="checkCircle" size="sm" />
              The server accepted this Setup Code.
            </p>
          )}
          <p className="help" id="setup-code-help">
            Twelve letters and numbers, printed in the server log at first start. It stops working
            when setup is finished, and after five wrong attempts a new code is printed.
          </p>
        </div>
        <section className="help-box" aria-labelledby="help-code-title">
          <h2 id="help-code-title">Where Is The Setup Code?</h2>
          It is printed in the server log each time WeMailIt starts until setup is finished. On the
          Docker host, run:
          <code>docker compose logs wemailit | grep "Setup Code"</code>
        </section>
      </div>

      <div className="setup-welcome__part">
        <h2 className="setup-welcome__title">Language And Theme</h2>
        <div className="field">
          <label htmlFor="web-language">Language</label>
          <LanguageSelect
            id="web-language"
            value={state.language}
            helpId="web-language-help"
            onChange={(language) => {
              update((s) => ({ ...s, language: asLanguage(language) }));
            }}
          />
          <p className="help" id="web-language-help">
            Used for setup and as the default for everyone on this server. WeMailIt is in English
            only for now.
          </p>
        </div>
        <fieldset className="field">
          <legend>Theme</legend>
          <div className="radios inline">
            {(["system", "light", "dark"] as const).map((t) => (
              <div className="check" key={t}>
                <input
                  type="radio"
                  name="web-theme"
                  id={`web-theme-${t}`}
                  checked={theme === t}
                  onChange={() => {
                    onTheme(t);
                  }}
                />
                <label htmlFor={`web-theme-${t}`}>{THEME_LABELS[t]}</label>
              </div>
            ))}
          </div>
        </fieldset>
      </div>

      <div className="setup-welcome__part">
        <h2 className="setup-welcome__title">What Setup Will Do</h2>
        <ul className="plan">
          <li>
            <Icon name="shieldCheck" />
            <div>
              <b>Create The First Administrator</b>
              <span>
                A local account that can always sign in, even if other sign-in methods fail.
              </span>
            </div>
          </li>
          <li>
            <Icon name="server" />
            <div>
              <b>Connect Your Mail Server</b>
              <span>Detect Mailcow settings automatically, or enter another server by hand.</span>
            </div>
          </li>
          <li>
            <Icon name="key" />
            <div>
              <b>Choose How People Sign In</b>
              <span>Local accounts, mailbox login, single sign-on, or any mix of them.</span>
            </div>
          </li>
          <li>
            <Icon name="checkCircle" />
            <div>
              <b>Review And Finish</b>
              <span>Nothing is saved until you choose Finish Setup on the last step.</span>
            </div>
          </li>
        </ul>
      </div>

      <button
        type="submit"
        className="btn btn-primary btn-block signin-go"
        disabled={busy}
        aria-busy={busy}
      >
        <GoLabel busy={busy} label="Continue" busyLabel="Checking The Setup Code…" />
      </button>
      <BusyStatus busy={busy} text="Checking the Setup Code with the server." />
      {resume && (
        <p className="setup-welcome__resume">
          <button type="button" className="link-btn" disabled={busy} onClick={resume.onResume}>
            Continue Where You Left Off
          </button>
          <span className="help">{resume.stepName}</span>
        </p>
      )}
    </section>
  );
}
