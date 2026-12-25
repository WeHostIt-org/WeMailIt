/**
 * Administration · Single Sign-On · Change Provider (design/mockups/single-sign-on-provider.html,
 * views 2 to 4): the form for one provider, the warning when saving removes links, and
 * Remove Provider.
 *
 * What saving will do (the notes under Issuer, Client ID and Email Claim, and the line by
 * Save) comes from the server's dry run (`POST …/check`), not from guesses here. Field
 * errors come from the server; only two are checked here, because the server cannot see
 * them: an open, empty secret field and an empty email claim. The client secret is never
 * read back; it is sent only when the administrator replaces it.
 */

import { useEffect, useId, useState, type SubmitEvent, type ReactNode } from "react";

import { useClients } from "../api/clientsContext.ts";
import type {
  ChangeProviderResult,
  FieldProblem,
  MailAccess,
  NewPeoplePolicy,
  ProviderChange,
  ProviderChangeEffects,
  RemoveProviderResult,
  SingleSignOnAdmin,
  SsoMailcow,
  SsoProviderPeople,
  SsoProviderType,
} from "../api/types.ts";
import { PRESETS, PRESET_ORDER } from "../setup/web/presets.ts";
import { Avatar } from "../ui/Avatar.tsx";
import { useLayoutFocusRequest } from "../ui/focusRequest.ts";
import { Icon } from "../ui/Icon.tsx";
import { Modal } from "../ui/Modal.tsx";
import { ErrorLine } from "../twostep/parts.tsx";
import {
  cancelledCount,
  cancelledPhrase,
  capitalise,
  count,
  failureMessage,
  names,
} from "./ssoText.ts";

/** How long typing pauses before the dry run asks the server. */
const CHECK_DELAY_MS = 250;

export type ProofRun = <T>(action: string, fn: () => Promise<T>) => Promise<T | null>;

interface Values {
  type: SsoProviderType;
  buttonName: string;
  issuer: string;
  clientId: string;
  scopes: string;
  emailClaim: string;
  adminGroup: string;
  usersGroup: string;
  newPeople: NewPeoplePolicy;
  requireVerifiedEmail: boolean;
  privateNetwork: boolean;
  mailAccess: MailAccess;
  allowAdministrators: boolean;
}

const FIELD_ORDER = [
  "buttonName",
  "clientId",
  "issuer",
  "clientSecret",
  "scopes",
  "emailClaim",
  "usersGroup",
  "adminGroup",
] as const;
type FieldKey = (typeof FIELD_ORDER)[number];

interface Errors {
  fields: Partial<Record<FieldKey, string>>;
  /** Problems with no field on this form (for example the server's sign-in settings). */
  other: string[];
}

const NO_ERRORS: Errors = { fields: {}, other: [] };

function isFieldKey(field: string): field is FieldKey {
  return (FIELD_ORDER as readonly string[]).includes(field);
}

function fromProblems(problems: FieldProblem[]): Errors {
  const out: Errors = { fields: {}, other: [] };
  for (const p of problems) {
    if (isFieldKey(p.field)) out.fields[p.field] ??= p.message;
    else out.other.push(p.message);
  }
  return out;
}

function initialValues(p: SsoProviderPeople, allowAdministrators: boolean): Values {
  return {
    type: p.type,
    buttonName: p.buttonName,
    issuer: p.type === "google" ? "" : p.issuer,
    clientId: p.clientId,
    scopes: p.scopes.join(" "),
    emailClaim: p.emailClaim,
    adminGroup: p.adminGroup ?? "",
    usersGroup: p.usersGroup ?? "",
    newPeople: p.newPeople,
    requireVerifiedEmail: p.requireVerifiedEmail,
    privateNetwork: p.privateNetwork,
    mailAccess: p.mailAccess,
    allowAdministrators,
  };
}

function toChange(v: Values): ProviderChange {
  return {
    // The other choices do not use it: the stored one stays.
    ...(v.newPeople === "group_members" ? { usersGroup: v.usersGroup.trim() } : {}),
    type: v.type,
    buttonName: v.buttonName.trim(),
    issuer: v.type === "google" ? null : v.issuer.trim(),
    clientId: v.clientId.trim(),
    scopes: v.scopes.split(/\s+/).filter(Boolean),
    emailClaim: v.emailClaim.trim(),
    adminGroup: v.adminGroup.trim(),
    newPeople: v.newPeople,
    requireVerifiedEmail: v.requireVerifiedEmail,
    privateNetwork: v.privateNetwork,
    mailAccess: v.mailAccess,
    allowAdministrators: v.allowAdministrators,
  };
}

/** Whether a change touches who can get in (and not only where WeMailIt connects). */
function whoChanged(v: Values, start: Values): boolean {
  return (
    v.emailClaim.trim() !== start.emailClaim ||
    v.adminGroup.trim() !== start.adminGroup ||
    v.newPeople !== start.newPeople ||
    (v.newPeople === "group_members" && v.usersGroup.trim() !== start.usersGroup) ||
    v.requireVerifiedEmail !== start.requireVerifiedEmail ||
    v.allowAdministrators !== start.allowAdministrators ||
    v.issuer.trim() !== start.issuer ||
    v.type !== start.type ||
    v.clientId.trim() !== start.clientId
  );
}

function Note({ warn, strong, rest }: { warn?: boolean; strong: string; rest?: string }) {
  return (
    <div className={warn ? "callout warn" : "callout"}>
      <Icon name={warn ? "alert" : "info"} size="sm" />
      <div>
        <p>
          <strong>{strong}</strong>
          {rest ? ` ${rest}` : ""}
        </p>
      </div>
    </div>
  );
}

type CancelSpot = "issuer" | "clientId" | "emailClaim" | "newPeople";

/** Which field the "saving cancels …" note belongs under. */
function cancelSpot(e: ProviderChangeEffects): CancelSpot | null {
  if (e.relinksCancelled.length + e.invitationsCancelled.length === 0) return null;
  if (e.emailClaimChanged) return "emailClaim";
  if (e.issuerChanged || e.issuerSpellingOnly) return "issuer";
  if (e.clientIdChanged) return "clientId";
  return "newPeople";
}

