import type { SsoProviderType } from "../../api/types.ts";

type SsoPreset = SsoProviderType;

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
  entra_id: {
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
  "entra_id",
  "google",
  "generic",
];

/**
 * The redirect URL path segment for a button name: "Example SSO" → "example-sso". The same
 * rule as the server's `slugify` (settings.rs): ASCII letters and digits lowercased, other
 * runs replaced by "-", at most 48 characters.
 */
export function slugify(name: string): string {
  let out = "";
  let dash = false;
  for (const c of name) {
    if (/^[A-Za-z0-9]$/.test(c)) {
      out += c.toLowerCase();
      dash = false;
    } else if (!dash && out) {
      out += "-";
      dash = true;
    }
  }
  const slug = out.replace(/-+$/, "").slice(0, 48).replace(/-+$/, "");
  return slug || "provider";
}
