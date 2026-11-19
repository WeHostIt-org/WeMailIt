import type { SsoPreset } from "../../api/types.ts";

export interface PresetInfo {
  label: string;
  /** Example issuer shown as the placeholder. */
  placeholder: string;
  help: string;
  emailClaim: string;
  /** Google: fixed issuer, nothing to enter. */
  fixedIssuer?: string;
}

/** Single sign-on provider presets, in the order of the mockup's pills. */
export const PRESETS: Record<SsoPreset, PresetInfo> = {
  authentik: {
    label: "Authentik",
    placeholder: "https://sso.example.com/application/o/wemailit/",
    help: "In Authentik, open the provider and copy “OpenID Configuration Issuer”.",
    emailClaim: "email",
  },
  keycloak: {
    label: "Keycloak",
    placeholder: "https://sso.example.com/realms/example",
    help: "Your realm address: https://host/realms/realm-name.",
    emailClaim: "email",
  },
  entra: {
    label: "Microsoft Entra ID",
    placeholder: "https://…/tenant-id/v2.0",
    help: "In Entra ID, open App Registrations → Endpoints and copy the OpenID Connect metadata address without the /.well-known part.",
    emailClaim: "preferred_username",
  },
  google: {
    label: "Google",
    placeholder: "Filled In Automatically",
    help: "Google uses a fixed issuer, so there is nothing to enter.",
    emailClaim: "email",
    fixedIssuer: "https://accounts.google.com",
  },
  generic: {
    label: "Generic OIDC",
    placeholder: "https://sso.example.com",
    help: "The issuer address. WeMailIt reads /.well-known/openid-configuration from it.",
    emailClaim: "email",
  },
};

export const PRESET_ORDER: readonly SsoPreset[] = [
  "authentik",
  "keycloak",
  "entra",
  "google",
  "generic",
];

/** The redirect URL path segment for a button name: "Example SSO" → "example-sso". */
export function slugify(name: string): string {
  const slug = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "");
  return slug || "provider";
}
