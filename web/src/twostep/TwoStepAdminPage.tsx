/**
 * Administration · Two-Step Verification (view 5 of
 * design/mockups/two-step-verification.html): the requirement, when a code is asked, trusted
 * browsers, and who has set it up, with Reset for someone who lost both app and codes.
 */

import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";

import { useClients } from "../api/clientsContext.ts";
import type {
  ResetTwoStepResult,
  SignsInWith,
  TwoStepAdmin,
  TwoStepPerson,
  TwoStepPolicy,
  TwoStepSettings,
} from "../api/types.ts";
import { Avatar } from "../ui/Avatar.tsx";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { usePasswordReset } from "../admin/usePasswordReset.tsx";
import { PasskeyAdminCard } from "./PasskeyAdminCard.tsx";
import { ErrorLine } from "./parts.tsx";
import { useProof } from "./useProof.tsx";
import { formatDay, formatWhen, NETWORK_ERROR } from "./text.ts";

interface TwoStepAdminPageProps {
  toast: (message: string) => void;
  /** "Account Security" on your own row. */
  onOpenSecurity: () => void;
  /**
   * Signed in with the recovery sign-in: Reset WeMailIt Password is not offered for an
   * administrator there (security review H1; the server refuses it too).
   */
  recovery?: boolean;
}

const SIGNS_IN_WITH: Record<SignsInWith, string> = {
  local_accounts: "WeMailIt Account",
  mailbox_login: "Mail Account",
  single_sign_on: "Single Sign-On",
};

const LEVELS: { value: TwoStepPolicy; label: string; help: string }[] = [
  {
    value: "administrators_only",
    label: "Administrators Only",
    help: "Administrators must use it; everyone else may turn it on.",
  },
  {
    value: "everyone",
    label: "Everyone",
    help: "Everyone who signs in with a password sets it up at their next sign-in.",
  },
  {
    value: "optional",
    label: "Optional",
    help: "Nobody is required, administrators included. People choose in Account Security.",
  },
];

function settingsOf(admin: TwoStepAdmin): TwoStepSettings {
  return {
    policy: admin.policy,
    askAfterMailboxLogin: admin.askAfterMailboxLogin,
    allowTrustedBrowsers: admin.allowTrustedBrowsers,
  };
}

function sameSettings(a: TwoStepSettings, b: TwoStepSettings): boolean {
  return (
    a.policy === b.policy &&
    a.askAfterMailboxLogin === b.askAfterMailboxLogin &&
    a.allowTrustedBrowsers === b.allowTrustedBrowsers
  );
}

/** Whether `settings` ask this person for a code at all. */
function asked(p: TwoStepPerson, s: TwoStepSettings): boolean {
  if (p.signsInWith === "mailbox_login") return s.askAfterMailboxLogin;
  if (p.signsInWith === "single_sign_on") return false;
  return true;
}

/** Whether `settings` require two-step verification of this person (the preview). */
function requiredBy(p: TwoStepPerson, s: TwoStepSettings): boolean {
  if (!asked(p, s)) return false;
  if (s.policy === "everyone") return true;
  return s.policy === "administrators_only" && p.role === "administrator";
}

function failureMessage(err: unknown): string {
  return err instanceof Error && err.message ? err.message : NETWORK_ERROR;
}

