import { useEffect, useRef, useState } from "react";

import { useSetupClient } from "../../api/clientsContext.ts";
import type { PreferencesApi } from "../../preferences/usePreferences.ts";
import { SetupFrame, WizardFooter } from "../SetupFrame.tsx";
import { AdminStep } from "./AdminStep.tsx";
import { CompleteStep } from "./CompleteStep.tsx";
import { MailServerStep } from "./MailServerStep.tsx";
import { MethodsStep } from "./MethodsStep.tsx";
import {
  buildCompleteRequest,
  FIELD,
  initialWebState,
  methodsOn,
  reviewProblems,
  stepIndex,
  validateStep,
  WEB_STEPS,
  type FieldErrors,
  type WebSetupState,
  type WebStepId,
} from "./model.ts";
import { ReviewStep } from "./ReviewStep.tsx";
import type { Update } from "./stepProps.ts";
import { WelcomeStep } from "./WelcomeStep.tsx";

interface WebSetupProps {
  prefs: PreferencesApi;
  /** "webmail.example.com · Version 0.1" */
  chip: string;
  host: string;
  onGoToSignIn: () => void;
}

/** Forgets every secret once setup is saved. */
function withoutSecrets(state: WebSetupState): WebSetupState {
  return {
    ...state,
    setupCode: "",
    admin: { ...state.admin, password: "", confirm: "" },
    mail: { ...state.mail, apiKey: "" },
    sso: {
      ...state.sso,
      providers: state.sso.providers.map((p) => ({ ...p, clientSecret: "" })),
    },
  };
}

/** Sections that must be open so a field with an error can be shown and focused. */
function expandFor(errors: FieldErrors, state: WebSetupState): WebSetupState {
  const keys = Object.keys(errors);
  const mailbox = keys.some((k) => k === FIELD.mailboxSame || k === FIELD.mailboxHost);
  const sso = keys.some((k) => k.startsWith("provider-"));
  return {
    ...state,
    mailbox: mailbox ? { ...state.mailbox, expanded: true } : state.mailbox,
    sso: sso ? { ...state.sso, expanded: true } : state.sso,
  };
}

/**
 * The web server's First Time Setup: Welcome → Administrator → Mail Server → Sign-In
 * Methods → Review, then the completion screen. All state, including secrets, stays in
 * this component's memory.
 */
