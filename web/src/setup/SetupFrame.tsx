import { useRef, useState, type ReactNode, type RefObject, type SubmitEvent } from "react";

import { useMediaQuery } from "../layout/hooks.ts";
import { PHONE_QUERY } from "../layout/layout.ts";
import { Icon } from "../ui/Icon.tsx";
import { Sheet, SheetItem } from "../ui/Sheet.tsx";

export interface StepInfo {
  name: string;
  sub: string;
}

interface SetupFrameProps {
  /** "Server Setup" or "Get Started". */
  heading: string;
  steps: readonly StepInfo[];
  current: number;
  /** The furthest step reached; later steps are locked. */
  reached: number;
  /** All steps done and locked (web setup saved). */
  finished?: boolean;
  onGoTo: (index: number) => void;
  /** Right side of the top bar, for example "webmail.example.com · Version 0.1". */
  chip: string;
  help: ReactNode;
  footer: ReactNode;
  onSubmit: () => void;
  /** Called with the id of a form control whose value the person changed. */
  onFieldChange?: (fieldId: string) => void;
  contentRef: RefObject<HTMLDivElement | null>;
  children: ReactNode;
}

/**
 * The setup window from design/mockups/first-time-setup.html: top bar, step list with a
 * help box, the step content and the footer with Back and Continue. Content and footer
 * are one form, so Enter continues.
 */
export function SetupFrame({
  heading,
  steps,
  current,
  reached,
  finished = false,
  onGoTo,
  chip,
  help,
  footer,
  onSubmit,
  onFieldChange,
  contentRef,
  children,
}: SetupFrameProps) {
  const submit = (e: SubmitEvent) => {
    e.preventDefault();
    onSubmit();
  };
  // A phone: the step list becomes one line ("Step 2 Of 5 · Mail Server") with a Steps
  // button that opens the list as a sheet (design/mockups/phone-layout.html).
  const phone = useMediaQuery(PHONE_QUERY);
  const [stepsOpen, setStepsOpen] = useState(false);
  const stepsButton = useRef<HTMLButtonElement>(null);
  const shown = Math.min(current, steps.length - 1);
  const stateOf = (i: number) => ({
    isCurrent: !finished && i === current,
    done: finished || (i !== current && i <= reached),
    locked: finished || i > reached,
  });

  return (
    <div className="setup-window">
      <header className="setup-topbar">
        <span className="setup-brand">
          <Icon name="logo" size="lg" />
          <span className="setup-brand__name">WeMailIt</span>
        </span>
        <span className="setup-topbar__sep" aria-hidden="true" />
        <span className="setup-topbar__title">First Time Setup</span>
        <span className="setup-topbar__spacer" />
        <span className="server-chip">
          <Icon name="server" size="sm" />
          <span>{chip}</span>
        </span>
      </header>

      {phone && (
        <div className="setup-stepline">
          <span className="setup-stepline__text" role="status">
            {finished
              ? "All Steps Done"
              : `Step ${String(shown + 1)} Of ${String(steps.length)} · ${steps[shown]?.name ?? ""}`}
          </span>
          <button
            ref={stepsButton}
            type="button"
            className="btn btn-ghost btn-sm"
            aria-haspopup="dialog"
            aria-expanded={stepsOpen}
            onClick={() => {
              setStepsOpen(true);
            }}
          >
            Steps
          </button>
          <progress
            className="setup-stepline__bar"
            max={steps.length}
            value={finished ? steps.length : shown + 1}
            aria-hidden="true"
          />
        </div>
      )}
      {phone && stepsOpen && (
        <Sheet
          title={heading}
          closeButton
          returnFocusTo={stepsButton}
          onClose={() => {
            setStepsOpen(false);
          }}
        >
          {steps.map((step, i) => {
            const { isCurrent, done, locked } = stateOf(i);
            return (
              <SheetItem
                key={step.name}
                icon={done ? "check" : locked ? "lock" : "chevronRight"}
                label={`${String(i + 1)}. ${step.name}`}
                hint={isCurrent ? "Current" : step.sub}
                disabled={locked}
                onClick={() => {
                  setStepsOpen(false);
                  onGoTo(i);
                }}
              />
            );
          })}
        </Sheet>
      )}

      <aside className="steps-pane">
        <nav className="steps" aria-label="Setup Steps">
          <h2 className="steps-heading">{heading}</h2>
          <ol>
            {steps.map((step, i) => {
              const isCurrent = !finished && i === current;
              const done = finished || (i !== current && i <= reached);
              const locked = finished || i > reached;
              return (
                <li key={step.name}>
                  <button
                    type="button"
                    className="step-btn"
                    data-state={isCurrent ? "current" : done ? "done" : "todo"}
                    {...(isCurrent ? { "aria-current": "step" as const } : {})}
                    disabled={locked}
                    onClick={() => {
                      onGoTo(i);
                    }}
                  >
                    <span className="step-num">
                      {done ? <Icon name="check" size="sm" label="Done:" /> : String(i + 1)}
                    </span>
                    <span className="step-name">{step.name}</span>
                    <span className="step-sub">{step.sub}</span>
                  </button>
                </li>
              );
            })}
          </ol>
        </nav>
        <div className="steps-spacer" />
        {help}
      </aside>

      <main className="setup-main" id="main">
        <form
          className="setup-form"
          method="post"
          noValidate
          onSubmit={submit}
          onChange={(e) => {
            const target = e.target as Element;
            if (target.id) onFieldChange?.(target.id);
          }}
        >
          <div className="setup-content" ref={contentRef}>
            {children}
          </div>
          {footer}
        </form>
      </main>
    </div>
  );
}

interface FooterProps {
  index: number;
  total: number;
  name: string;
  onBack: () => void;
  onSkip?: (() => void) | undefined;
  nextLabel: string;
  last: boolean;
  /** Finish Setup while problems remain; `nextDescribedBy` says why. */
  nextDisabled?: boolean;
  nextDescribedBy?: string | undefined;
  busy?: boolean;
  /** Skip This Step cannot be used now; `skipDescribedBy` says why. */
  skipDisabled?: boolean;
  skipDescribedBy?: string | undefined;
}

export function WizardFooter({
  index,
  total,
  name,
  onBack,
  onSkip,
  nextLabel,
  last,
  nextDisabled = false,
  nextDescribedBy,
  busy = false,
  skipDisabled = false,
  skipDescribedBy,
}: FooterProps) {
  return (
    <footer className="wizard-foot">
      <button type="button" className="btn btn-secondary" disabled={index === 0} onClick={onBack}>
        <Icon name="chevronLeft" size="sm" />
        Back
      </button>
      <span className="wizard-foot__meta">
        Step {index + 1} Of {total} · {name}
      </span>
      <span className="wizard-foot__spacer" />
      {onSkip && (
        <button
          type="button"
          className="btn btn-ghost"
          disabled={skipDisabled}
          {...(skipDescribedBy ? { "aria-describedby": skipDescribedBy } : {})}
          onClick={onSkip}
        >
          Skip This Step
        </button>
      )}
      <button
        type="submit"
        className="btn btn-primary"
        disabled={nextDisabled || busy}
        {...(nextDescribedBy ? { "aria-describedby": nextDescribedBy } : {})}
      >
        {busy ? `${nextLabel}…` : nextLabel}
        {!last && <Icon name="chevronRight" size="sm" />}
      </button>
    </footer>
  );
}