export function TwoStepAdminPage({
  toast,
  onOpenSecurity,
  recovery = false,
}: TwoStepAdminPageProps) {
  const { admin, account, passkeys } = useClients();
  const [saved, setSaved] = useState<TwoStepAdmin | null>(null);
  const [draft, setDraft] = useState<TwoStepSettings | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [resetting, setResetting] = useState<TwoStepPerson | null>(null);
  const [keyNames, setKeyNames] = useState<string[]>([]);
  const proof = useProof(account);
  // Reset WeMailIt Password (admin-password-reset D1): here too, because this is the one
  // Administration page the recovery sign-in can open.
  const passwordReset = usePasswordReset({
    run: proof.run,
    ready: proof.ready,
    proofOpen: proof.asking,
    toast,
    nowMs: Date.now,
    onChanged: () => undefined,
  });
  const titleRef = useRef<HTMLHeadingElement>(null);
  const peopleRef = useRef<HTMLHeadingElement>(null);
  const focusNext = useRef<"page" | "people" | null>("page");

  // Bumped to load the page again after a change.
  const [revision, setRevision] = useState(0);
  const reload = useCallback(() => {
    setRevision((n) => n + 1);
  }, []);

  useEffect(() => {
    let cancelled = false;
    admin.twoStep().then(
      (fresh) => {
        if (cancelled) return;
        setSaved(fresh);
        setDraft(settingsOf(fresh));
        setLoadError(null);
      },
      (err: unknown) => {
        if (!cancelled) setLoadError(failureMessage(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [admin, revision]);

  useLayoutEffect(() => {
    if (!saved && !loadError) return;
    const target = focusNext.current;
    focusNext.current = null;
    // A dialog opened before the page finished loading keeps the focus.
    if (document.activeElement?.closest('[aria-modal="true"]')) return;
    if (target === "page") titleRef.current?.focus();
    else if (target === "people") peopleRef.current?.focus();
  }, [saved, loadError]);

  const heading = (
    <>
      <p className="crumbs">Administration · Sign-In</p>
      <h1 className="page-title" tabIndex={-1} ref={titleRef}>
        Two-Step Verification
      </h1>
      <p className="lede">
        Who must use a second step after signing in, what counts as one, passkeys, and who has set
        it up.
      </p>
    </>
  );

  if (!saved || !draft)
    return (
      <>
        {heading}
        {loadError ? (
          <>
            <p className="signin-error" role="alert">
              <Icon name="alert" size="sm" />
              {loadError}
            </p>
            <div>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => {
                  setLoadError(null);
                  reload();
                }}
              >
                Try Again
              </button>
            </div>
          </>
        ) : (
          <p className="lede" role="status">
            Loading…
          </p>
        )}
      </>
    );

  const dirty = !sameSettings(draft, settingsOf(saved));
  const people = saved.people;
  const onCount = people.filter((p) => p.enabled).length;
  const pendingCount = people.filter((p) => !p.enabled && requiredBy(p, draft)).length;
  const change = (patch: Partial<TwoStepSettings>) => {
    setDraft({ ...draft, ...patch });
  };

  const save = async (next: TwoStepSettings = draft) => {
    setBusy(true);
    setActionError(null);
    try {
      const result = await proof.run("change the two-step verification requirement", () =>
        admin.saveTwoStep(next),
      );
      if (result?.kind === "ok") {
        setSaved(result.admin);
        setDraft(settingsOf(result.admin));
        focusNext.current = "page";
        toast(
          "Saved. People who now need two-step verification set it up at their next sign-in. Recorded in the audit log.",
        );
      }
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const startReset = async (person: TwoStepPerson) => {
    setActionError(null);
    try {
      const ok = await proof.ready(`reset two-step verification for ${person.name}`);
      if (!ok) return;
      // The dialog names the keys the reset removes (D20), on the recovery sign-in too
      // (it may read another person's keys since 2026-12-05).
      let names: string[] = [];
      if (person.passkeys > 0) {
        const keys = await passkeys.personKeys(person.id).catch(() => null);
        names = (keys ?? []).filter((k) => k.state !== "removed").map((k) => k.name);
      }
      setKeyNames(names);
      setResetting(person);
    } catch (err: unknown) {
      setActionError(failureMessage(err));
    }
  };

  return (
    <>
      {heading}
      {actionError && (
        <p className="signin-error" role="alert">
          <Icon name="alert" size="sm" />
          {actionError}
        </p>
      )}
      {saved.madeOptionalByUpdate && (
        <div className="mc-state two-step-update" role="status">
          <Icon name="alert" />
          <p>
            <strong>Two-Step Verification Is Now Optional.</strong> The update changed it from
            Administrators Only. Anyone who uses it keeps it.
          </p>
          <button
            type="button"
            className="btn btn-secondary"
            disabled={busy}
            onClick={() => {
              void save({ ...settingsOf(saved), policy: "administrators_only" });
            }}
          >
            Require It For Administrators
          </button>
        </div>
      )}
      <div className="page-sections">
        <section className="set-card" aria-labelledby="ad-req-h">
          <header className="set-head">
            <span className="set-icon on">
              <Icon name="shield" />
            </span>
            <div>
              <h2 className="set-title" id="ad-req-h">
                Requirement
              </h2>
              <p className="set-desc">
                The same choice as in First Time Setup. Changes apply at each person&rsquo;s next
                sign-in.
              </p>
            </div>
            <span />
          </header>
          <div className="set-body">
            <fieldset>
              <legend className="sub-head">Require Two-Step Verification</legend>
              <div className="radios">
                {LEVELS.map((l) => (
                  <div className="check" key={l.value}>
                    <input
                      type="radio"
                      name="ad-level"
                      id={`ad-${l.value}`}
                      value={l.value}
                      checked={draft.policy === l.value}
                      aria-describedby={`ad-${l.value}-h`}
                      onChange={() => {
                        change({ policy: l.value });
                      }}
                    />
                    <label htmlFor={`ad-${l.value}`}>{l.label}</label>
                    <p className="help" id={`ad-${l.value}-h`}>
                      {l.help}
                    </p>
                  </div>
                ))}
              </div>
            </fieldset>
            <fieldset>
              <legend className="sub-head">Ask For A Code After</legend>
              <div className="check">
                <input
                  type="checkbox"
                  id="ad-a-local"
                  checked
                  disabled
                  aria-describedby="ad-a-local-h"
                />
                <label htmlFor="ad-a-local">WeMailIt Password</label>
                <p className="help" id="ad-a-local-h">
                  Always, for everyone who has two-step verification on.
                </p>
              </div>
              <div className="check">
                <input
                  type="checkbox"
                  id="ad-a-mbox"
                  checked={draft.askAfterMailboxLogin}
                  aria-describedby="ad-a-mbox-h"
                  onChange={(e) => {
                    change({ askAfterMailboxLogin: e.target.checked });
                  }}
                />
                <label htmlFor="ad-a-mbox">Mailbox Password (Mailbox Login)</label>
                <p className="help" id="ad-a-mbox-h">
                  Recommended. Mailbox passwords are often saved in phones and other mail apps.
                </p>
              </div>
              <p className="help">
                Never after single sign-on: your sign-in provider asks for its own second step.
              </p>
            </fieldset>
            <fieldset>
              <legend className="sub-head">Browsers</legend>
              <div className="check">
                <input
                  type="checkbox"
                  id="ad-trust"
                  checked={draft.allowTrustedBrowsers}
                  aria-describedby="ad-trust-h"
                  onChange={(e) => {
                    change({ allowTrustedBrowsers: e.target.checked });
                  }}
                />
                <label htmlFor="ad-trust">Allow &ldquo;Trust This Browser For 30 Days&rdquo;</label>
                <p className="help" id="ad-trust-h">
                  People can skip the code on a browser they trust. Never offered on the recovery
                  sign-in.
                </p>
              </div>
            </fieldset>
          </div>
          <div className="set-foot">
            <p className="help" role="status">
              {dirty
                ? "Unsaved changes. The table below already shows their effect."
                : "No unsaved changes."}
            </p>
            <button
              type="button"
              className="btn btn-primary"
              disabled={!dirty || busy}
              onClick={() => {
                void save();
              }}
            >
              {busy ? "Saving…" : "Save Changes"}
            </button>
          </div>
        </section>

        <PasskeyAdminCard
          passkeys={passkeys}
          run={proof.run}
          proofOpen={proof.asking}
          toast={toast}
        />

        <section className="set-card" aria-labelledby="ad-ppl-h">
          <header className="set-head no-icon">
            <div>
              <h2 className="set-title" id="ad-ppl-h" tabIndex={-1} ref={peopleRef}>
                People
              </h2>
              <p className="set-desc">
                {onCount} of {people.length} {people.length === 1 ? "person uses" : "people use"}{" "}
                two-step verification
                {pendingCount > 0 &&
                  ` · ${String(pendingCount)} will set it up at their next sign-in`}
                .
              </p>
            </div>
            <span />
          </header>
          <div className="table-scroll">
            <table className="people">
              <thead>
                <tr>
                  <th scope="col">Person</th>
                  <th scope="col">Signs In With</th>
                  <th scope="col">Role</th>
                  <th scope="col">Two-Step Verification</th>
                  <th scope="col" className="act">
                    <span className="visually-hidden">Actions</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {people.map((p) => (
                  <tr key={p.id}>
                    <td>
                      <div className="person">
                        <Avatar name={p.name} color={1} size="sm" />
                        <span>
                          <b>
                            {p.name}
                            {p.you && <span className="tag tag-accent">You</span>}
                          </b>
                          <span className="pm">{p.email}</span>
                        </span>
                      </div>
                    </td>
                    <td>{SIGNS_IN_WITH[p.signsInWith]}</td>
                    <td>{p.role === "administrator" ? "Administrator" : "Member"}</td>
                    <td>
                      <StatusCell person={p} settings={draft} />
                    </td>
                    <td className="act">
                      {p.you ? (
                        <button type="button" className="link-btn" onClick={onOpenSecurity}>
                          Account Security
                        </button>
                      ) : (
                        <span className="row-acts">
                          {p.enabled && (
                            <button
                              type="button"
                              className="btn btn-secondary"
                              aria-label={`Reset Two-Step Verification For ${p.name}`}
                              onClick={() => {
                                void startReset(p);
                              }}
                            >
                              Reset Two-Step
                            </button>
                          )}
                          {p.signsInWith === "local_accounts" && (
                            <button
                              type="button"
                              className="btn btn-secondary"
                              data-password-reset={p.id}
                              aria-label={`Reset WeMailIt Password For ${p.name}`}
                              // Security review H1: never for an administrator from the
                              // recovery sign-in (the server refuses it too).
                              aria-disabled={(recovery && p.role === "administrator") || undefined}
                              aria-describedby={
                                recovery && p.role === "administrator"
                                  ? `${p.id}-pw-not-recovery`
                                  : undefined
                              }
                              onClick={() => {
                                if (recovery && p.role === "administrator") return;
                                setActionError(null);
                                void passwordReset
                                  .start({ id: p.id, name: p.name })
                                  .then((message) => {
                                    if (message) setActionError(message);
                                  })
                                  .catch((err: unknown) => {
                                    setActionError(failureMessage(err));
                                  });
                              }}
                            >
                              Reset WeMailIt Password
                            </button>
                          )}
                          {p.signsInWith === "local_accounts" &&
                            recovery &&
                            p.role === "administrator" && (
                              <span className="why" id={`${p.id}-pw-not-recovery`}>
                                Not from the recovery sign-in.
                              </span>
                            )}
                        </span>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      </div>

      {resetting && (
        <ResetDialog
          person={resetting}
          keyNames={keyNames}
          requiredAfter={requiredBy(resetting, settingsOf(saved))}
          reset={(reason) =>
            proof.run(`reset two-step verification for ${resetting.name}`, () =>
              admin.resetTwoStep(resetting.id, reason),
            )
          }
          onCancel={() => {
            setResetting(null);
          }}
          onDone={(message) => {
            setResetting(null);
            toast(message);
            focusNext.current = "people";
            reload();
          }}
        />
      )}
      {passwordReset.dialogs}
      {proof.dialog}
    </>
  );
}

function keyCount(n: number): string {
  return n === 1 ? "1 key" : `${String(n)} keys`;
}

function capitalFirst(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

function StatusCell({ person: p, settings }: { person: TwoStepPerson; settings: TwoStepSettings }) {
  const resetLine =
    p.resetAt !== null
      ? `Reset ${formatWhen(p.resetAt)}${p.resetBy ? ` by ${p.resetBy}` : ""}`
      : null;
  if (p.enabled)
    return (
      <>
        <span className="tag tag-on">
          <Icon name="check" size="sm" />
          On
        </span>
        {p.enabledAt !== null ? (
          <span className="sub">
            Since {formatDay(p.enabledAt)}
            {p.passkeys > 0 && ` · ${keyCount(p.passkeys)}`}
          </span>
        ) : (
          p.passkeys > 0 && <span className="sub">{capitalFirst(keyCount(p.passkeys))}</span>
        )}
      </>
    );
  if (requiredBy(p, settings))
    return (
      <>
        <span className="tag tag-warn">Set Up At Next Sign-In</span>
        <span className="sub">{resetLine ?? "Required, not set up yet"}</span>
      </>
    );
  if (p.signsInWith === "single_sign_on")
    return (
      <>
        <span className="tag">Not Asked</span>
        <span className="sub">Single sign-on handles it</span>
      </>
    );
  return (
    <>
      <span className="tag">Off</span>
      <span className="sub">{resetLine ?? "Optional for this person"}</span>
    </>
  );
}

interface ResetDialogProps {
  person: TwoStepPerson;
  /** The names of the person's keys, which the reset removes (D20). */
  keyNames: string[];
  requiredAfter: boolean;
  reset: (reason: string | null) => Promise<ResetTwoStepResult | null>;
  onCancel: () => void;
  onDone: (message: string) => void;
}

function ResetDialog({
  person,
  keyNames,
  requiredAfter,
  reset,
  onCancel,
  onDone,
}: ResetDialogProps) {
  const id = useId();
  const titleId = `${id}-title`;
  const [reason, setReason] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const first = person.name.split(" ")[0] ?? person.name;

  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await reset(reason.trim() || null);
      if (result === null) return;
      switch (result.kind) {
        case "ok":
          onDone(`Two-step verification reset for ${person.name}. Recorded in the audit log.`);
          return;
        case "self":
          setError("You cannot reset your own two-step verification here. Use Account Security.");
          break;
        case "notFound":
          setError("This person no longer exists. Reload the page.");
          break;
        case "confirmRequired":
          setError("Confirm it is you, then try again.");
          break;
      }
    } catch (err: unknown) {
      setError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const keys = person.passkeys;
  const items = [
    "Their authenticator app and recovery codes stop working now.",
    ...(keys > 0
      ? [
          `Removes their ${keys === 1 ? "passkey or security key" : `${String(keys)} passkeys and security keys`}${keyNames.length > 0 ? `: ${keyNames.join(", ")}` : ""}. A lost device is often where a passkey is kept.`,
        ]
      : []),
    "They are signed out everywhere, and their trusted browsers are forgotten.",
    requiredAfter
      ? "At their next sign-in they set up two-step verification again, before they can open mail."
      : "Two-step verification stays off until they turn it on again in Account Security.",
    "This is recorded in the audit log, with your name and the reason below.",
  ];

  return (
    <Modal titleId={titleId} role="alertdialog" onClose={onCancel}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Reset Two-Step Verification For {person.name}?
      </h2>
      <p className="dlg-text">
        Use this when {first} has lost their second step and their recovery codes. Check first that
        the request really comes from {first}, for example by calling them.
      </p>
      <ul className="dlg-list">
        {items.map((t) => (
          <li key={t}>
            <Icon name="chevronRight" size="sm" />
            <span>{t}</span>
          </li>
        ))}
      </ul>
      <div className="dlg-body">
        <div className="field">
          <label htmlFor={`${id}-reason`}>
            Reason <span className="opt">(Optional)</span>
          </label>
          <input
            className="input"
            id={`${id}-reason`}
            type="text"
            maxLength={200}
            placeholder="For example: lost phone, confirmed by phone call"
            aria-describedby={`${id}-reason-h`}
            value={reason}
            onChange={(e) => {
              setReason(e.target.value);
            }}
          />
          <p className="help" id={`${id}-reason-h`}>
            Kept in the audit log.
          </p>
        </div>
        <ErrorLine id={`${id}-err`} message={error} />
      </div>
      <div className="acts">
        <button type="button" className="btn btn-secondary" onClick={onCancel}>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-danger"
          disabled={busy}
          onClick={() => {
            void run();
          }}
        >
          Reset Two-Step Verification
        </button>
      </div>
    </Modal>
  );
}
