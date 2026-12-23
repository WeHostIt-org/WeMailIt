import { useEffect, useState } from "react";

import { useSetupClient } from "../../api/clientsContext.ts";
import type { SsoProviderType as SsoPreset, SsoTestOutcome } from "../../api/types.ts";
import { Icon } from "../../ui/Icon.tsx";
import { describedBy } from "../aria.ts";
import { FieldError, Result, SecretInput } from "../controls.tsx";
import { FIELD, type FieldErrors, type ProviderDraft } from "./model.ts";
import { PRESET_ORDER, PRESETS, slugify } from "./presets.ts";

interface ProviderCardProps {
  provider: ProviderDraft;
  index: number;
  canRemove: boolean;
  errors: FieldErrors;
  onChange: (change: (p: ProviderDraft) => ProviderDraft) => void;
  onRemove: () => void;
  /** The setup session ended: the Setup Code is needed again. */
  onSessionExpired: () => void;
}

/** What Test Connection found, and what to do about it. */
const OUTCOMES: Record<SsoTestOutcome, readonly [title: string, text: string]> = {
  connected: [
    "Connected.",
    "WeMailIt can read this provider's settings and signing keys. The client ID and secret are checked when someone first signs in.",
  ],
  address_not_allowed: [
    "Address Not Allowed.",
    "This server does not connect to private or internal addresses. If your provider is on a private network, finish setup, then turn on Private Network for it in Administration → Single Sign-On.",
  ],
  unreachable: [
    "Could Not Connect.",
    "Check the address, that this server can reach it, and that its certificate is valid.",
  ],
  timed_out: ["No Answer In Time.", "The provider did not answer. Try again."],
  not_found: [
    "No Provider Found There.",
    "Nothing at this address describes an OpenID Connect provider. Check the issuer URL.",
  ],
  not_a_provider: [
    "Not An OpenID Connect Provider.",
    "The address answered, but not with usable OpenID Connect settings. Check the issuer URL.",
  ],
  issuer_differs: [
    "The Issuer Does Not Match.",
    "The provider uses a slightly different address for itself. Copy the issuer exactly as it shows it, including any / at the end.",
  ],
  not_supported: [
    "Provider Not Supported.",
    "The provider must allow the authorization code flow, S256 PKCE and a client secret.",
  ],
  keys_unavailable: [
    "Signing Keys Not Available.",
    "WeMailIt read the provider's settings but could not fetch its signing keys.",
  ],
  no_signing_keys: [
    "No Signing Key.",
    "The provider publishes no signing key WeMailIt can use. In Authentik, open the provider and choose a Signing Key.",
  ],
};

function TestOutcome({ provider }: { provider: ProviderDraft }) {
  const { test } = provider;
  switch (test.kind) {
    case "idle":
      return null;
    case "busy":
      return <Result tone="busy">Testing connection…</Result>;
    case "error":
      return (
        <Result tone="bad">
          <strong>Could Not Connect.</strong> {test.message}
        </Result>
      );
    case "done": {
      const r = test.result;
      switch (r.kind) {
        case "done": {
          const [title, text] = OUTCOMES[r.outcome];
          return (
            <>
              <Result tone={r.outcome === "connected" ? "ok" : "bad"}>
                <strong>{title}</strong> {text}
              </Result>
              {!r.publicUrlSet && (
                <Result tone="bad">
                  <strong>This Server Needs Its Public Address.</strong> Nobody can sign in through
                  a provider until <code>WEMAILIT_PUBLIC_URL</code> is set to the address people use
                  and the server is restarted.
                </Result>
              )}
            </>
          );
        }
        case "invalid":
          return (
            <Result tone="bad">
              <strong>Check The Issuer.</strong> {r.message}
            </Result>
          );
        case "throttled":
          return (
            <Result tone="info">
              <strong>
                {r.retryAfterSeconds < 60 ? "Try Again Shortly." : "Try Again Later."}
              </strong>{" "}
              {r.message} Your settings can still be saved.
            </Result>
          );
        case "sessionExpired":
          return (
            <Result tone="bad">
              <strong>The Setup Session Has Ended.</strong> Go back to Welcome and enter the Setup
              Code again; your other choices are kept.
            </Result>
          );
        case "alreadyComplete":
          return (
            <Result tone="info">
              <strong>Setup Is Already Complete.</strong> Someone finished setting up this server.
              Reload this page to sign in.
            </Result>
          );
      }
    }
  }
}

