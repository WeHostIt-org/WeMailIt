import { useLayoutEffect, useRef, useState } from "react";

import { useSetupClient } from "../../api/clientsContext.ts";
import type { PendingSignIn, SessionUser } from "../../api/types.ts";
import type { PreferencesApi } from "../../preferences/usePreferences.ts";
import { formatWait } from "../../signin/signInText.ts";
import { focusIfReady } from "../../ui/focusRequest.ts";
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
  serverProblems,
  stepIndex,
  validateStep,
  WEB_STEPS,
  type FieldErrors,
  type ServerProblem,
  type WebSetupState,
  type WebStepId,
} from "./model.ts";
import { ReviewStep } from "./ReviewStep.tsx";
import { SetupSplit } from "./SetupSplit.tsx";
import type { Update } from "./stepProps.ts";
import { WelcomeStep } from "./WelcomeStep.tsx";

interface WebSetupProps {
  prefs: PreferencesApi;
  /** "webmail.example.com · Version 0.1" */
  chip: string;
  host: string;
  /** Setup is saved and the administrator is signed in: open the app. */
  onContinue: (user: SessionUser) => void;
  /** Setup is saved; the administrator must still pass two-step verification. */
  onTwoStep: (pending: PendingSignIn) => void;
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
function expandFor(fields: readonly string[], state: WebSetupState): WebSetupState {
  const local = fields.includes(FIELD.selfRegDomains);
  const mailbox = fields.some(
    (k) => k === FIELD.mailboxSame || k === FIELD.mailboxHost || k === FIELD.domainInput,
  );
  const sso = fields.some((k) => k.startsWith("provider-"));
  return {
    ...state,
    local: local ? { ...state.local, expanded: true } : state.local,
    mailbox: mailbox ? { ...state.mailbox, expanded: true } : state.mailbox,
    sso: sso ? { ...state.sso, expanded: true } : state.sso,
  };
}

/**
 * The web server's First Time Setup: Welcome → Administrator → Mail Server → Sign-In
 * Methods → Review, then the completion screen. All state, including secrets, stays in
 * this component's memory.
 */
export function WebSetup({ prefs, chip, host, onContinue, onTwoStep }: WebSetupProps) {
  const setup = useSetupClient();
  const [state, setState] = useState<WebSetupState>(initialWebState);
  const [current, setCurrent] = useState(0);
  const [reached, setReached] = useState(0);
  const [attempted, setAttempted] = useState<ReadonlySet<WebStepId>>(new Set());
  /** The server refused this code; shown until the code is edited. */
  const [codeError, setCodeError] = useState<{ code: string; message: string } | null>(null);
  const [finishError, setFinishError] = useState<string | null>(null);
  /** Field errors from the server's last answer to Finish Setup, until the field changes. */
  const [fromServer, setFromServer] = useState<ServerProblem[]>([]);
  const [busy, setBusy] = useState(false);
  const [signedIn, setSignedIn] = useState<
    { kind: "user"; user: SessionUser } | { kind: "twoStep"; pending: PendingSignIn } | null
  >(null);
  const contentRef = useRef<HTMLDivElement>(null);
  /**
   * Where focus goes after the next render: "heading" or a field id. Moved in a layout
   * effect, in the same commit that shows the step or the error, so focus and the new
   * content arrive together (a passive effect could run after the error is visible).
   */
  const focusNext = useRef<string | null>(null);

  useLayoutEffect(() => {
    const target = focusNext.current;
    if (!target) return;
    // Kept until the heading or field is shown, enabled and focused: an effect that runs
    // before the target can take the focus does not use the request up.
    const heading = target === "heading";
    const box = contentRef.current;
    const el = heading
      ? (box?.querySelector<HTMLElement>("h1") ?? null)
      : document.getElementById(target);
    if (!focusIfReady(el)) return;
    focusNext.current = null;
    // The step's own scroller, or the sign-in frame (it scrolls as one) on Welcome.
    if (heading && box) (box.closest<HTMLElement>(".signin-frame") ?? box).scrollTop = 0;
  });

  const update: Update = (change) => {
    setState(change);
  };

  const stepId: WebStepId = WEB_STEPS[current]?.id ?? "welcome";
  const serverErrors: FieldErrors = {};
  for (const p of fromServer)
    if (p.step === stepId && p.field && !(p.field in serverErrors))
      serverErrors[p.field] = p.message;
  const errors: FieldErrors = {
    ...serverErrors,
    ...(attempted.has(stepId) ? validateStep(stepId, state) : {}),
  };
  const problems = reviewProblems(state);

  const goTo = (index: number) => {
    const next = Math.max(0, Math.min(WEB_STEPS.length - 1, index));
    setCurrent(next);
    setReached((r) => Math.max(r, next));
    focusNext.current = "heading";
  };

  const fail = (step: WebStepId, found: FieldErrors) => {
    setAttempted((a) => new Set(a).add(step));
    setState((s) => expandFor(Object.keys(found), s));
    focusNext.current = Object.keys(found)[0] ?? null;
  };

  const checkCode = async () => {
    setBusy(true);
    setCodeError(null);
    const refuse = (message: string) => {
      setCodeError({ code: state.setupCode, message });
    };
    try {
      const result = await setup.startSession(state.setupCode.trim());
      switch (result.kind) {
        case "ok":
          setState((s) => ({ ...s, codeVerified: true }));
          goTo(current + 1);
          return;
        case "invalid":
          refuse("That Setup Code is not right. Check the server log and enter it again.");
          break;
        case "replaced":
          refuse(
            "Too many wrong Setup Codes. The server has printed a new code in its log; enter that one.",
          );
          break;
        case "throttled":
          refuse(
            `Too many Setup Code attempts from this address. Wait ${formatWait(result.retryAfterSeconds)}, then try again.`,
          );
          break;
        case "alreadyComplete":
          refuse("This server has already been set up. Reload the page to sign in.");
          break;
      }
    } catch {
      refuse("Cannot reach the server to check the Setup Code. Try again.");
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
    setFromServer([]);
    try {
      const result = await setup.complete(buildCompleteRequest(state, prefs.theme));
      switch (result.kind) {
        case "ok":
          setState(withoutSecrets);
          setSignedIn({ kind: "user", user: result.user });
          focusNext.current = "heading";
          return;
        case "twoStep":
          setState(withoutSecrets);
          setSignedIn({ kind: "twoStep", pending: result.pending });
          focusNext.current = "heading";
          return;
        case "sessionExpired":
          setState((s) => ({ ...s, codeVerified: false }));
          setFinishError(
            "The setup session has ended. Go back to Welcome and enter the Setup Code again; your other choices are kept.",
          );
          break;
        case "alreadyComplete":
          setFinishError(
            "This server has already been set up, so nothing was saved. Reload the page to sign in.",
          );
          break;
        case "invalid": {
          const placed = serverProblems(state, result.fields);
          setFromServer(placed);
          setFinishError(
            placed.length > 0
              ? "The server did not accept some values. They are marked on the steps listed below."
              : `The server did not accept these settings${result.message ? `: ${result.message}` : "."}`,
          );
          // Open the first step with a field to fix, with that field focused.
          const first = placed.find((p) => p.field && p.step !== "review");
          if (first?.field) {
            setState((s) => expandFor([first.field ?? ""], s));
            goTo(stepIndex(first.step));
            focusNext.current = first.field;
            return;
          }
          break;
        }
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

  /** Editing a field the server refused hides the server's message for it. */
  const onFieldChange = (fieldId: string) => {
    if (fromServer.some((p) => p.field === fieldId))
      setFromServer((all) => all.filter((p) => p.field !== fieldId));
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

  // The Setup Code and the completion screen: in the sign-in frame (decision 7).
  if (signedIn || stepId === "welcome") {
    return (
      <SetupSplit
        contentRef={contentRef}
        onSubmit={signedIn ? undefined : next}
        onFieldChange={onFieldChange}
      >
        {signedIn ? (
          <CompleteStep
            state={state}
            host={host}
            twoStep={signedIn.kind === "twoStep"}
            onContinue={() => {
              if (signedIn.kind === "user") onContinue(signedIn.user);
              else onTwoStep(signedIn.pending);
            }}
          />
        ) : (
          <WelcomeStep
            {...stepProps}
            codeError={codeError?.code === state.setupCode ? codeError.message : null}
            theme={prefs.theme}
            onTheme={prefs.setTheme}
            chip={chip}
            busy={busy}
            resume={
              state.codeVerified && reached >= 2
                ? {
                    stepName: `Step ${String(reached + 1)} Of ${String(WEB_STEPS.length)} · ${WEB_STEPS[reached]?.name ?? ""}`,
                    onResume: () => {
                      goTo(reached);
                    },
                  }
                : undefined
            }
          />
        )}
      </SetupSplit>
    );
  }

  return (
    <SetupFrame
      heading="Server Setup"
      steps={steps}
      current={current}
      reached={reached}
      onGoTo={goTo}
      chip={chip}
      contentRef={contentRef}
      onSubmit={next}
      onFieldChange={onFieldChange}
      help={
        <section className="help-box" aria-labelledby="help-code-title">
          <h2 id="help-code-title">Where Is The Setup Code?</h2>
          It is printed in the server log each time WeMailIt starts until setup is finished. On the
          Docker host, run:
          <code>docker compose logs wemailit | grep "Setup Code"</code>
        </section>
      }
      footer={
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
      }
    >
      {stepId === "admin" ? (
        <AdminStep {...stepProps} />
      ) : stepId === "mail" ? (
        <MailServerStep {...stepProps} />
      ) : stepId === "methods" ? (
        <MethodsStep {...stepProps} />
      ) : (
        <ReviewStep
          state={state}
          problems={problems}
          serverProblems={fromServer}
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
