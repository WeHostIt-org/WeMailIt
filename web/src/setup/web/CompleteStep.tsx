import { GoLabel, StepLine } from "../../signin/SignInFrame.tsx";
import { Icon } from "../../ui/Icon.tsx";
import type { WebSetupState } from "./model.ts";

interface CompleteStepProps {
  state: WebSetupState;
  host: string;
  /** The administrator still has to set up or pass two-step verification. */
  twoStep?: boolean;
  onContinue: () => void;
}

/** Setup Is Complete, in the sign-in frame (SetupSplit): the server's goodbye. */
export function CompleteStep({ state, host, twoStep = false, onContinue }: CompleteStepProps) {
  return (
    <section className="setup-complete" aria-labelledby="h-web-complete">
      <div className="done-mark">
        <Icon name="check" size="lg" />
      </div>
      <StepLine>All Steps Done</StepLine>
      <h1 className="signin-title" id="h-web-complete" tabIndex={-1}>
        Setup Is Complete
      </h1>
      <p className="signin-lead">
        {twoStep ? (
          <>
            WeMailIt is ready at <code>{host}</code>. Next you set up two-step verification for the
            administrator, then your mail opens. The Setup Code no longer works and this page will
            not be shown again.
          </>
        ) : (
          <>
            WeMailIt is ready at <code>{host}</code> and you are signed in as the administrator. The
            Setup Code no longer works and this page will not be shown again.
          </>
        )}
      </p>
      <ul className="next-list">
        <li>
          <Icon name="users" />
          <span>
            Share the sign-in address with the people who will use this server. Only Local Accounts
            sign-in works in this version; the other methods you chose are saved for later.
          </span>
        </li>
        <li>
          <Icon name="lock" />
          <span>
            Keep the recovery sign-in address <code>{host}/recovery</code> somewhere safe. It lets{" "}
            {state.admin.email.trim() || "the administrator"} sign in with the administrator
            password even if the other sign-in methods stop working.
          </span>
        </li>
      </ul>
      <button type="button" className="btn btn-primary btn-block signin-go" onClick={onContinue}>
        <GoLabel label="Open WeMailIt" />
      </button>
    </section>
  );
}
