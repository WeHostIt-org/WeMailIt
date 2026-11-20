import { SignInCard } from "../../signin/SignInCard.tsx";
import { Icon } from "../../ui/Icon.tsx";
import { PanelHead } from "../PanelHead.tsx";
import { previewMethods, type WebSetupState } from "./model.ts";

interface CompleteStepProps {
  state: WebSetupState;
  host: string;
  /** The administrator still has to set up or pass two-step verification. */
  twoStep?: boolean;
  onContinue: () => void;
}

export function CompleteStep({ state, host, twoStep = false, onContinue }: CompleteStepProps) {
  return (
    <section className="panel wide" aria-labelledby="h-web-complete">
      <div className="done-layout">
        <div>
          <div className="done-mark">
            <Icon name="check" size="lg" />
          </div>
          <PanelHead id="h-web-complete" title="Setup Is Complete">
            {twoStep ? (
              <>
                WeMailIt is ready at <code>{host}</code>. Next you set up two-step verification for
                the administrator, then your mail opens. The Setup Code no longer works and this
                page will not be shown again.
              </>
            ) : (
              <>
                WeMailIt is ready at <code>{host}</code> and you are signed in as the administrator.
                The Setup Code no longer works and this page will not be shown again.
              </>
            )}
          </PanelHead>
          <ul className="next-list">
            <li>
              <Icon name="users" />
              <span>
                Share the sign-in address with the people who will use this server. Only Local
                Accounts sign-in works in this version; the other methods you chose are saved for
                later.
              </span>
            </li>
            <li>
              <Icon name="lock" />
              <span>
                Keep the recovery sign-in address <code>{host}/recovery</code> somewhere safe. It
                lets {state.admin.email.trim() || "the administrator"} sign in with the
                administrator password even if the other sign-in methods stop working.
              </span>
            </li>
          </ul>
          <div className="actions">
            <button type="button" className="btn btn-primary" onClick={onContinue}>
              Open WeMailIt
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
