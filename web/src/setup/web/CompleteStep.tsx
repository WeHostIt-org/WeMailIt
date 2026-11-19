import { SignInCard } from "../../signin/SignInCard.tsx";
import { Icon } from "../../ui/Icon.tsx";
import { PanelHead } from "../PanelHead.tsx";
import { previewMethods, type WebSetupState } from "./model.ts";

interface CompleteStepProps {
  state: WebSetupState;
  host: string;
  onGoToSignIn: () => void;
}

export function CompleteStep({ state, host, onGoToSignIn }: CompleteStepProps) {
  return (
    <section className="panel wide" aria-labelledby="h-web-complete">
      <div className="done-layout">
        <div>
          <div className="done-mark">
            <Icon name="check" size="lg" />
          </div>
          <PanelHead id="h-web-complete" title="Setup Is Complete">
            WeMailIt is ready at <code>{host}</code>. The Setup Code no longer works and this page
            will not be shown again.
          </PanelHead>
          <ul className="next-list">
            <li>
              <Icon name="shieldCheck" />
              <span>
                Sign in as the administrator
                {state.admin.twoStep ? " and set up two-step verification" : ""}.
              </span>
            </li>
            <li>
              <Icon name="users" />
              <span>
                Invite people or share the sign-in address. Everything here can be changed in
                Administration → Sign-In.
              </span>
            </li>
            <li>
              <Icon name="lock" />
              <span>
                Keep the recovery address <code>{host}/recovery</code> somewhere safe.
              </span>
            </li>
          </ul>
          <div className="actions">
            <button type="button" className="btn btn-primary" onClick={onGoToSignIn}>
              Go To Sign-In
              <Icon name="chevronRight" size="sm" />
            </button>
          </div>
        </div>
        <aside aria-labelledby="preview-done-title">
          <div className="preview-cap">
            <h2 id="preview-done-title">Your Sign-In Page</h2>
          </div>
          <div className="preview-frame">
            <SignInCard methods={previewMethods(state)} host={host} mode="preview" />
          </div>
        </aside>
      </div>
    </section>
  );
}
