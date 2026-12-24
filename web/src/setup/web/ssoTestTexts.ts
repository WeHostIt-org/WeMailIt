import type { SsoTestOutcome } from "../../api/types.ts";

/** What Test Connection found, and what to do about it. */
export const SSO_TEST_TEXTS: Record<SsoTestOutcome, readonly [title: string, text: string]> = {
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