const CANCEL_LEAD: Record<CancelSpot, string> = {
  issuer: "Changing the issuer",
  clientId: "Changing the client id",
  emailClaim: "Changing the email claim",
  newPeople: "Changing who gets in",
};

function CancelNote({ effects, spot }: { effects: ProviderChangeEffects; spot: CancelSpot }) {
  if (cancelSpot(effects) !== spot) return null;
  const relinks = effects.relinksCancelled;
  const invites = effects.invitationsCancelled;
  return (
    <Note
      warn
      strong={`${CANCEL_LEAD[spot]} cancels ${cancelledCount(relinks.length, invites.length)}.`}
      rest={`${names([...relinks, ...invites])} would need to be allowed or added again.`}
    />
  );
}

interface TextFieldProps {
  id: string;
  label: string;
  optional?: boolean;
  value: string;
  onChange: (value: string) => void;
  error?: string | undefined;
  help?: ReactNode;
  /** A live region under the field for what saving will do. */
  note?: ReactNode;
  mono?: boolean;
  type?: "text" | "url";
  readOnly?: boolean;
}

function TextField({
  id,
  label,
  optional = false,
  value,
  onChange,
  error,
  help,
  note,
  mono = false,
  type = "text",
  readOnly = false,
}: TextFieldProps) {
  const hid = help ? `${id}-h` : "";
  const eid = error ? `${id}-err` : "";
  const nid = note === undefined ? "" : `${id}-note`;
  const describedBy = [hid, eid, nid].filter(Boolean).join(" ");
  return (
    <div className="field">
      <label htmlFor={id}>
        {label}
        {optional && <span className="faint"> (Optional)</span>}
      </label>
      <input
        className={mono ? "input mono" : "input"}
        id={id}
        type={type}
        value={value}
        readOnly={readOnly}
        spellCheck={false}
        autoComplete="off"
        aria-invalid={Boolean(error)}
        aria-describedby={describedBy || undefined}
        onChange={(e) => {
          onChange(e.target.value);
        }}
      />
      <ErrorLine id={`${id}-err`} message={error} />
      {help && (
        <p className="help" id={hid}>
          {help}
        </p>
      )}
      {note !== undefined && (
        <div className="field-note" id={nid} aria-live="polite">
          {note}
        </div>
      )}
    </div>
  );
}

const MAIL_CHOICES: { access: MailAccess; label: string; help: string }[] = [
  {
    access: "ask",
    label: "Ask An Administrator",
    help: "WeMailIt finds the mailbox with the person's address. You connect it with one click in the People list.",
  },
  {
    access: "automatic",
    label: "Automatically",
    help: "The mailbox with the person's address is connected when they sign in. Works with Authentik's default settings.",
  },
  {
    access: "off",
    label: "Off",
    help: "People can sign in, but have no mail until they get it another way.",
  },
];

/** Mail (design/mockups/single-sign-on-mail.html, view 2). */
function MailCard({
  id,
  name,
  access,
  mailcow,
  verifiedOnly,
  turnsAutomatic,
  vouched,
  onAccess,
  onVouched,
  onOpenMailcow,
}: {
  id: string;
  name: string;
  access: MailAccess;
  mailcow: SsoMailcow;
  /** New people need an address the provider marks as verified. */
  verifiedOnly: boolean;
  turnsAutomatic: boolean;
  vouched: boolean;
  onAccess: (access: MailAccess) => void;
  onVouched: (vouched: boolean) => void;
  onOpenMailcow: () => void;
}) {
  const unavailable = mailcow === "not_mailcow" || mailcow === "read_only_key";
  return (
    <section className="set-card" aria-labelledby={`${id}-h`}>
      <header className="set-head">
        <span className="set-icon on">
          <Icon name="mail" />
        </span>
        <div>
          <h2 className="set-title" id={`${id}-h`}>
            Mail
          </h2>
          <p className="set-desc">
            How people who sign in with {name} get their mailbox. Nobody types a mailbox password.
          </p>
        </div>
      </header>
      <div className="set-body">
        {mailcow === "not_mailcow" && (
          <div className="callout">
            <Icon name="info" />
            <p>
              <strong>Only With Mailcow.</strong> The mail server is not a connected Mailcow, so
              people signing in with {name} cannot open mail without a mailbox password.
            </p>
          </div>
        )}
        {mailcow === "read_only_key" && (
          <div className="callout warn">
            <Icon name="alert" />
            <div>
              <p>
                <strong>Mailcow Is Connected With A Read-Only Key.</strong> WeMailIt needs a
                read-write key to make app passwords.
              </p>
              <p>
                <button type="button" className="btn btn-secondary" onClick={onOpenMailcow}>
                  <Icon name="server" size="sm" />
                  Open Mailcow Connection
                </button>
              </p>
            </div>
          </div>
        )}
        {mailcow === "changes_off" && (
          <div className="callout warn">
            <Icon name="alert" />
            <div>
              <p>
                <strong>Mailcow Changes Are Off.</strong> You can choose here, but nobody&rsquo;s
                mailbox is connected until changes are allowed. Those people sign in without mail.
              </p>
              <p>
                <button type="button" className="btn btn-secondary" onClick={onOpenMailcow}>
                  <Icon name="server" size="sm" />
                  Open Mailcow
                </button>
              </p>
            </div>
          </div>
        )}
        {verifiedOnly && access !== "off" && !unavailable && (
          <div className="callout warn">
            <Icon name="alert" />
            <p>
              <strong>New People May Not Be Able To Sign In With {name} Yet.</strong> Require A
              Verified Email Address is on under Who Gets In, and Authentik marks every address as
              not verified by default. Turn it off there, or new people never get as far as their
              mail.
            </p>
          </div>
        )}
        <fieldset className="field" disabled={unavailable}>
          <legend>Connect Mailboxes</legend>
          <div className="radios">
            {MAIL_CHOICES.map((c) => (
              <div className="check" key={c.access}>
                <input
                  type="radio"
                  name={id}
                  id={`${id}-${c.access}`}
                  checked={access === c.access}
                  aria-describedby={`${id}-${c.access}-h`}
                  onChange={() => {
                    onAccess(c.access);
                  }}
                />
                <label htmlFor={`${id}-${c.access}`}>{c.label}</label>
                <p className="help" id={`${id}-${c.access}-h`}>
                  {c.help}
                </p>
              </div>
            ))}
          </div>
        </fieldset>
        {access === "automatic" && !unavailable && (
          <div className="callout warn">
            <Icon name="alert" />
            <div>
              <p>
                <strong>Whoever Has The Address Gets The Mailbox.</strong> WeMailIt then trusts
                every address {name} sends, also when it is not marked as verified. Someone who can
                change their own email in {name} could open a colleague&rsquo;s mail.
              </p>
              <p>
                In Authentik, check under System, Settings, that <b>Allow users to change email</b>{" "}
                is off, and that nobody can choose their own address when signing up.
              </p>
            </div>
          </div>
        )}
        {turnsAutomatic && !unavailable && (
          <div className="check">
            <input
              type="checkbox"
              id={`${id}-vouch`}
              checked={vouched}
              onChange={(e) => {
                onVouched(e.target.checked);
              }}
            />
            <label htmlFor={`${id}-vouch`}>
              People cannot change or choose their own email address in {name}
            </label>
          </div>
        )}
        <p className="help">
          Changing this ends no connection that already exists. People who already signed up are
          included from their next sign-in.
        </p>
      </div>
    </section>
  );
}

