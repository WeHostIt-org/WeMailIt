import type { ReactNode } from "react";

import type { ThemePreference } from "../../preferences/preferences.ts";
import { SignInCard } from "../../signin/SignInCard.tsx";
import { SignInFramePreview } from "../../signin/SignInFrame.tsx";
import { Icon } from "../../ui/Icon.tsx";
import { languageLabel, THEME_LABELS } from "../languages.ts";
import { PanelHead } from "../PanelHead.tsx";
import {
  detectedServices,
  mailServerImap,
  normaliseHost,
  previewMethods,
  providerLabel,
  SECURITY_OPTIONS,
  stepIndex,
  WEB_STEPS,
  type Problem,
  type ServerProblem,
  type WebSetupState,
  type WebStepId,
} from "./model.ts";
import { PRESETS } from "./presets.ts";

/** The Review's Settings row: what Detect Settings found for the host entered. */
function settingsRow(found: string[] | null): ReactNode {
  if (found === null) return "Not detected, saved as entered";
  if (found.length === 0) return <Warn>Nothing detected, saved as entered</Warn>;
  return `Detected: ${found.join(", ")}`;
}

function Warn({ children }: { children: ReactNode }) {
  return (
    <span className="warn">
      <Icon name="alert" size="sm" />
      {children}
    </span>
  );
}

function Group({
  step,
  rows,
  onEdit,
}: {
  step: WebStepId;
  rows: [string, ReactNode][];
  onEdit: (step: WebStepId) => void;
}) {
  const index = stepIndex(step);
  const title = WEB_STEPS[index]?.name ?? "";
  return (
    <section className="review-group" aria-labelledby={`review-${step}`}>
      <header>
        <h2 id={`review-${step}`}>
          <span className="step-n">{index + 1}</span> {title}
        </h2>
        <button
          type="button"
          className="btn btn-ghost"
          aria-label={`Edit ${title}`}
          onClick={() => {
            onEdit(step);
          }}
        >
          Edit
        </button>
      </header>
      <dl className="review-kv">
        {rows.map(([key, value]) => (
          <div className="review-kv__row" key={key}>
            <dt>{key}</dt>
            <dd>{value}</dd>
          </div>
        ))}
      </dl>
    </section>
  );
}

const TWO_STEP_LABEL = {
  administrators_only: "Administrators Only",
  everyone: "Everyone",
  optional: "Optional For Everyone",
} as const;

interface ReviewStepProps {
  state: WebSetupState;
  problems: Problem[];
  /** Values the server refused at the last Finish Setup. */
  serverProblems: ServerProblem[];
  host: string;
  theme: ThemePreference;
  finishError: string | null;
  onEdit: (step: WebStepId) => void;
}