/** One single sign-on provider inside the Single Sign-On card. */
export function ProviderCard({
  provider: p,
  index,
  canRemove,
  errors,
  onChange,
  onRemove,
  onSessionExpired,
}: ProviderCardProps) {
  const setup = useSetupClient();
  const [copied, setCopied] = useState<"idle" | "copied" | "failed">("idle");
  const preset = PRESETS[p.preset];
  const key = p.key;
  const redirect = setup.ssoRedirectUrl(slugify(p.name));
  const ids = {
    name: FIELD.providerName(key),
    issuer: FIELD.providerIssuer(key),
    clientId: FIELD.providerClientId(key),
    secret: FIELD.providerSecret(key),
    redirect: `provider-${String(key)}-redirect`,
    scopes: FIELD.providerScopes(key),
    claim: FIELD.providerClaim(key),
    admins: FIELD.providerAdmins(key),
  };

  useEffect(() => {
    if (copied === "idle") return;
    const timer = window.setTimeout(() => {
      setCopied("idle");
    }, 1500);
    return () => {
      window.clearTimeout(timer);
    };
  }, [copied]);

  const set = (patch: Partial<ProviderDraft>, resetTest = false) => {
    onChange((current) => ({
      ...current,
      ...patch,
      ...(resetTest ? { test: { kind: "idle" as const } } : {}),
    }));
  };

  const choosePreset = (next: SsoPreset) => {
    onChange((current) => {
      const wasFixed = Boolean(PRESETS[current.preset].fixedIssuer);
      const fixed = PRESETS[next].fixedIssuer;
      return {
        ...current,
        preset: next,
        issuer: fixed ?? (wasFixed ? "" : current.issuer),
        emailClaim: PRESETS[next].emailClaim,
        test: { kind: "idle" },
      };
    });
  };

  const test = async () => {
    if (!preset.fixedIssuer && !p.issuer.trim()) {
      set({ test: { kind: "error", message: "Enter the issuer URL first." } });
      return;
    }
    set({ test: { kind: "busy" } });
    try {
      const result = await setup.testSso(
        preset.fixedIssuer ? { type: p.preset } : { type: p.preset, issuer: p.issuer.trim() },
      );
      onChange((current) =>
        current.test.kind === "busy" ? { ...current, test: { kind: "done", result } } : current,
      );
      if (result.kind === "sessionExpired") onSessionExpired();
    } catch {
      onChange((current) =>
        current.test.kind === "busy"
          ? {
              ...current,
              test: { kind: "error", message: "Cannot reach the WeMailIt server. Try again." },
            }
          : current,
      );
    }
  };

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(redirect);
      setCopied("copied");
    } catch {
      const input = document.getElementById(ids.redirect);
      if (input instanceof HTMLInputElement) input.select();
      setCopied("failed");
    }
  };

  return (
    <fieldset className="provider">
      <legend className="visually-hidden">Provider {index + 1}</legend>
      <div className="provider-head">
        <Icon name="key" size="sm" />
        <h3>{p.name.trim() || "New Provider"}</h3>
        <span className="tag tag-neutral">{preset.label}</span>
        <span className="provider-head__spacer" />
        {canRemove && (
          <button
            type="button"
            className="btn btn-ghost provider-remove"
            aria-label={`Remove ${p.name.trim() || `Provider ${String(index + 1)}`}`}
            onClick={onRemove}
          >
            <Icon name="trash" size="sm" />
            Remove
          </button>
        )}
      </div>
      <div className="provider-body">
        <div className="stack">
          <fieldset className="field">
            <legend>Provider Type</legend>
            <div className="pills">
              {PRESET_ORDER.map((k) => (
                <span className="pill" key={k}>
                  <input
                    type="radio"
                    name={`provider-${String(key)}-preset`}
                    id={`provider-${String(key)}-${k}`}
                    checked={p.preset === k}
                    onChange={() => {
                      choosePreset(k);
                    }}
                  />
                  <label htmlFor={`provider-${String(key)}-${k}`}>{PRESETS[k].label}</label>
                </span>
              ))}
            </div>
          </fieldset>

          <div className="fields two">
            <div className="field">
              <label htmlFor={ids.name}>Button Name</label>
              <input
                className="input"
                id={ids.name}
                type="text"
                autoComplete="off"
                placeholder="Company Sign-In"
                value={p.name}
                aria-invalid={Boolean(errors[ids.name])}
                aria-describedby={describedBy(
                  errors[ids.name] && `${ids.name}-err`,
                  `${ids.name}-h`,
                )}
                onChange={(e) => {
                  set({ name: e.target.value });
                }}
              />
              <FieldError id={`${ids.name}-err`} message={errors[ids.name]} />
              <p className="help" id={`${ids.name}-h`}>
                Shown as “Sign In With …” on the sign-in page.
              </p>
            </div>
            <div className="field">
              <label htmlFor={ids.issuer}>Issuer Or Discovery URL</label>
              <input
                className="input mono"
                id={ids.issuer}
                type="url"
                spellCheck={false}
                autoComplete="off"
                placeholder={preset.placeholder}
                disabled={Boolean(preset.fixedIssuer)}
                value={preset.fixedIssuer ? "" : p.issuer}
                aria-invalid={Boolean(errors[ids.issuer])}
                aria-describedby={describedBy(
                  errors[ids.issuer] && `${ids.issuer}-err`,
                  `${ids.issuer}-h`,
                )}
                onChange={(e) => {
                  set({ issuer: e.target.value }, true);
                }}
              />
              <FieldError id={`${ids.issuer}-err`} message={errors[ids.issuer]} />
              <p className="help" id={`${ids.issuer}-h`}>
                {preset.help}
              </p>
            </div>
            <div className="field">
              <label htmlFor={ids.clientId}>Client ID</label>
              <input
                className="input mono"
                id={ids.clientId}
                type="text"
                spellCheck={false}
                autoComplete="off"
                value={p.clientId}
                aria-invalid={Boolean(errors[ids.clientId])}
                aria-describedby={describedBy(errors[ids.clientId] && `${ids.clientId}-err`)}
                onChange={(e) => {
                  set({ clientId: e.target.value }, true);
                }}
              />
              <FieldError id={`${ids.clientId}-err`} message={errors[ids.clientId]} />
            </div>
            <div className="field">
              <label htmlFor={ids.secret}>Client Secret</label>
              <SecretInput
                id={ids.secret}
                label="Client Secret"
                autoComplete="off"
                mono
                placeholder="Paste From Your Provider"
                value={p.clientSecret}
                invalid={Boolean(errors[ids.secret])}
                describedBy={describedBy(
                  errors[ids.secret] && `${ids.secret}-err`,
                  `${ids.secret}-h`,
                )}
                onChange={(clientSecret) => {
                  set({ clientSecret });
                }}
              />
              <FieldError id={`${ids.secret}-err`} message={errors[ids.secret]} />
              <p className="help" id={`${ids.secret}-h`}>
                Stored encrypted. It is never shown again after setup.
              </p>
            </div>
          </div>

          <div className="field">
            <label htmlFor={ids.redirect}>Redirect URL</label>
            <div className="copy-row">
              <input
                className="input mono"
                id={ids.redirect}
                type="text"
                readOnly
                value={redirect}
                aria-describedby={`${ids.redirect}-h`}
              />
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => {
                  void copy();
                }}
              >
                <Icon name="copy" size="sm" />
                <span aria-live="polite">
                  {copied === "copied" ? "Copied" : copied === "failed" ? "Press Ctrl+C" : "Copy"}
                </span>
              </button>
            </div>
            <p className="help" id={`${ids.redirect}-h`}>
              Add this address to the allowed redirect URLs in your provider. It is fixed when setup
              is saved.
            </p>
          </div>

          <div className="fields two">
            <div className="field">
              <label htmlFor={ids.scopes}>Scopes</label>
              <input
                className="input mono"
                id={ids.scopes}
                type="text"
                spellCheck={false}
                autoComplete="off"
                value={p.scopes}
                aria-invalid={Boolean(errors[ids.scopes])}
                aria-describedby={describedBy(errors[ids.scopes] && `${ids.scopes}-err`)}
                onChange={(e) => {
                  set({ scopes: e.target.value });
                }}
              />
              <FieldError id={`${ids.scopes}-err`} message={errors[ids.scopes]} />
            </div>
            <div className="field">
              <label htmlFor={ids.claim}>Email Claim</label>
              <input
                className="input mono"
                id={ids.claim}
                type="text"
                spellCheck={false}
                autoComplete="off"
                value={p.emailClaim}
                aria-invalid={Boolean(errors[ids.claim])}
                aria-describedby={describedBy(
                  errors[ids.claim] && `${ids.claim}-err`,
                  `${ids.claim}-h`,
                )}
                onChange={(e) => {
                  set({ emailClaim: e.target.value });
                }}
              />
              <FieldError id={`${ids.claim}-err`} message={errors[ids.claim]} />
              <p className="help" id={`${ids.claim}-h`}>
                The claim that holds the person’s email address.
              </p>
            </div>
            <div className="field">
              <label htmlFor={ids.admins}>
                Administrators Group <span className="opt">(Optional)</span>
              </label>
              <input
                className="input mono"
                id={ids.admins}
                type="text"
                spellCheck={false}
                autoComplete="off"
                placeholder="wemailit-admins"
                value={p.adminGroup}
                aria-invalid={Boolean(errors[ids.admins])}
                aria-describedby={describedBy(
                  errors[ids.admins] && `${ids.admins}-err`,
                  `${ids.admins}-h`,
                )}
                onChange={(e) => {
                  set({ adminGroup: e.target.value });
                }}
              />
              <FieldError id={`${ids.admins}-err`} message={errors[ids.admins]} />
              <p className="help" id={`${ids.admins}-h`}>
                People in this group at your provider become administrators when they sign in, and
                stop being one at their next sign-in after they leave it.
              </p>
            </div>
          </div>

          <fieldset className="field">
            <legend>New People</legend>
            <div className="radios">
              {(
                [
                  [
                    "create_automatically",
                    "Create An Account Automatically",
                    "Anyone your provider lets in gets a WeMailIt account on first sign-in.",
                  ],
                  [
                    "administrator_added_only",
                    "Only People An Administrator Has Added",
                    "Others see “Ask your administrator for access”.",
                  ],
                ] as const
              ).map(([value, label, help]) => (
                <div className="check" key={value}>
                  <input
                    type="radio"
                    name={`provider-${String(key)}-new`}
                    id={`provider-${String(key)}-new-${value}`}
                    checked={p.newPeople === value}
                    aria-describedby={`provider-${String(key)}-new-${value}-h`}
                    onChange={() => {
                      set({ newPeople: value });
                    }}
                  />
                  <label htmlFor={`provider-${String(key)}-new-${value}`}>{label}</label>
                  <p className="help" id={`provider-${String(key)}-new-${value}-h`}>
                    {help}
                  </p>
                </div>
              ))}
            </div>
          </fieldset>

          <div className="check">
            <input
              type="checkbox"
              id={`provider-${String(key)}-verified`}
              checked={p.requireVerifiedEmail}
              aria-describedby={`provider-${String(key)}-verified-h`}
              onChange={(e) => {
                set({ requireVerifiedEmail: e.target.checked });
              }}
            />
            <label htmlFor={`provider-${String(key)}-verified`}>
              Require A Verified Email Address
            </label>
            <p className="help" id={`provider-${String(key)}-verified-h`}>
              Refuses sign-in when the provider does not mark the address as verified, so nobody can
              take over an account by changing their email at the provider.
            </p>
          </div>

          <div className="test-row">
            <button
              type="button"
              className="btn btn-secondary"
              disabled={p.test.kind === "busy"}
              onClick={() => {
                void test();
              }}
            >
              <Icon name="plug" size="sm" />
              Test Connection
            </button>
            <span className="help">
              Checks the issuer and its signing keys, not the client ID and secret.
            </span>
          </div>
          <div role="status" aria-live="polite">
            <TestOutcome provider={p} />
          </div>
        </div>
      </div>
    </fieldset>
  );
}
