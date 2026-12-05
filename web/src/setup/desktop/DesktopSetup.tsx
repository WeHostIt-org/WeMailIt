import { useEffect, useRef, useState } from "react";

import { AccountFields } from "../../accounts/AccountFields.tsx";
import { checkingText, detectControls, useAccountForm } from "../../accounts/useAccountForm.ts";
import type { DesktopAccountsClient } from "../../api/tauriAccounts.ts";
import { useLinkState } from "../../link/linkState.ts";
import { serverName } from "../../link/linkText.ts";
import { ServerLinkFlow } from "../../link/ServerLinkPage.tsx";
import type { PreferencesApi } from "../../preferences/usePreferences.ts";
import { focusIfReady } from "../../ui/focusRequest.ts";
import { Icon } from "../../ui/Icon.tsx";
import { InertButton } from "../../ui/Inert.tsx";
import { inertProps } from "../../ui/inertProps.ts";
import { Choice, FieldError } from "../controls.tsx";
import { LanguageSelect } from "../LanguageSelect.tsx";
import { THEME_LABELS } from "../languages.ts";
import { PanelHead } from "../PanelHead.tsx";
import { SetupFrame, WizardFooter } from "../SetupFrame.tsx";
import { AppearanceFields } from "./AppearanceFields.tsx";
import {
  DESKTOP_ACCOUNT_PREFIX,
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
  /**
   * The desktop engine's account commands. With them, Continue on Add Mail Account adds
   * the account; without them (the web build's preview) the form is only checked.
   */
  accounts?: DesktopAccountsClient | undefined;
  /** `added`: an account was added, so the mail window shows its mail. */
  onFinish: (added: boolean) => void;
}

/** Stands in for the account commands when there is no desktop engine: never called. */
const NO_ACCOUNTS: DesktopAccountsClient = {
  list: () => Promise.reject(new Error("No desktop engine.")),
  detect: () => Promise.reject(new Error("No desktop engine.")),
  add: () => Promise.reject(new Error("No desktop engine.")),
  cancelAdd: () => Promise.resolve(),
  changePassword: () => Promise.reject(new Error("No desktop engine.")),
  remove: () => Promise.reject(new Error("No desktop engine.")),
  updateServers: () => Promise.reject(new Error("No desktop engine.")),
};

/**
 * The desktop app's first run: Welcome → Add Mail Account → WeMailIt Server →
 * Appearance → Done. In the desktop app the account is checked with the mail server and
 * added on Continue; mail is downloaded when Sync is pressed in the mail window.
 */
