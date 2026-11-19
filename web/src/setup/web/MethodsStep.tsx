import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";

import { Icon, type IconName } from "../../ui/Icon.tsx";
import { describedBy } from "../aria.ts";
import { FieldError, Switch } from "../controls.tsx";
import { PanelHead } from "../PanelHead.tsx";
import {
  FIELD,
  mailServerImap,
  methodsOn,
  newProvider,
  parseDomain,
  SECURITY_OPTIONS,
  type TwoStepRule,
  type WebSetupState,
} from "./model.ts";
import { ProviderCard } from "./ProviderCard.tsx";
import type { StepProps } from "./stepProps.ts";

type MethodId = "local" | "mailbox" | "sso";

interface MethodCardProps {
  id: MethodId;
  title: string;
  description: string;
  icon: IconName;
  on: boolean;
  expanded: boolean;
  showLastError: boolean;
  onToggle: (on: boolean) => void;
  onExpand: (expanded: boolean) => void;
  children: ReactNode;
}

function MethodCard({
  id,
  title,
  description,
  icon,
  on,
  expanded,
  showLastError,
  onToggle,
  onExpand,
  children,
}: MethodCardProps) {
  const titleId = `method-${id}-title`;
  const descId = `method-${id}-desc`;
  const bodyId = `method-${id}-body`;
  return (
    <section className="method" data-on={on} aria-labelledby={titleId}>
      <div className="method-head">
        <span className="method-icon">
          <Icon name={icon} />
        </span>
        <div>
          <h2 className="method-title" id={titleId}>
            {title}
          </h2>
          <p className="method-desc" id={descId}>
            {description}
          </p>
        </div>
        <span className={on ? "tag tag-on" : "tag tag-neutral"} aria-hidden="true">
          {on ? "On" : "Off"}
        </span>
        <Switch checked={on} onChange={onToggle} labelledBy={titleId} describedBy={descId} />
        {on ? (
          <button
            type="button"
            className="icon-btn expand"
            aria-expanded={expanded}
            aria-controls={bodyId}
            aria-label={`${title} Options`}
            onClick={() => {
              onExpand(!expanded);
            }}
          >
            <Icon name="chevronDown" />
          </button>
        ) : (
          <span className="expand-placeholder" />
        )}
      </div>
      {showLastError && (
        <p className="error method-error" role="alert">
          <Icon name="alert" size="sm" />
          At least one sign-in method must stay on.
        </p>
      )}
      {on && expanded && (
        <div className="method-body" id={bodyId}>
          {children}
        </div>
      )}
    </section>
  );
}

const TWO_STEP: readonly [TwoStepRule, string][] = [
  ["administrators_only", "Administrators Only"],
  ["everyone", "Everyone With A Local Account"],
  ["optional", "Optional For Everyone"],
];