interface ProviderFormProps {
  provider: SsoProviderPeople;
  allowAdministrators: boolean;
  /** Removing it turns single sign-on off. */
  onlyProvider: boolean;
  /** Whether WeMailIt can connect mailboxes in Mailcow now. */
  mailcow: SsoMailcow;
  /** Opens the Mailcow page. */
  onOpenMailcow: () => void;
  proof: ProofRun;
  onCancel: () => void;
  onSaved: (page: SingleSignOnAdmin, message: string) => void;
  onRemoved: (page: SingleSignOnAdmin, message: string) => void;
}

interface Warning {
  change: ProviderChange;
  effects: ProviderChangeEffects;
}

export function ProviderForm({
  provider,
  allowAdministrators,
  onlyProvider,
  mailcow,
  onOpenMailcow,
  proof,
  onCancel,
  onSaved,
  onRemoved,
}: ProviderFormProps) {
  const { admin } = useClients();
  const id = useId();
  const [start] = useState(() => initialValues(provider, allowAdministrators));
  const [v, setV] = useState<Values>(start);
  const [secretOpen, setSecretOpen] = useState(false);
  const [secret, setSecret] = useState("");
  const [shown, setShown] = useState(false);
  const [errors, setErrors] = useState<Errors>(NO_ERRORS);
  const [formError, setFormError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState("");
  const [checked, setChecked] = useState<{ key: string; effects: ProviderChangeEffects } | null>(
    null,
  );
  const [warning, setWarning] = useState<Warning | null>(null);
  const [removing, setRemoving] = useState(false);
  // Automatically was chosen here: "People cannot change their address" has to be ticked.
  const [vouched, setVouched] = useState(false);
  // An element id to focus after a render, kept until it is shown, enabled and focused;
  // the title when the form opens.
  const askFocus = useLayoutFocusRequest(`${id}-title`);

  const name = provider.buttonName;
  const redirect = provider.redirectUri ?? provider.redirectPath;
  const linked = provider.people.filter((p) => p.status === "linked");
  const change = toChange(v);
  const key = JSON.stringify(change);
  // The latest dry run; `exact` only when it is for the values on screen now.
  const effects = checked?.effects ?? null;
  const turnsAutomatic = v.mailAccess === "automatic" && start.mailAccess !== "automatic";
  const exact = checked?.key === key ? checked.effects : null;
  const preset = PRESETS[v.type];
  const fieldId = (k: FieldKey) =>
    k === "clientSecret" && !secretOpen ? `${id}-clientSecret-btn` : `${id}-${k}`;

  // The dry run: what saving these values would do. Never sends the secret.
  useEffect(() => {
    let cancelled = false;
    const timer = window.setTimeout(() => {
      admin.checkProvider(provider.id, JSON.parse(key) as ProviderChange).then(
        (result) => {
          if (!cancelled)
            setChecked(result.kind === "ok" ? { key, effects: result.effects } : null);
        },
        () => {
          if (!cancelled) setChecked(null);
        },
      );
    }, CHECK_DELAY_MS);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [admin, provider.id, key]);

  const set = <K extends keyof Values>(k: K, value: Values[K]) => {
    setV((old) => ({ ...old, [k]: value }));
  };

  const showErrors = (next: Errors) => {
    setErrors(next);
    const first = FIELD_ORDER.find((k) => next.fields[k]);
    askFocus(first ? fieldId(first) : `${id}-errsum`);
  };

  const savedMessage = (saved: string, removed: number, e: ProviderChangeEffects | null) => {
    const head =
      removed > 0
        ? `${saved} saved and ${count(removed, "link", "links")} removed.`
        : `${saved} saved.`;
    const phrase = e ? cancelledPhrase(e.relinksCancelled, e.invitationsCancelled) : "";
    const total = e ? e.relinksCancelled.length + e.invitationsCancelled.length : 0;
    const cancelled = phrase
      ? ` ${capitalise(phrase)} ${total === 1 ? "was" : "were"} cancelled.`
      : "";
    return `${head} Recorded in the audit log.${cancelled}`;
  };

  /** Handles a save answer; true when the form is done (saved or left). */
  const handle = async (
    result: ChangeProviderResult,
    sent: ProviderChange,
    known: ProviderChangeEffects | null,
  ): Promise<void> => {
    switch (result.kind) {
      case "ok":
        onSaved(
          result.page,
          savedMessage(sent.buttonName, 0, known) +
            (turnsAutomatic ? ` Mailboxes connect when people sign in with ${name}.` : ""),
        );
        return;
      case "invalid":
        showErrors(fromProblems(result.fields));
        return;
      case "notFound":
        setFormError("This provider no longer exists. Go back to Single Sign-On.");
        askFocus(`${id}-errsum`);
        return;
      case "stale":
        // Someone else saved this provider after the form opened: nothing was saved.
        setFormError(result.message);
        askFocus(`${id}-errsum`);
        return;
      case "linksAtRisk": {
        // The server says saving removes links: show who, from its dry run.
        const check = await admin.checkProvider(provider.id, sent);
        if (check.kind === "ok") setWarning({ change: sent, effects: check.effects });
        else if (check.kind === "invalid") showErrors(fromProblems(check.fields));
        else setFormError("This provider no longer exists. Go back to Single Sign-On.");
        return;
      }
      case "confirmRequired": {
        const again = await proof(
          turnsAutomatic && !whoChanged(v, start)
            ? `connect mailboxes automatically for everyone who signs in with ${name}`
            : `change who can sign in with ${name}`,
          () => admin.changeProvider(provider.id, sent),
        );
        if (again !== null) await handle(again, sent, known);
        return;
      }
    }
  };

  const submit = async (event: SubmitEvent) => {
    event.preventDefault();
    if (busy || (turnsAutomatic && !vouched)) return;
    setFormError(null);
    const local: Errors = { fields: {}, other: [] };
    if (secretOpen && !secret)
      local.fields.clientSecret = "Paste the new client secret, or choose Keep Current Secret.";
    if (!v.emailClaim.trim())
      local.fields.emailClaim = "Enter the claim that holds the email address, such as email.";
    if (Object.keys(local.fields).length > 0) {
      showErrors(local);
      return;
    }
    setErrors(NO_ERRORS);
    // `version`: the settings this form was opened with, so a change someone else saved
    // meanwhile is refused instead of overwritten.
    const base: ProviderChange = {
      ...change,
      ...(turnsAutomatic ? { mailAddressesTrusted: vouched } : {}),
      version: provider.version,
    };
    const sent: ProviderChange = secretOpen ? { ...base, clientSecret: secret } : base;
    setBusy(true);
    try {
      await handle(await admin.changeProvider(provider.id, sent), sent, exact);
    } catch (err: unknown) {
      setFormError(failureMessage(err));
      askFocus(`${id}-errsum`);
    } finally {
      setBusy(false);
    }
  };

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(redirect);
      setCopied("Copied.");
    } catch {
      setCopied("Cannot copy here. Select the address and copy it.");
    }
  };

  const errorCount = Object.keys(errors.fields).length + errors.other.length;

  let foot = "";
  if (effects) {
    if (effects.linksRemoved > 0)
      foot = `Saving removes ${count(effects.linksRemoved, "link", "links")}. You will see who before anything changes.`;
    else if (effects.confirmRequired)
      foot = whoChanged(v, start)
        ? "Saving asks Confirm It Is You, because you changed who can get in."
        : turnsAutomatic
          ? "Saving asks Confirm It Is You, because this opens mailboxes."
          : "Saving asks Confirm It Is You, because WeMailIt may then connect to a private address.";
  }

  let issuerNote: ReactNode = null;
  if (effects?.issuerChanged) {
    const n = effects.linksRemoved;
    if (n > 0)
      issuerNote = (
        <Note
          warn
          strong={`Changing the issuer removes all ${count(n, "link", "links")}.`}
          rest={`Those people cannot sign in until you allow them to re-link.${
            effects.clientSecretNeeded ? " A new issuer also needs the client secret again." : ""
          }`}
        />
      );
    else if (effects.clientSecretNeeded)
      issuerNote = <Note warn strong="A new issuer needs the client secret again." />;
  } else if (effects?.issuerSpellingOnly) {
    issuerNote = <p className="help">Only the &ldquo;/&rdquo; at the end changed. Links stay.</p>;
  }

  const claim = v.emailClaim.trim();
  const group = v.adminGroup.trim();
  const sid = `${id}-clientSecret`;

  return (
    <>
      <p className="crumbs">Administration · Sign-In · Single Sign-On</p>
      <h1 className="page-title" id={`${id}-title`} tabIndex={-1}>
        Change Provider
      </h1>
      <p className="lede">{name}. Nothing changes until you save.</p>
      <div className="admin-sso">
        <form
          className="page-sections"
          noValidate
          aria-labelledby={`${id}-title`}
          onSubmit={(e) => {
            void submit(e);
          }}
        >
          {(errorCount > 0 || formError) && (
            <div className="callout warn" role="alert" id={`${id}-errsum`} tabIndex={-1}>
              <Icon name="alert" />
              <div>
                {errorCount > 0 && (
                  <p>
                    <strong>
                      {errorCount === 1
                        ? "1 field needs attention."
                        : `${String(errorCount)} fields need attention.`}
                    </strong>{" "}
                    Nothing was saved.
                  </p>
                )}
                {errors.other.map((m) => (
                  <p key={m}>{m}</p>
                ))}
                {formError && <p>{formError}</p>}
              </div>
            </div>
          )}

          <section className="set-card" aria-labelledby={`${id}-c1`}>
            <header className="set-head">
              <span className="set-icon on">
                <Icon name="key" />
              </span>
              <div>
                <h2 className="set-title" id={`${id}-c1`}>
                  Connection
                </h2>
                <p className="set-desc">
                  Where WeMailIt finds {name}, and how it identifies itself there.
                </p>
              </div>
              <span className="head-act" />
            </header>
            <div className="form-body">
              <fieldset className="field">
                <legend>Provider Type</legend>
                <div className="pills">
                  {PRESET_ORDER.map((k) => (
                    <span className="pill" key={k}>
                      <input
                        type="radio"
                        name={`${id}-type`}
                        id={`${id}-type-${k}`}
                        value={k}
                        checked={v.type === k}
                        onChange={() => {
                          set("type", k);
                        }}
                      />
                      <label htmlFor={`${id}-type-${k}`}>{PRESETS[k].label}</label>
                    </span>
                  ))}
                </div>
                <p className="help">
                  Only changes the help on this page, except Google, which uses its own fixed
                  issuer. Your other settings stay as they are.
                </p>
              </fieldset>
              <div className="fields two">
                <TextField
                  id={`${id}-buttonName`}
                  label="Button Name"
                  value={v.buttonName}
                  onChange={(x) => {
                    set("buttonName", x);
                  }}
                  error={errors.fields.buttonName}
                  help="Shown as “Sign In With …” on the sign-in page. The redirect URI stays the same."
                />
                <TextField
                  id={`${id}-clientId`}
                  label="Client ID"
                  mono
                  value={v.clientId}
                  onChange={(x) => {
                    set("clientId", x);
                  }}
                  error={errors.fields.clientId}
                  note={
                    <>
                      {effects?.clientIdChanged && effects.linksRemoved > 0 && (
                        <Note
                          warn
                          strong={`Changing the client id removes all ${count(effects.linksRemoved, "link", "links")}.`}
                          rest="Those people cannot sign in until you allow them to re-link."
                        />
                      )}
                      {effects && <CancelNote effects={effects} spot="clientId" />}
                    </>
                  }
                />
              </div>
              <TextField
                id={`${id}-issuer`}
                label="Issuer Or Discovery URL"
                mono
                type="url"
                value={preset.fixedIssuer ?? v.issuer}
                readOnly={preset.fixedIssuer !== undefined}
                onChange={(x) => {
                  set("issuer", x);
                }}
                error={errors.fields.issuer}
                help={preset.help}
                note={
                  <>
                    {issuerNote}
                    {effects && <CancelNote effects={effects} spot="issuer" />}
                  </>
                }
              />
              {secretOpen ? (
                <div className="field">
                  <label htmlFor={sid}>New Client Secret</label>
                  <div className="with-btn">
                    <input
                      className="input mono"
                      id={sid}
                      type={shown ? "text" : "password"}
                      value={secret}
                      autoComplete="off"
                      spellCheck={false}
                      placeholder="Paste From Your Provider"
                      aria-invalid={Boolean(errors.fields.clientSecret)}
                      aria-describedby={
                        errors.fields.clientSecret ? `${sid}-h ${sid}-err` : `${sid}-h`
                      }
                      onChange={(e) => {
                        setSecret(e.target.value);
                      }}
                    />
                    <button
                      type="button"
                      className="reveal"
                      aria-label={`${shown ? "Hide" : "Show"} Client Secret`}
                      onClick={() => {
                        setShown((s) => !s);
                      }}
                    >
                      {shown ? "Hide" : "Show"}
                    </button>
                  </div>
                  <ErrorLine id={`${sid}-err`} message={errors.fields.clientSecret} />
                  <p className="help" id={`${sid}-h`}>
                    Replaces the stored secret when you save. Stored encrypted and never shown
                    again.{" "}
                    <button
                      type="button"
                      className="link-btn"
                      onClick={() => {
                        setSecretOpen(false);
                        setSecret("");
                        setShown(false);
                        setErrors((old) => {
                          const fields = { ...old.fields };
                          delete fields.clientSecret;
                          return { ...old, fields };
                        });
                        askFocus(`${sid}-btn`);
                      }}
                    >
                      Keep Current Secret
                    </button>
                  </p>
                </div>
              ) : (
                <div className="field">
                  <p className="label" id={`${sid}-l`}>
                    Client Secret
                  </p>
                  <div className="secret-row">
                    {provider.clientSecretSet ? (
                      <span className="tag tag-on">
                        <Icon name="check" size="sm" />
                        Set
                      </span>
                    ) : (
                      <span className="tag tag-warn">Not Set</span>
                    )}
                    <span className="help">Stored encrypted. Never shown.</span>
                    <button
                      type="button"
                      className="btn btn-secondary"
                      id={`${sid}-btn`}
                      aria-describedby={
                        errors.fields.clientSecret ? `${sid}-l ${sid}-err` : `${sid}-l`
                      }
                      onClick={() => {
                        setSecretOpen(true);
                        setSecret("");
                        askFocus(sid);
                      }}
                    >
                      Replace Secret
                    </button>
                  </div>
                  <ErrorLine id={`${sid}-err`} message={errors.fields.clientSecret} />
                </div>
              )}
              <div className="field">
                <label htmlFor={`${id}-redirect`}>Redirect URI</label>
                <div className="copy-row">
                  <input
                    className="input mono"
                    id={`${id}-redirect`}
                    type="text"
                    readOnly
                    value={redirect}
                    aria-describedby={`${id}-redirect-h`}
                  />
                  <button
                    type="button"
                    className="btn btn-secondary"
                    aria-label="Copy Redirect URI"
                    onClick={() => {
                      void copy();
                    }}
                  >
                    <Icon name="copy" size="sm" />
                    <span>Copy</span>
                  </button>
                </div>
                <p className="help" id={`${id}-redirect-h`} role="status">
                  {copied || "Registered at your provider. It never changes."}
                </p>
              </div>
              <TextField
                id={`${id}-scopes`}
                label="Scopes"
                mono
                value={v.scopes}
                onChange={(x) => {
                  set("scopes", x);
                }}
                error={errors.fields.scopes}
              />
              <div className="check">
                <input
                  type="checkbox"
                  id={`${id}-private`}
                  checked={v.privateNetwork}
                  aria-describedby={`${id}-private-h`}
                  onChange={(e) => {
                    set("privateNetwork", e.target.checked);
                  }}
                />
                <label htmlFor={`${id}-private`}>This Provider Is On A Private Network</label>
                <p className="help" id={`${id}-private-h`}>
                  Tick this when the provider is on the same private network as WeMailIt, such as an
                  Authentik on a 10.x or 192.168.x address. It lets WeMailIt connect to a private
                  address for this provider&rsquo;s own host only.
                </p>
              </div>
            </div>
          </section>

          <section className="set-card" aria-labelledby={`${id}-c2`}>
            <header className="set-head">
              <span className="set-icon on">
                <Icon name="users" />
              </span>
              <div>
                <h2 className="set-title" id={`${id}-c2`}>
                  Who Gets In
                </h2>
                <p className="set-desc">Who may sign in with {name}, and what they may do.</p>
              </div>
              <span className="head-act" />
            </header>
            <div className="form-body">
              <TextField
                id={`${id}-emailClaim`}
                label="Email Claim"
                mono
                value={v.emailClaim}
                onChange={(x) => {
                  set("emailClaim", x);
                }}
                error={errors.fields.emailClaim}
                help="The claim that holds the person’s email address."
                note={
                  <>
                    {claim && claim !== "email" && (
                      <Note
                        strong="The email claim must match too."
                        rest="With a claim other than email, the provider must also send the same address in a verified email claim, or the sign-in is refused. Microsoft Entra ID often does not."
                      />
                    )}
                    {effects && <CancelNote effects={effects} spot="emailClaim" />}
                  </>
                }
              />
              <fieldset className="field" aria-describedby={`${id}-who-note`}>
                <legend>Who Gets In</legend>
                <div className="radios">
                  <div className="check">
                    <input
                      type="radio"
                      name={`${id}-who`}
                      id={`${id}-who-auto`}
                      checked={v.newPeople === "create_automatically"}
                      aria-describedby={`${id}-who-auto-h`}
                      onChange={() => {
                        set("newPeople", "create_automatically");
                      }}
                    />
                    <label htmlFor={`${id}-who-auto`}>Create An Account Automatically</label>
                    <p className="help" id={`${id}-who-auto-h`}>
                      Anyone your provider lets in gets a WeMailIt account on first sign-in.
                    </p>
                  </div>
                  <div className="check">
                    <input
                      type="radio"
                      name={`${id}-who`}
                      id={`${id}-who-admin`}
                      checked={v.newPeople === "administrator_added_only"}
                      aria-describedby={`${id}-who-admin-h`}
                      onChange={() => {
                        set("newPeople", "administrator_added_only");
                      }}
                    />
                    <label htmlFor={`${id}-who-admin`}>
                      Only People An Administrator Has Added
                    </label>
                    <p className="help" id={`${id}-who-admin-h`}>
                      Others see &ldquo;Ask your administrator for access&rdquo;. Add people on the
                      Single Sign-On page.
                    </p>
                  </div>
                  <div className="check">
                    <input
                      type="radio"
                      name={`${id}-who`}
                      id={`${id}-who-group`}
                      checked={v.newPeople === "group_members"}
                      aria-describedby={`${id}-who-group-h`}
                      onChange={() => {
                        set("newPeople", "group_members");
                      }}
                    />
                    <label htmlFor={`${id}-who-group`}>Only People In A Group</label>
                    <p className="help" id={`${id}-who-group-h`}>
                      Your provider’s groups decide, at every sign-in, and a sign-in lasts one day
                      at most. New people in a group get an account by themselves; people in no
                      group cannot sign in.
                    </p>
                  </div>
                </div>
                {v.newPeople === "group_members" && (
                  <div className="sso-users-group">
                    <TextField
                      id={`${id}-usersGroup`}
                      label="Users Group"
                      mono
                      value={v.usersGroup}
                      onChange={(x) => {
                        set("usersGroup", x);
                      }}
                      error={errors.fields.usersGroup}
                      help="The group’s name, exactly as in your provider. People in it can use WeMailIt as a User. People in the Administrators Group do not need to be in it too."
                      note={
                        v.usersGroup.trim() ? (
                          <Note
                            warn
                            strong={`People In Neither Group Cannot Sign In With ${name} After You Save.`}
                            rest="That includes people who already have an account. Their account and mail stay."
                          />
                        ) : null
                      }
                    />
                  </div>
                )}
                <div className="field-note" id={`${id}-who-note`} aria-live="polite">
                  {effects && <CancelNote effects={effects} spot="newPeople" />}
                </div>
              </fieldset>
              <TextField
                id={`${id}-adminGroup`}
                label="Administrators Group"
                optional
                mono
                value={v.adminGroup}
                onChange={(x) => {
                  set("adminGroup", x);
                }}
                error={errors.fields.adminGroup}
                help="People in this group at your provider become administrators when they sign in, and stop being one at their next sign-in after they leave it. People with a WeMailIt password do not get the role."
                note={
                  start.adminGroup && group !== start.adminGroup ? (
                    <Note
                      warn
                      strong={`Everyone Who Is An Administrator Through “${start.adminGroup}” Loses That Role When You Save.`}
                      rest={
                        group
                          ? "People in the new group get it at their next sign-in."
                          : "With no group, single sign-on makes nobody an administrator."
                      }
                    />
                  ) : null
                }
              />
              <div className="check">
                <input
                  type="checkbox"
                  id={`${id}-verified`}
                  checked={v.requireVerifiedEmail}
                  aria-describedby={`${id}-verified-h ${id}-verified-note`}
                  onChange={(e) => {
                    set("requireVerifiedEmail", e.target.checked);
                  }}
                />
                <label htmlFor={`${id}-verified`}>Require A Verified Email Address</label>
                <p className="help" id={`${id}-verified-h`}>
                  Refuses new people when the provider does not mark their address as verified, so
                  nobody can sign up with someone else’s address. Linking your own account does not
                  need it.
                </p>
                <div className="field-note" id={`${id}-verified-note`} aria-live="polite">
                  {v.requireVerifiedEmail && v.type === "authentik" && (
                    <Note
                      strong="Authentik’s own settings verify nobody’s address."
                      rest="While this is on, new people cannot sign up unless you change its email mapping."
                    />
                  )}
                  {!v.requireVerifiedEmail && (
                    <Note
                      warn
                      strong="New people could then sign in with an address nobody checked."
                      rest="Re-link still needs a verified email."
                    />
                  )}
                </div>
              </div>
              <div className="check">
                <input
                  type="checkbox"
                  id={`${id}-admins`}
                  checked={v.allowAdministrators}
                  aria-describedby={`${id}-admins-h`}
                  onChange={(e) => {
                    set("allowAdministrators", e.target.checked);
                  }}
                />
                <label htmlFor={`${id}-admins`}>
                  Allow Administrators To Sign In With Single Sign-On
                </label>
                <p className="help" id={`${id}-admins-h`}>
                  A server setting, the same for every provider. Turning it off signs administrators
                  out of single sign-on.
                </p>
              </div>
            </div>
          </section>

          <MailCard
            id={`${id}-mail`}
            name={name}
            access={v.mailAccess}
            mailcow={mailcow}
            verifiedOnly={v.requireVerifiedEmail && v.newPeople === "create_automatically"}
            turnsAutomatic={turnsAutomatic}
            vouched={vouched}
            onAccess={(access) => {
              set("mailAccess", access);
            }}
            onVouched={setVouched}
            onOpenMailcow={onOpenMailcow}
          />

          <div className="form-foot">
            <button
              type="submit"
              className="btn btn-primary"
              disabled={busy || (turnsAutomatic && !vouched)}
            >
              <Icon name="check" size="sm" />
              Save
            </button>
            <button type="button" className="btn btn-secondary" onClick={onCancel}>
              Cancel
            </button>
            <p className="help" role="status">
              {foot}
            </p>
          </div>
        </form>

        <section className="set-card danger-card" aria-labelledby={`${id}-c3`}>
          <header className="set-head">
            <span className="set-icon bad">
              <Icon name="trash" />
            </span>
            <div>
              <h2 className="set-title" id={`${id}-c3`}>
                Remove Provider
              </h2>
              <p className="set-desc">
                Removes {name} and its {count(linked.length, "link", "links")}, and signs out
                everyone using it. Nobody is deleted.
              </p>
            </div>
            <span className="head-act">
              <button
                type="button"
                className="btn btn-danger"
                id={`${id}-remove`}
                onClick={() => {
                  setRemoving(true);
                }}
              >
                <Icon name="trash" size="sm" />
                Remove Provider
              </button>
            </span>
          </header>
        </section>
      </div>

      {warning && (
        <WarnDialog
          provider={provider}
          warning={warning}
          save={() =>
            proof("change the provider", () =>
              admin.changeProvider(provider.id, { ...warning.change, removeIdentityLinks: true }),
            )
          }
          onCancel={() => {
            setWarning(null);
          }}
          onInvalid={(problems) => {
            setWarning(null);
            showErrors(fromProblems(problems));
          }}
          onDone={(page) => {
            setWarning(null);
            onSaved(
              page,
              savedMessage(
                warning.change.buttonName,
                warning.effects.linksRemoved,
                warning.effects,
              ),
            );
          }}
        />
      )}
      {removing && (
        <RemoveProviderDialog
          provider={provider}
          onlyProvider={onlyProvider}
          remove={(agreed, expected) =>
            proof(`remove ${name}`, () => admin.removeProvider(provider.id, agreed, expected))
          }
          linkedNow={async () =>
            (await admin.singleSignOn()).providers
              .find((p) => p.id === provider.id)
              ?.people.filter((p) => p.status === "linked") ?? []
          }
          onCancel={() => {
            setRemoving(false);
          }}
          onDone={(page, n) => {
            setRemoving(false);
            onRemoved(
              page,
              `${name} removed.${
                n > 0 ? ` ${count(n, "link", "links")} removed and their sessions ended.` : ""
              } Nobody was deleted. Recorded in the audit log.${
                provider.yourSession
                  ? ` You are signed out, because you signed in with ${name}.`
                  : ""
              }`,
            );
          }}
        />
      )}
    </>
  );
}