export function ReviewStep({
  state,
  problems,
  serverProblems,
  host,
  theme,
  finishError,
  onEdit,
}: ReviewStepProps) {
  const { admin, mail, local, mailbox, sso } = state;
  const passwordOk = admin.password.length >= 12 && admin.password === admin.confirm;
  const imap = mailServerImap(state);

  const privateNetworkRow: [string, ReactNode] = [
    "Private Network",
    mail.privateNetwork ? "Yes, private addresses allowed for this server" : "No",
  ];

  const mailRows: [string, ReactNode][] = mail.skipped
    ? [["Mail Server", "Skipped, add it later"]]
    : mail.kind === "mailcow"
      ? [
          [
            "Mailcow Host",
            normaliseHost(mail.mailcowHost) ? (
              <code>{normaliseHost(mail.mailcowHost)}</code>
            ) : (
              <Warn>Not entered</Warn>
            ),
          ],
          ["Settings", settingsRow(detectedServices(mail))],
          ["Mailcow API Key", mail.apiKey.trim() ? "Added" : "Not added, Quarantine is hidden"],
          privateNetworkRow,
        ]
      : [
          [
            "IMAP",
            mail.imapHost.trim() ? (
              <>
                <code>{normaliseHost(mail.imapHost)}</code> ·{" "}
                {SECURITY_OPTIONS.imap.find((o) => o.value === mail.imapSecurity)?.label}
              </>
            ) : (
              <Warn>Not entered</Warn>
            ),
          ],
          [
            "SMTP",
            mail.smtpHost.trim() ? (
              <>
                <code>{normaliseHost(mail.smtpHost)}</code> ·{" "}
                {SECURITY_OPTIONS.smtp.find((o) => o.value === mail.smtpSecurity)?.label}
              </>
            ) : (
              <Warn>Not entered</Warn>
            ),
          ],
          [
            "Sieve",
            mail.sieveHost.trim() ? <code>{normaliseHost(mail.sieveHost)}</code> : "Not set",
          ],
          [
            "CalDAV And CardDAV",
            mail.davUrl.trim() ? <code>{mail.davUrl.trim()}</code> : "Not set",
          ],
          privateNetworkRow,
        ];

  const mailboxHost =
    mailbox.hostMode === "same"
      ? (imap?.host ?? "Mail Server step (not set)")
      : normaliseHost(mailbox.otherHost)
        ? `${normaliseHost(mailbox.otherHost)} · ${SECURITY_OPTIONS.imap.find((o) => o.value === mailbox.otherSecurity)?.label ?? ""}`
        : "not entered";

  const methodRows: [string, ReactNode][] = [
    [
      "Local Accounts",
      local.on
        ? `On · ${local.selfRegistration ? "Self-registration allowed" : "Created by administrators only"} · Two-step: ${TWO_STEP_LABEL[local.twoStep]}`
        : "Off",
    ],
    [
      "Mailbox Login",
      mailbox.on ? (
        <>
          On · <code>{mailboxHost}</code> ·{" "}
          {mailbox.domains.length ? `Domains: ${mailbox.domains.join(", ")}` : "All domains"}
          {mailbox.autoAdd ? " · Mailbox added automatically" : ""} · Saved, not available yet
        </>
      ) : (
        "Off"
      ),
    ],
    [
      "Single Sign-On",
      sso.on
        ? sso.providers.map((p) => (
            <span className="review-line" key={p.key}>
              On · {providerLabel(p)} ({PRESETS[p.preset].label}) ·{" "}
              {p.newPeople === "create_automatically"
                ? "New people created automatically"
                : "Added by administrators only"}{" "}
              · Saved, not available yet
            </span>
          ))
        : "Off",
    ],
  ];

  return (
    <section className="panel wide" aria-labelledby="h-web-review">
      <PanelHead eyebrow="Step 5 Of 5" id="h-web-review" title="Review And Finish">
        Check your choices. Nothing has been saved yet; Finish Setup saves everything at once and
        turns off the Setup Code.
      </PanelHead>
      <div className="review-layout">
        <div>
          {finishError && (
            <div className="callout bad callout--spaced" role="alert">
              <Icon name="alert" />
              <div>
                <p>
                  <strong>Setup Was Not Saved.</strong> {finishError}
                </p>
                {serverProblems.length > 0 && (
                  <ul className="problem-list">
                    {serverProblems.map((p, i) => (
                      <li key={`${String(i)}-${p.message}`}>
                        {WEB_STEPS[stepIndex(p.step)]?.name}: {p.message}{" "}
                        {p.step !== "review" && (
                          <button
                            type="button"
                            className="link-btn"
                            aria-label={`Fix: ${p.message}`}
                            onClick={() => {
                              onEdit(p.step);
                            }}
                          >
                            Fix
                          </button>
                        )}
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            </div>
          )}
          {problems.length > 0 && (
            <div className="callout warn callout--spaced" id="review-problems">
              <Icon name="alert" />
              <div>
                <p>
                  <strong>
                    {problems.length} {problems.length === 1 ? "Thing Needs" : "Things Need"}{" "}
                    Attention
                  </strong>
                </p>
                <ul className="problem-list">
                  {problems.map((p) => (
                    <li key={p.message}>
                      {p.message}{" "}
                      <button
                        type="button"
                        className="link-btn"
                        aria-label={`Fix: ${p.message}`}
                        onClick={() => {
                          onEdit(p.step);
                        }}
                      >
                        Fix
                      </button>
                    </li>
                  ))}
                </ul>
                <p className="help">Finish Setup stays disabled until these are fixed.</p>
              </div>
            </div>
          )}
          <div className="review-groups">
            <Group
              step="welcome"
              onEdit={onEdit}
              rows={[
                [
                  "Setup Code",
                  state.codeVerified ? "Accepted by the server" : <Warn>Not entered</Warn>,
                ],
                ["Language", languageLabel(state.language)],
                ["Theme", THEME_LABELS[theme]],
              ]}
            />
            <Group
              step="admin"
              onEdit={onEdit}
              rows={[
                ["Name", admin.name.trim() || "—"],
                ["Email Address", admin.email.trim() || "—"],
                ["Password", passwordOk ? "Set" : <Warn>Not set</Warn>],
                [
                  "Two-Step Verification",
                  admin.twoStep ? "Asked at first sign-in" : "Not required",
                ],
                [
                  "Recovery Sign-In",
                  <>
                    Always available at <code>{host}/recovery</code>
                  </>,
                ],
              ]}
            />
            <Group step="mail" onEdit={onEdit} rows={mailRows} />
            <Group step="methods" onEdit={onEdit} rows={methodRows} />
          </div>
        </div>
        <aside className="preview-col" aria-labelledby="preview-title">
          <div className="preview-cap">
            <h2 id="preview-title">Sign-In Page Preview</h2>
            <span>Updates with your choices</span>
          </div>
          <SignInFramePreview>
            <SignInCard methods={previewMethods(state)} host={host} mode="preview" />
          </SignInFramePreview>
        </aside>
      </div>
    </section>
  );
}
