import { describedBy } from "../aria.ts";
import { FieldError, SecretInput } from "../controls.tsx";
import { PanelHead } from "../PanelHead.tsx";
import { FIELD, MIN_PASSWORD, passwordStrength } from "./model.ts";
import type { StepProps } from "./stepProps.ts";

const STRENGTH = ["Not Entered", "Too Weak", "Fair", "Strong"] as const;

export function AdminStep({ state, update, errors }: StepProps) {
  const { admin } = state;
  const level = passwordStrength(admin.password);
  const strength =
    `Strength: ${STRENGTH[level]}` +
    (level === 1 && admin.password.length < MIN_PASSWORD
      ? ` (${String(admin.password.length)} Of 12 Characters)`
      : "");
  // A mismatch shows while typing, like the mockup; other errors after Continue.
  const confirmError =
    errors[FIELD.adminConfirm] ??
    (admin.confirm && admin.confirm !== admin.password ? "The passwords do not match." : undefined);

  const set = (patch: Partial<typeof admin>) => {
    update((s) => ({ ...s, admin: { ...s.admin, ...patch } }));
  };

  return (
    <section className="panel" aria-labelledby="h-web-admin">
      <PanelHead eyebrow="Step 2 Of 5" id="h-web-admin" title="Create The Administrator">
        This local account manages the server: people, sign-in methods and mail settings. It always
        signs in with its own password, so it is your way back in if single sign-on or the mail
        server is unavailable.
      </PanelHead>
      <div className="setup-card">
        <div className="fields two">
          <div className="field">
            <label htmlFor={FIELD.adminName}>Full Name</label>
            <input
              className="input"
              id={FIELD.adminName}
              type="text"
              autoComplete="name"
              value={admin.name}
              aria-invalid={Boolean(errors[FIELD.adminName])}
              aria-describedby={describedBy(errors[FIELD.adminName] && "admin-name-err")}
              onChange={(e) => {
                set({ name: e.target.value });
              }}
            />
            <FieldError id="admin-name-err" message={errors[FIELD.adminName]} />
          </div>
          <div className="field">
            <label htmlFor={FIELD.adminEmail}>Email Address</label>
            <input
              className="input"
              id={FIELD.adminEmail}
              type="email"
              autoComplete="username"
              spellCheck={false}
              value={admin.email}
              aria-invalid={Boolean(errors[FIELD.adminEmail])}
              aria-describedby={describedBy(
                errors[FIELD.adminEmail] && "admin-email-err",
                "admin-email-help",
              )}
              onChange={(e) => {
                set({ email: e.target.value });
              }}
            />
            <FieldError id="admin-email-err" message={errors[FIELD.adminEmail]} />
            <p className="help" id="admin-email-help">
              Used to sign in and for security notices. It does not need to be a mailbox on this
              server.
            </p>
          </div>
          <div className="field">
            <label htmlFor={FIELD.adminPassword}>Password</label>
            <SecretInput
              id={FIELD.adminPassword}
              label="Password"
              autoComplete="new-password"
              value={admin.password}
              invalid={Boolean(errors[FIELD.adminPassword])}
              describedBy={describedBy(
                errors[FIELD.adminPassword] && "admin-password-err",
                "admin-password-strength",
                "admin-password-help",
              )}
              onChange={(password) => {
                set({ password });
              }}
            />
            <div className="strength" id="admin-password-strength" data-level={level}>
              <span className="bar" aria-hidden="true">
                <span />
              </span>
              <span className="txt" aria-live="polite">
                {strength}
              </span>
            </div>
            <FieldError id="admin-password-err" message={errors[FIELD.adminPassword]} />
            <p className="help" id="admin-password-help">
              12 to 256 characters, and not the email address. A phrase of four or more unrelated
              words is strong and easy to remember.
            </p>
          </div>
          <div className="field">
            <label htmlFor={FIELD.adminConfirm}>Confirm Password</label>
            <SecretInput
              id={FIELD.adminConfirm}
              label="Confirm Password"
              autoComplete="new-password"
              value={admin.confirm}
              invalid={Boolean(confirmError)}
              describedBy={describedBy(confirmError && "admin-confirm-err")}
              onChange={(confirm) => {
                set({ confirm });
              }}
            />
            <FieldError id="admin-confirm-err" message={confirmError} />
          </div>
        </div>
        <div className="card-foot">
          <div className="check">
            <input
              type="checkbox"
              id="admin-totp"
              checked={admin.twoStep}
              aria-describedby="admin-totp-help"
              onChange={(e) => {
                set({ twoStep: e.target.checked });
              }}
            />
            <label htmlFor="admin-totp">Set Up Two-Step Verification At First Sign-In</label>
            <p className="help" id="admin-totp-help">
              Asks for an authenticator app code or a security key after the password. Strongly
              recommended for the administrator. Your choice is saved now; two-step verification is
              not available yet in this version.
            </p>
          </div>
        </div>
      </div>
    </section>
  );
}