export function MethodsStep({ state, update, errors, host }: StepProps) {
  const [lastError, setLastError] = useState<MethodId | null>(null);
  const [domainInput, setDomainInput] = useState("");
  const [domainError, setDomainError] = useState<string | null>(null);
  /** A field to focus after the next render (a new provider's Button Name). */
  const focusAfter = useRef<string | null>(null);
  useEffect(() => {
    const id = focusAfter.current;
    if (!id) return;
    focusAfter.current = null;
    document.getElementById(id)?.focus();
  });
  const count = methodsOn(state);
  const imap = mailServerImap(state);

  const toggle = (id: MethodId, on: boolean) => {
    if (!on && count === 1 && state[id].on) {
      setLastError(id);
      return;
    }
    setLastError(null);
    update((s) => ({ ...s, [id]: { ...s[id], on, ...(on ? { expanded: true } : {}) } }));
  };
  const expand = (id: MethodId, expanded: boolean) => {
    update((s) => ({ ...s, [id]: { ...s[id], expanded } }));
  };
  const setLocal = (patch: Partial<WebSetupState["local"]>) => {
    update((s) => ({ ...s, local: { ...s.local, ...patch } }));
  };
  const setMailbox = (patch: Partial<WebSetupState["mailbox"]>) => {
    update((s) => ({ ...s, mailbox: { ...s.mailbox, ...patch } }));
  };

  const addDomain = () => {
    if (!domainInput.trim()) {
      setDomainError("Enter a domain such as example.com.");
      document.getElementById(FIELD.domainInput)?.focus();
      return;
    }
    const domain = parseDomain(domainInput);
    if (!domain) {
      setDomainError("Enter a domain such as example.com, without spaces or an @ before it.");
      document.getElementById(FIELD.domainInput)?.focus();
      return;
    }
    setDomainError(null);
    setDomainInput("");
    update((s) =>
      s.mailbox.domains.includes(domain)
        ? s
        : { ...s, mailbox: { ...s.mailbox, domains: [...s.mailbox.domains, domain] } },
    );
  };

  const removeDomain = (domain: string) => {
    setMailbox({ domains: state.mailbox.domains.filter((d) => d !== domain) });
    document.getElementById(FIELD.domainInput)?.focus();
  };

  const addProvider = () => {
    const key = Math.max(0, ...state.sso.providers.map((p) => p.key)) + 1;
    update((s) => ({
      ...s,
      sso: { ...s.sso, providers: [...s.sso.providers, newProvider(key)] },
    }));
    focusAfter.current = FIELD.providerName(key);
  };

  const removeProvider = (key: number) => {
    update((s) => ({
      ...s,
      sso: { ...s.sso, providers: s.sso.providers.filter((p) => p.key !== key) },
    }));
    document.getElementById("add-provider")?.focus();
  };

  const adminEmail = state.admin.email.trim() || "the administrator";
  const sameError = errors[FIELD.mailboxSame];
  const domainMessage = domainError ?? errors[FIELD.domainInput];
  const hostError = errors[FIELD.mailboxHost];

  return (
    <section className="panel" aria-labelledby="h-web-methods">
      <PanelHead eyebrow="Step 4 Of 5" id="h-web-methods" title="Choose How People Sign In">
        Turn on one or more methods. When more than one is on, the sign-in page offers each of them;
        you can preview it on the Review step.
      </PanelHead>

      <div className="callout callout--spaced">
        <Icon name="shieldCheck" />
        <div>
          <p>
            <strong>The administrator can always sign in.</strong> Whatever you choose here,{" "}
            {adminEmail} keeps a local password and can use the recovery sign-in at{" "}
            <code>{host}/recovery</code> if single sign-on or the mail server stops working.
          </p>
        </div>
      </div>

      <div className="methods-bar">
        <span aria-live="polite">{count} of 3 methods on. At least one is required.</span>
      </div>

      <MethodCard
        id="local"
        title="Local Accounts"
        description="Accounts created and managed inside WeMailIt, with a WeMailIt password."
        icon="users"
        on={state.local.on}
        expanded={state.local.expanded}
        showLastError={lastError === "local"}
        onToggle={(on) => {
          toggle("local", on);
        }}
        onExpand={(e) => {
          expand("local", e);
        }}
      >
        <div className="group">
          <h3 className="sub-head">Who Creates Accounts</h3>
          <div className="check">
            <input
              type="checkbox"
              id="self-reg"
              checked={state.local.selfRegistration}
              aria-describedby="self-reg-help"
              onChange={(e) => {
                setLocal({ selfRegistration: e.target.checked });
              }}
            />
            <label htmlFor="self-reg">Allow Self-Registration</label>
            <p className="help" id="self-reg-help">
              Off: only administrators create accounts. On: anyone who can reach this server can
              create an account. Saved now; self-registration is not available yet in this version.
            </p>
          </div>
          {state.local.selfRegistration && (
            <div className="field narrow nested">
              <label htmlFor="self-reg-domains">
                Only For These Email Domains <span className="opt">(Optional)</span>
              </label>
              <input
                className="input mono"
                id={FIELD.selfRegDomains}
                type="text"
                spellCheck={false}
                autoComplete="off"
                placeholder="example.com, example.org"
                value={state.local.selfRegDomains}
                aria-invalid={Boolean(errors[FIELD.selfRegDomains])}
                aria-describedby={describedBy(
                  errors[FIELD.selfRegDomains] && "self-reg-domains-err",
                  "self-reg-domains-help",
                )}
                onChange={(e) => {
                  setLocal({ selfRegDomains: e.target.value });
                }}
              />
              <FieldError id="self-reg-domains-err" message={errors[FIELD.selfRegDomains]} />
              <p className="help" id="self-reg-domains-help">
                New accounts must confirm an address at one of these domains. Leave empty to allow
                any address.
              </p>
            </div>
          )}
        </div>
        <fieldset className="group">
          <legend className="sub-head">Require Two-Step Verification</legend>
          <p className="help help--spaced">
            Saved now; two-step verification is not available yet in this version.
          </p>
          <div className="radios">
            {TWO_STEP.map(([value, label]) => (
              <div className="check" key={value}>
                <input
                  type="radio"
                  name="local-two-step"
                  id={`local-two-step-${value}`}
                  checked={state.local.twoStep === value}
                  onChange={() => {
                    setLocal({ twoStep: value });
                  }}
                />
                <label htmlFor={`local-two-step-${value}`}>{label}</label>
              </div>
            ))}
          </div>
        </fieldset>
      </MethodCard>

      <MethodCard
        id="mailbox"
        title="Mailbox Login"
        description="People sign in with their email address and mailbox password. WeMailIt checks it against the mail server; nobody needs a separate WeMailIt password. Saved now; not available for signing in yet in this version."
        icon="mail"
        on={state.mailbox.on}
        expanded={state.mailbox.expanded}
        showLastError={lastError === "mailbox"}
        onToggle={(on) => {
          toggle("mailbox", on);
        }}
        onExpand={(e) => {
          expand("mailbox", e);
        }}
      >
        <fieldset className="group">
          <legend className="sub-head">Allowed Mail Server</legend>
          <div className="radios">
            <div className="check">
              <input
                type="radio"
                name="mailbox-host"
                id={FIELD.mailboxSame}
                checked={state.mailbox.hostMode === "same"}
                aria-invalid={Boolean(sameError)}
                aria-describedby={describedBy("mailbox-same-help", sameError && "mailbox-same-err")}
                onChange={() => {
                  setMailbox({ hostMode: "same" });
                }}
              />
              <label htmlFor={FIELD.mailboxSame}>Same As The Mail Server Step</label>
              <p className="help" id="mailbox-same-help">
                {imap ? (
                  <>
                    Currently <code>{imap.host}</code>, checked over IMAP on {imap.detail}.
                  </>
                ) : state.mail.skipped ? (
                  "Not set: the Mail Server step was skipped."
                ) : (
                  "Not set yet: the Mail Server step is not complete."
                )}
              </p>
              {sameError && (
                <div className="check-error">
                  <FieldError id="mailbox-same-err" message={sameError} />
                </div>
              )}
            </div>
            <div className="check">
              <input
                type="radio"
                name="mailbox-host"
                id="mailbox-host-other"
                checked={state.mailbox.hostMode === "other"}
                onChange={() => {
                  setMailbox({ hostMode: "other" });
                }}
              />
              <label htmlFor="mailbox-host-other">A Different Server</label>
            </div>
          </div>
          {state.mailbox.hostMode === "other" && (
            <div className="field narrow nested nested--tight">
              <label htmlFor={FIELD.mailboxHost}>IMAP Host Name</label>
              <input
                className="input mono"
                id={FIELD.mailboxHost}
                type="text"
                spellCheck={false}
                autoComplete="off"
                placeholder="imap.example.org"
                value={state.mailbox.otherHost}
                aria-invalid={Boolean(hostError)}
                aria-describedby={describedBy(hostError && "mailbox-host-err", "mailbox-host-help")}
                onChange={(e) => {
                  setMailbox({ otherHost: e.target.value });
                }}
              />
              <FieldError id="mailbox-host-err" message={hostError} />
              <p className="help" id="mailbox-host-help">
                Must offer IMAP with TLS (port 993) or STARTTLS (port 143). Plain-text connections
                are refused.
              </p>
            </div>
          )}
          {state.mailbox.hostMode === "other" && (
            <div className="field narrow nested nested--tight">
              <label htmlFor="mailbox-host-sec">IMAP Port And Security</label>
              <select
                className="select"
                id="mailbox-host-sec"
                value={state.mailbox.otherSecurity}
                onChange={(e) => {
                  const v = SECURITY_OPTIONS.imap.find((o) => o.value === e.target.value);
                  if (v) setMailbox({ otherSecurity: v.value });
                }}
              >
                {SECURITY_OPTIONS.imap.map((o) => (
                  <option key={o.value} value={o.value}>
                    {o.label}
                  </option>
                ))}
              </select>
            </div>
          )}
        </fieldset>
        <div className="group">
          <h3 className="sub-head" id="domains-label">
            Allowed Domains
          </h3>
          <ul className="chips" aria-labelledby="domains-label">
            {state.mailbox.domains.length === 0 ? (
              <li className="help">
                No domains listed: every mailbox on the mail server can sign in.
              </li>
            ) : (
              state.mailbox.domains.map((d) => (
                <li className="chip" key={d}>
                  {d}
                  <button
                    type="button"
                    aria-label={`Remove ${d}`}
                    onClick={() => {
                      removeDomain(d);
                    }}
                  >
                    <Icon name="x" size="sm" />
                  </button>
                </li>
              ))
            )}
          </ul>
          <div className="input-row domain-row">
            <label className="visually-hidden" htmlFor={FIELD.domainInput}>
              Add A Domain
            </label>
            <input
              className="input mono"
              id={FIELD.domainInput}
              type="text"
              spellCheck={false}
              autoComplete="off"
              placeholder="example.net"
              value={domainInput}
              aria-invalid={Boolean(domainMessage)}
              aria-describedby={describedBy(domainMessage && "domain-err", "domain-help")}
              onChange={(e) => {
                setDomainInput(e.target.value);
                setDomainError(null);
              }}
              onKeyDown={(e: KeyboardEvent<HTMLInputElement>) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  addDomain();
                }
              }}
            />
            <button type="button" className="btn btn-secondary" onClick={addDomain}>
              <Icon name="plus" size="sm" />
              Add Domain
            </button>
          </div>
          <FieldError id="domain-err" message={domainMessage} />
          <p className="help help--spaced" id="domain-help">
            Only addresses at these domains can use Mailbox Login. With no domains listed, every
            mailbox on the mail server can sign in.
          </p>
        </div>
        <div className="group">
          <div className="check">
            <input
              type="checkbox"
              id="mailbox-auto-add"
              checked={state.mailbox.autoAdd}
              aria-describedby="mailbox-auto-add-help"
              onChange={(e) => {
                setMailbox({ autoAdd: e.target.checked });
              }}
            />
            <label htmlFor="mailbox-auto-add">Add The Mailbox Automatically On First Sign-In</label>
            <p className="help" id="mailbox-auto-add-help">
              The person's WeMailIt account is created and their mailbox is ready to read straight
              away. The mailbox password is stored encrypted on this server so mail can sync.
            </p>
          </div>
        </div>
      </MethodCard>

      <MethodCard
        id="sso"
        title="Single Sign-On"
        description="People sign in through your identity provider. Works with any OpenID Connect provider. Saved now; not available for signing in yet in this version."
        icon="key"
        on={state.sso.on}
        expanded={state.sso.expanded}
        showLastError={lastError === "sso"}
        onToggle={(on) => {
          toggle("sso", on);
        }}
        onExpand={(e) => {
          expand("sso", e);
        }}
      >
        <div className="providers">
          {state.sso.providers.map((p, i) => (
            <ProviderCard
              key={p.key}
              provider={p}
              index={i}
              canRemove={state.sso.providers.length > 1}
              errors={errors}
              onChange={(change) => {
                update((s) => ({
                  ...s,
                  sso: {
                    ...s.sso,
                    providers: s.sso.providers.map((x) => (x.key === p.key ? change(x) : x)),
                  },
                }));
              }}
              onRemove={() => {
                removeProvider(p.key);
              }}
            />
          ))}
        </div>
        <button
          type="button"
          className="btn btn-secondary add-provider"
          id="add-provider"
          onClick={addProvider}
        >
          <Icon name="plus" size="sm" />
          Add Another Provider
        </button>
      </MethodCard>
    </section>
  );
}