export function WebSetup({ prefs, chip, host, onGoToSignIn }: WebSetupProps) {
  const setup = useSetupClient();
  const [state, setState] = useState<WebSetupState>(initialWebState);
  const [current, setCurrent] = useState(0);
  const [reached, setReached] = useState(0);
  const [attempted, setAttempted] = useState<ReadonlySet<WebStepId>>(new Set());
  /** The server refused this code; shown until the code is edited. */
  const [codeError, setCodeError] = useState<{ code: string; message: string } | null>(null);
  const [finishError, setFinishError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [finished, setFinished] = useState(false);
  const contentRef = useRef<HTMLDivElement>(null);
  /** Where focus goes after the next render: "heading" or a field id. */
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

  const update: Update = (change) => {
    setState(change);
  };

  const stepId: WebStepId = WEB_STEPS[current]?.id ?? "welcome";
  const errors: FieldErrors = attempted.has(stepId) ? validateStep(stepId, state) : {};
  const problems = reviewProblems(state);

  const goTo = (index: number) => {
    const next = Math.max(0, Math.min(WEB_STEPS.length - 1, index));
    setCurrent(next);
    setReached((r) => Math.max(r, next));
    focusNext.current = "heading";
  };

  const fail = (step: WebStepId, found: FieldErrors) => {
    setAttempted((a) => new Set(a).add(step));
    setState((s) => expandFor(found, s));
    focusNext.current = Object.keys(found)[0] ?? null;
  };

  const checkCode = async () => {
    setBusy(true);
    setCodeError(null);
    try {
      const result = await setup.startSession(state.setupCode.trim());
      switch (result.kind) {
        case "ok":
          setState((s) => ({ ...s, codeVerified: true }));
          goTo(current + 1);
          return;
        case "invalid":
          setCodeError({
            code: state.setupCode,
            message: "That Setup Code is not right. Check the server log and enter it again.",
          });
          break;
        case "tooManyAttempts":
          setCodeError({
            code: state.setupCode,
            message:
              "Too many wrong Setup Codes. The server has printed a new code in its log; enter that one.",
          });
          break;
        case "alreadyComplete":
          setCodeError({
            code: state.setupCode,
            message: "This server has already been set up. Reload the page to sign in.",
          });
          break;
      }
    } catch {
      setCodeError({
        code: state.setupCode,
        message: "Cannot reach the server to check the Setup Code. Try again.",
      });
    } finally {
      setBusy(false);
    }
    focusNext.current = FIELD.setupCode;
    setAttempted((a) => new Set(a).add("welcome"));
  };

  const finish = async () => {
    if (problems.length > 0) return;
    setBusy(true);
    setFinishError(null);
    try {
      const result = await setup.complete(buildCompleteRequest(state));
      switch (result.kind) {
        case "ok":
          setState(withoutSecrets);
          setFinished(true);
          focusNext.current = "heading";
          return;
        case "sessionExpired":
          setState((s) => ({ ...s, codeVerified: false }));
          setFinishError(
            "The setup session has ended. Go back to Welcome and enter the Setup Code again; your other choices are kept.",
          );
          break;
        case "rejected":
          setFinishError(
            `The server did not accept these settings${result.message ? `: ${result.message}` : "."}`,
          );
          break;
      }
    } catch {
      setFinishError("Cannot reach the server, so nothing was saved. Try again.");
    } finally {
      setBusy(false);
    }
    focusNext.current = "heading";
  };

  const next = () => {
    if (busy) return;
    if (stepId === "review") {
      void finish();
      return;
    }
    const found = validateStep(stepId, state);
    if (Object.keys(found).length > 0) {
      fail(stepId, found);
      return;
    }
    if (stepId === "welcome" && !state.codeVerified) {
      void checkCode();
      return;
    }
    if (stepId === "mail")
      setState((s) => ({ ...s, mail: { ...s.mail, skipped: false, decided: true } }));
    goTo(current + 1);
  };

  const skipMail = () => {
    setState((s) => ({ ...s, mail: { ...s.mail, skipped: true, decided: true } }));
    goTo(current + 1);
  };

  const mailSub = !state.mail.decided
    ? "Optional"
    : state.mail.skipped
      ? "Skipped"
      : state.mail.kind === "mailcow"
        ? "Mailcow"
        : "Different Server";
  const subs: Record<WebStepId, string> = {
    welcome: "Setup Code And Language",
    admin: "First Local Account",
    mail: mailSub,
    methods: `${String(methodsOn(state))} Of 3 On`,
    review: "Check And Finish",
  };
  const steps = WEB_STEPS.map((s) => ({ name: s.name, sub: subs[s.id] }));
  const last = current === WEB_STEPS.length - 1;

  const stepProps = { state, update, errors, host };

  return (
    <SetupFrame
      heading="Server Setup"
      steps={steps}
      current={current}
      reached={reached}
      finished={finished}
      onGoTo={goTo}
      chip={chip}
      contentRef={contentRef}
      onSubmit={next}
      help={
        finished ? null : (
          <section className="help-box" aria-labelledby="help-code-title">
            <h2 id="help-code-title">Where Is The Setup Code?</h2>
            It is printed once in the server log when WeMailIt first starts. On the Docker host,
            run:
            <code>docker compose logs wemailit | grep "Setup Code"</code>
          </section>
        )
      }
      footer={
        finished ? null : (
          <WizardFooter
            index={current}
            total={WEB_STEPS.length}
            name={WEB_STEPS[current]?.name ?? ""}
            onBack={() => {
              goTo(current - 1);
            }}
            onSkip={stepId === "mail" ? skipMail : undefined}
            nextLabel={last ? "Finish Setup" : "Continue"}
            last={last}
            busy={busy}
            nextDisabled={last && problems.length > 0}
            nextDescribedBy={last && problems.length > 0 ? "review-problems" : undefined}
          />
        )
      }
    >
      {finished ? (
        <CompleteStep state={state} host={host} onGoToSignIn={onGoToSignIn} />
      ) : stepId === "welcome" ? (
        <WelcomeStep
          {...stepProps}
          codeError={codeError?.code === state.setupCode ? codeError.message : null}
          theme={prefs.theme}
          onTheme={prefs.setTheme}
        />
      ) : stepId === "admin" ? (
        <AdminStep {...stepProps} />
      ) : stepId === "mail" ? (
        <MailServerStep {...stepProps} />
      ) : stepId === "methods" ? (
        <MethodsStep {...stepProps} />
      ) : (
        <ReviewStep
          state={state}
          problems={problems}
          host={host}
          theme={prefs.theme}
          finishError={finishError}
          onEdit={(step) => {
            goTo(stepIndex(step));
          }}
        />
      )}
    </SetupFrame>
  );
}