export function DesktopSetup({ prefs, chip, accounts, onFinish }: DesktopSetupProps) {
  const [state, setState] = useState<DesktopState>(initialDesktopState);
  const form = useAccountForm(accounts ?? NO_ACCOUNTS, DESKTOP_ACCOUNT_PREFIX);
  // The desktop app's link to a WeMailIt server (the gate around every desktop screen keeps
  // it current); null without the desktop app, where linking is not possible.
  const linkApi = useLinkState();
  const link = linkApi?.state ?? null;
  const linked = link !== null && link.state !== "standalone";
  /** A link request waits for the browser: its code is shown, and leaving the link cancels it. */
  const waiting = link?.pending ?? null;
  /** Link And Sign In waits for the app (its confirmation window may be open). */
  const [starting, setStarting] = useState(false);
  /** Cancelling the waiting request because the person chose not to link. */
  const [cancelling, setCancelling] = useState(false);
  const [cancelProblem, setCancelProblem] = useState<string | null>(null);
  /** Use On This Computer Only and Skip This Step wait until a clean cancel is possible. */
  const leaveBlocked = starting || cancelling;
  /** The address of the account added on this run, if any. */
  const [added, setAdded] = useState<string | null>(null);
  const [current, setCurrent] = useState(0);
  const [reached, setReached] = useState(0);
  const [attempted, setAttempted] = useState<ReadonlySet<DesktopStepId>>(new Set());
  const contentRef = useRef<HTMLDivElement>(null);
  const focusNext = useRef<string | null>(null);

  useEffect(() => {
    const target = focusNext.current;
    if (!target) return;
    // Kept until the heading or field is shown, enabled and focused (the account fields
    // are disabled while Add Account checks).
    const heading = target === "heading";
    const el = heading
      ? (contentRef.current?.querySelector<HTMLElement>("h1") ?? null)
      : document.getElementById(target);
    if (!focusIfReady(el)) return;
    focusNext.current = null;
    if (heading && contentRef.current) contentRef.current.scrollTop = 0;
  });

  const stepId: DesktopStepId = DESKTOP_STEPS[current]?.id ?? "welcome";
  const shownState: DesktopState = {
    ...state,
    server: { ...state.server, mode: waiting ? "server" : state.server.mode },
  };
  const errors = attempted.has(stepId) ? validateDesktopStep(stepId, shownState, linked) : {};
  const last = current === DESKTOP_STEPS.length - 1;

  const goTo = (index: number) => {
    if (form.busy) return;
    const next = Math.max(0, Math.min(DESKTOP_STEPS.length - 1, index));
    setCurrent(next);
    setReached((r) => Math.max(r, next));
    focusNext.current = "heading";
  };

  const next = () => {
    if (last) {
      // Nothing typed is kept (the password was cleared when the check settled).
      setState(initialDesktopState);
      form.reset();
      onFinish(added !== null);
      return;
    }
    if (stepId === "account") {
      if (!accounts) {
        if (form.check()) goTo(current + 1);
        return;
      }
      if (form.busy) return;
      // Added already on this run (Back, then Continue): not added twice.
      if (added !== null && added === form.draft.email.trim().toLowerCase()) {
        goTo(current + 1);
        return;
      }
      const index = current;
      void form.submit().then((result) => {
        if (!result.account) return;
        setAdded(result.account.email.toLowerCase());
        const following = index + 1;
        setCurrent(following);
        setReached((r) => Math.max(r, following));
        focusNext.current = "heading";
      });
      return;
    }
    const found = validateDesktopStep(stepId, shownState, linked);
    if (Object.keys(found).length > 0) {
      setAttempted((a) => new Set(a).add(stepId));
      focusNext.current = Object.keys(found)[0] ?? null;
      return;
    }
    if (stepId === "server")
      setState((s) => ({ ...s, server: { ...s.server, decided: true, skipped: false } }));
    goTo(current + 1);
  };

  /**
   * Not linking after all: a request waiting for the browser is cancelled first, as Cancel
   * under the code does, so finishing in the browser afterwards links nothing. False when
   * the app did not cancel it (the choice stays as it was and the step says why).
   */
  const cancelWaiting = async (): Promise<boolean> => {
    if (!linkApi || !waiting) return true;
    setCancelling(true);
    setCancelProblem(null);
    try {
      const after = await linkApi.client.cancel();
      linkApi.update({ ...after, pending: null });
      return true;
    } catch (err) {
      setCancelProblem(
        `${err instanceof Error ? err.message : "The desktop app did not answer."} The link request is still waiting; press Cancel under the code.`,
      );
      return false;
    } finally {
      setCancelling(false);
    }
  };

  /** `then` at once when nothing waits, after the cancel otherwise. */
  const afterCancel = (then: () => void) => {
    if (leaveBlocked) return;
    if (!waiting) {
      then();
      return;
    }
    void cancelWaiting().then((cancelled) => {
      if (cancelled) then();
    });
  };

  const skipServer = () => {
    afterCancel(() => {
      setState((s) => ({
        ...s,
        server: { ...s.server, mode: "alone", decided: true, skipped: true },
      }));
      goTo(current + 1);
    });
  };

  const chooseAlone = () => {
    afterCancel(() => {
      setServer({ mode: "alone" });
    });
  };

  const setServer = (patch: Partial<DesktopState["server"]>) => {
    setState((s) => ({ ...s, server: { ...s.server, ...patch } }));
  };

  /** A waiting request keeps the link shown, whatever was chosen before it came. */
  const mode = shownState.server.mode;

  const serverSub = linked
    ? "Linked"
    : state.server.skipped
      ? "Skipped"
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

  const a = form.draft;
  const err = (id: string) => errors[id];

  let panel;
  switch (stepId) {
    case "welcome":
      panel = (
        <section className="panel" aria-labelledby="h-d-welcome">
          <PanelHead eyebrow="Step 1 Of 5" id="h-d-welcome" title="Welcome To WeMailIt">
            Let's get your mail on this computer. Add a mail account, optionally link this app to
            your organisation's WeMailIt server, and pick how it looks.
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
                  <b>Link To A WeMailIt Server (Optional)</b>
                  <span>
                    Only if your organisation runs a WeMailIt server and asks you to link this app.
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
                  <span>Your passwords stay in Windows Credential Manager on this computer.</span>
                </div>
              </li>
            </ul>
          </div>
          {!accounts && (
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
          )}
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
          <div className="setup-card" aria-busy={form.busy}>
            <div className="stack">
              <AccountFields
                idPrefix={DESKTOP_ACCOUNT_PREFIX}
                draft={a}
                onChange={form.change}
                problems={form.problems}
                passwordHelp={
                  accounts
                    ? "Your mailbox password or an app password. Stored in Windows Credential Manager."
                    : "Your mailbox password or an app password. In this version it is not saved: WeMailIt forgets it when setup closes."
                }
                detect={
                  accounts
                    ? detectControls(form)
                    : {
                        inert: (
                          <InertButton label="Detect Settings" className="btn btn-secondary">
                            <Icon name="wand" size="sm" />
                            Detect Settings
                          </InertButton>
                        ),
                      }
                }
                busy={form.busy}
              />
            </div>
          </div>
          {form.busy ? (
            <p className="help help--after-card account-status" role="status">
              <Icon name="loader" size="sm" className="spin" />
              <span>{checkingText(a)}</span>
            </p>
          ) : form.failed ? (
            <p className="help help--after-card account-status bad" role="status">
              <Icon name="alert" size="sm" />
              <span>Nothing was saved.</span>
            </p>
          ) : (
            <p className="help help--after-card">
              You can add more accounts later in Settings → Accounts.
            </p>
          )}
        </section>
      );
      break;

    case "server":
      panel = (
        <section className="panel" aria-labelledby="h-d-server">
          <PanelHead
            eyebrow="Step 3 Of 5 · Optional"
            id="h-d-server"
            title="Link To A WeMailIt Server"
          >
            This app is a mail client on its own. Linked to your organisation&apos;s WeMailIt
            server, it is still a mail client, and the server can administer it.
          </PanelHead>
          {/* Without the desktop app's link there is nothing to choose. */}
          {!linkApi && (
            <p className="help section">This app cannot be linked to a WeMailIt server.</p>
          )}
          {/* Once linked, only the server unlinks: the choice is not offered again. */}
          {linkApi && !linked && (
            <fieldset className="section">
              <legend className="visually-hidden">How To Use WeMailIt</legend>
              <div className="choices two">
                <Choice
                  name="d-mode"
                  id="d-mode-alone"
                  checked={mode === "alone"}
                  disabled={leaveBlocked}
                  onSelect={chooseAlone}
                  icon={<Icon name="monitor" />}
                  title="Use On This Computer Only"
                  description="Accounts and settings stay on this computer. Recommended for personal use."
                  describedBy={leaveBlocked ? "d-leave-help" : undefined}
                />
                <Choice
                  name="d-mode"
                  id={DESKTOP_FIELD.link}
                  checked={mode === "server"}
                  disabled={cancelling}
                  onSelect={() => {
                    setServer({ mode: "server", skipped: false });
                  }}
                  icon={<Icon name="server" />}
                  title="Link To A WeMailIt Server"
                  description="Link it if your organisation asks you to: your administrator can then see it, lock it and unlink it."
                  describedBy={err(DESKTOP_FIELD.link) ? "d-link-err" : undefined}
                />
              </div>
              <FieldError id="d-link-err" message={err(DESKTOP_FIELD.link)} />
              <FieldError id="d-cancel-err" message={cancelProblem ?? undefined} />
              {leaveBlocked && (
                <p className="help" id="d-leave-help" role="status">
                  {cancelling
                    ? "Cancelling the link request…"
                    : "Waiting for WeMailIt to start the link. You can choose again when it answers."}
                </p>
              )}
            </fieldset>
          )}
          {linkApi && (linked || mode === "server") && (
            <div className="section">
              <ServerLinkFlow inSetup onStarting={setStarting} />
              <div className="callout callout--spaced">
                <Icon name="info" />
                <p>
                  The account you added in step 2 stays on this computer. Your mail still goes
                  directly between this app and your mail server.
                </p>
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
          <AppearanceFields prefs={prefs} idPrefix="d" />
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
            {added !== null
              ? "Setup is finished on this computer and your mail account was added. Its mail is downloaded when you press Sync in the mail window."
              : "Setup is finished on this computer. Connecting to your mail server is not available in this version yet, so the account below was checked but not saved, and the mail window shows sample data."}
          </PanelHead>
          <div className="review-group">
            <dl className="review-kv">
              {(
                [
                  [
                    "Mail Account",
                    added !== null
                      ? `${added} · Added, not synced yet`
                      : `${a.email.trim() || "—"} · Not connected yet`,
                  ],
                  [
                    "WeMailIt Server",
                    !linked
                      ? "Not linked, this computer only"
                      : link.server
                        ? `${serverName(link.server)} · Linked`
                        : "Linked",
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
          {accounts
            ? "Theme and density are in the top bar of the mail window. Accounts, WeMailIt Server and Appearance are in Settings."
            : "Theme and density are in the top bar of the mail window. Accounts will be in Settings when they are available."}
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
          busy={form.busy}
          onSkip={stepId === "server" ? skipServer : undefined}
          skipDisabled={stepId === "server" && leaveBlocked}
          skipDescribedBy={stepId === "server" && leaveBlocked ? "d-leave-help" : undefined}
          nextLabel={last ? "Open WeMailIt" : form.busy ? "Checking The Mail Server" : "Continue"}
          last={last}
        />
      }
    >
      {panel}
    </SetupFrame>
  );
}