function PeopleList({ people }: { people: { name: string; email: string }[] }) {
  return (
    <ul className="dlg-people two" aria-label="People Who Lose Their Link">
      {people.map((p) => (
        <li key={p.email}>
          <Avatar name={p.name} color={1} size="sm" />
          <span>
            <b>{p.name}</b>
            <br />
            <span className="pm">{p.email}</span>
          </span>
        </li>
      ))}
    </ul>
  );
}

function ListItems({ items }: { items: string[] }) {
  return (
    <ul className="dlg-list">
      {items.map((t) => (
        <li key={t}>
          <Icon name="chevronRight" size="sm" />
          <span>{t}</span>
        </li>
      ))}
    </ul>
  );
}

/** The approved "Changing The Issuer Removes 6 Links" warning, with the server's people. */
function WarnDialog({
  provider,
  warning,
  save,
  onCancel,
  onInvalid,
  onDone,
}: {
  provider: SsoProviderPeople;
  warning: Warning;
  save: () => Promise<ChangeProviderResult | null>;
  onCancel: () => void;
  onInvalid: (problems: FieldProblem[]) => void;
  onDone: (page: SingleSignOnAdmin) => void;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  const [ok, setOk] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { change, effects } = warning;
  const n = effects.linksRemoved;
  const name = provider.buttonName;
  const issuer = effects.issuerChanged;
  const client = effects.clientIdChanged;
  const field =
    issuer && client ? "The Issuer And Client ID" : client ? "The Client ID" : "The Issuer";
  const lead =
    issuer && client
      ? `A new issuer and client id remove every link to ${name}.`
      : client
        ? `A new client id removes every link to ${name}.`
        : `A new issuer removes every link to ${name}.`;
  const newIssuer = change.issuer ?? PRESETS.google.fixedIssuer ?? "";

  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await save();
      if (result === null) return;
      switch (result.kind) {
        case "ok":
          onDone(result.page);
          return;
        case "invalid":
          onInvalid(result.fields);
          return;
        case "notFound":
          setError("This provider no longer exists. Go back to Single Sign-On.");
          return;
        case "stale":
          setError(result.message);
          return;
        case "linksAtRisk":
        case "confirmRequired":
          setError("Something changed meanwhile. Cancel and save again.");
          return;
      }
    } catch (err: unknown) {
      setError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal titleId={titleId} onClose={onCancel} wide>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        Changing {field} Removes {count(n, "Link", "Links")}
      </h2>
      <p className="dlg-text">
        WeMailIt matches people by the issuer, client id and subject, never by email. {lead}
      </p>
      <dl className="change-kv">
        {issuer && (
          <>
            <dt>Issuer Now</dt>
            <dd className="mono">{provider.issuer}</dd>
            <dt>New Issuer</dt>
            <dd className="mono">{newIssuer}</dd>
          </>
        )}
        {client && (
          <>
            <dt>Client ID Now</dt>
            <dd className="mono">{provider.clientId}</dd>
            <dt>New Client ID</dt>
            <dd className="mono">{change.clientId}</dd>
          </>
        )}
      </dl>
      <p className="dlg-text">
        {n === 1
          ? "This person cannot sign in until you allow them to re-link:"
          : `These ${String(n)} people cannot sign in until you allow them to re-link:`}
      </p>
      <PeopleList people={effects.people} />
      <ListItems
        items={[
          "Everyone signed in with single sign-on is signed out.",
          "Nobody is deleted. Their mail, contacts and settings stay.",
          ...(cancelledPhrase(effects.relinksCancelled, effects.invitationsCancelled)
            ? [
                `${capitalise(cancelledPhrase(effects.relinksCancelled, effects.invitationsCancelled))} ${
                  effects.relinksCancelled.length + effects.invitationsCancelled.length === 1
                    ? "is"
                    : "are"
                } cancelled.`,
              ]
            : []),
          "This is recorded in the audit log.",
        ]}
      />
      <div className="dlg-body">
        <div className="check">
          <input
            type="checkbox"
            id={`${id}-ok`}
            checked={ok}
            onChange={(e) => {
              setOk(e.target.checked);
            }}
          />
          <label htmlFor={`${id}-ok`}>
            I Understand {count(n, "Person", "People")} Will Need To Be Linked Again
          </label>
        </div>
        <ErrorLine id={`${id}-err`} message={error} />
      </div>
      <div className="acts">
        <button type="button" className="btn btn-secondary" data-autofocus onClick={onCancel}>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-danger"
          disabled={!ok || busy}
          onClick={() => {
            void run();
          }}
        >
          Change Provider
        </button>
      </div>
    </Modal>
  );
}

