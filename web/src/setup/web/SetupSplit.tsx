import type { ReactNode, RefObject, SubmitEvent } from "react";

import { SignInFrame } from "../../signin/SignInFrame.tsx";

interface SetupSplitProps {
  /** Holds the step: WebSetup moves focus to its heading and scrolls the frame up. */
  contentRef: RefObject<HTMLDivElement | null>;
  /** With it, the step is one form and Enter continues; without it, no form. */
  onSubmit?: (() => void) | undefined;
  /** Called with the id of a form control whose value the person changed. */
  onFieldChange?: ((fieldId: string) => void) | undefined;
  children: ReactNode;
}

/**
 * The first and the last step of web First Time Setup (the Setup Code, Setup Is
 * Complete) in the sign-in frame: the server's welcome and goodbye look like its sign-in
 * page (design/mockups/sign-in.html, decision 7). The steps in between keep the setup
 * window with its step list (SetupFrame).
 */
export function SetupSplit({ contentRef, onSubmit, onFieldChange, children }: SetupSplitProps) {
  const submit = (e: SubmitEvent) => {
    e.preventDefault();
    onSubmit?.();
  };
  return (
    <SignInFrame label="First Time Setup">
      <div className="setup-split" ref={contentRef}>
        {onSubmit ? (
          <form
            method="post"
            noValidate
            onSubmit={submit}
            onChange={(e) => {
              const target = e.target as Element;
              if (target.id) onFieldChange?.(target.id);
            }}
          >
            {children}
          </form>
        ) : (
          children
        )}
      </div>
    </SignInFrame>
  );
}