/** Remove Provider: the real people from the page, then Confirm It Is You. */
/**
 * The approved Remove Provider dialog. It always asks the server first without agreeing to
 * remove links; when the server answers that links would go, the people linked now are
 * loaded and the removal goes ahead only for exactly the people the box was ticked for.
 */
function RemoveProviderDialog({
  provider,
  onlyProvider,
  remove,
  linkedNow,
  onCancel,
  onDone,
}: {
  provider: SsoProviderPeople;
  onlyProvider: boolean;
  /** `expectedLinkedPeople`: the ids of the people the box was ticked for. */
  remove: (
    removeIdentityLinks: boolean,
    expectedLinkedPeople?: string[],
  ) => Promise<RemoveProviderResult | null>;
  /** The people linked to this provider now, from the server. */
  linkedNow: () => Promise<{ id: string; name: string; email: string }[]>;
  onCancel: () => void;
  onDone: (page: SingleSignOnAdmin, linksRemoved: number) => void;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  const name = provider.buttonName;
  const [linked, setLinked] = useState<{ id: string; name: string; email: string }[]>(() =>
    provider.people.filter((p) => p.status === "linked"),
  );
  const n = linked.length;
  const relinks = provider.people.filter((p) => p.status === "relink_allowed").map((p) => p.name);
  const invites = provider.invitations.map((i) => i.name);
  const phrase = cancelledPhrase(relinks, invites);
  const [ok, setOk] = useState(n === 0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const run = async () => {
    setBusy(true);
    setError(null);
    // Someone else is linked now (or someone has gone): show who, untick the box.
    const changed = (now: { id: string; name: string; email: string }[]) => {
      setLinked(now);
      setOk(false);
      setError(
        `${now.length === 1 ? "1 person is" : `${String(now.length)} people are`} linked to ${name} now. Check who loses their link, then tick the box again.`,
      );
    };
    try {
      let result = await remove(false);
      if (result?.kind === "linksAtRisk") {
        // Links would go: only for exactly the people the box was ticked for.
        const now = await linkedNow();
        const same =
          ok && now.length === linked.length && now.every((p) => linked.some((l) => l.id === p.id));
        if (!same) {
          changed(now);
          return;
        }
        // The server compares these ids with who is linked inside the removal itself.
        result = await remove(
          true,
          linked.map((l) => l.id),
        );
      }
      if (result === null) return;
      switch (result.kind) {
        case "ok":
          onDone(result.page, n);
          return;
        case "linksAtRisk":
          changed(await linkedNow());
          return;
        case "refused":
          setError(result.message);
          return;
        case "notFound":
          setError("This provider no longer exists. Go back to Single Sign-On.");
          return;
        case "confirmRequired":
          setError("Confirm it is you, then try again.");
          return;
      }
    } catch (err: unknown) {
      setError(failureMessage(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal titleId={titleId} onClose={onCancel} wide={n > 0}>
      <h2 className="dlg-title" id={titleId} tabIndex={-1}>
        {n > 0 ? `Remove ${name} And Its ${count(n, "Link", "Links")}?` : `Remove ${name}?`}
      </h2>
      <p className="dlg-text">
        The Sign In With {name} button leaves the sign-in page.
        {n === 0
          ? " Nobody is linked to it."
          : n === 1
            ? " This person loses their link:"
            : ` These ${String(n)} people lose their link:`}
      </p>
      {n > 0 && <PeopleList people={linked} />}
      <ListItems
        items={[
          `Everyone signed in with ${name} is signed out.`,
          "Nobody is deleted. Their mail, contacts and settings stay.",
          ...(n > 0
            ? [
                `People created through ${name} have no other way to sign in yet, and cannot be re-linked to another provider.`,
              ]
            : []),
          ...(phrase
            ? [
                `${capitalise(phrase)} ${relinks.length + invites.length === 1 ? "is" : "are"} cancelled.`,
              ]
            : []),
          ...(onlyProvider
            ? ["Single sign-on is turned off, because this is the only provider."]
            : []),
          ...(provider.yourSession
            ? [`You are signed out too, because you signed in with ${name}.`]
            : []),
          "This is recorded in the audit log.",
        ]}
      />
      <div className="dlg-body">
        {n > 0 && (
          <div className="check">
            <input
              type="checkbox"
              id={`${id}-ok`}
              checked={ok}
              onChange={(e) => {
                setOk(e.target.checked);
              }}
            />
            <label htmlFor={`${id}-ok`}>
              I Understand {count(n, "Person", "People")} Will Lose Their Link
            </label>
          </div>
        )}
        <ErrorLine id={`${id}-err`} message={error} />
      </div>
      <div className="acts">
        <button type="button" className="btn btn-secondary" data-autofocus onClick={onCancel}>
          Cancel
        </button>
        <button
          type="button"
          className="btn btn-danger"
          disabled={!ok || busy}
          onClick={() => {
            void run();
          }}
        >
          <Icon name="trash" size="sm" />
          Remove Provider
        </button>
      </div>
    </Modal>
  );
}
