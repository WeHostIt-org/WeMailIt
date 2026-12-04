/**
 * Account setup from an email address: reading a lookup's answer (the server's
 * `LookUpMailSettingsResponse` and the desktop app's `account_lookup`, which have the same
 * shape) and the helpers the screens use to show the suggested host names.
 *
 * Nothing here decides what is trusted: the screens show both host names in full and ask
 * for a confirmation before anything signs in (see `docs/development.md`).
 */

import type {
  FoundMailSettings,
  LookupProblem,
  LookupSource,
  MailSettingsLookup,
  SuggestedServer,
} from "./types.ts";

const SOURCES: readonly LookupSource[] = ["autoconfig_host", "well_known"];
const PROBLEMS: readonly LookupProblem[] = [
  "not_published",
  "unreachable",
  "timed_out",
  "refused",
  "too_large",
  "not_settings",
  "no_secure_settings",
  "redirected_elsewhere",
  "server_not_public",
];
const PLACES: readonly SuggestedServer["place"][] = ["in_domain", "elsewhere"];
const ADDRESSES: readonly SuggestedServer["addresses"][] = ["public", "not_public", "not_found"];
const SECURITY: readonly SuggestedServer["security"][] = ["tls", "starttls"];

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Printable ASCII only: a host or login name shown as it will be used. */
function ascii(value: unknown, max: number): string | null {
  return typeof value === "string" &&
    value.length > 0 &&
    value.length <= max &&
    /^[\x21-\x7e]+$/.test(value)
    ? value
    : null;
}

function parseServer(value: unknown, ports: readonly number[]): SuggestedServer | null {
  if (!isObject(value)) return null;
  const host = ascii(value.host, 253);
  const port = typeof value.port === "number" && ports.includes(value.port) ? value.port : null;
  const security = SECURITY.find((s) => s === value.security);
  const place = PLACES.find((p) => p === value.place);
  const addresses = ADDRESSES.find((a) => a === value.addresses);
  const username =
    value.username === null || value.username === undefined ? null : ascii(value.username, 256);
  if (!host || port === null || !security || !place || !addresses) return null;
  if (value.username !== null && value.username !== undefined && username === null) return null;
  return { host: host.toLowerCase(), port, security, place, addresses, username };
}

function parseFound(value: unknown): FoundMailSettings | null {
  if (!isObject(value)) return null;
  const source = SOURCES.find((s) => s === value.source);
  const sourceAddress = ascii(value.sourceAddress, 2048);
  const imap = parseServer(value.imap, [993, 143]);
  const smtp = parseServer(value.smtp, [465, 587]);
  const refused =
    typeof value.refused === "number" && Number.isInteger(value.refused) && value.refused >= 0
      ? value.refused
      : null;
  if (!source || !sourceAddress || !imap || !smtp || refused === null) return null;
  return { source, sourceAddress, imap, smtp, refused };
}

/** A lookup's answer; null when it is not one (then nothing is filled in). */
export function parseMailSettingsLookup(body: unknown): MailSettingsLookup | null {
  if (!isObject(body) || !Array.isArray(body.tried)) return null;
  const domain = ascii(body.domain, 253);
  if (!domain) return null;
  let found: FoundMailSettings | null = null;
  if (body.found !== null && body.found !== undefined) {
    found = parseFound(body.found);
    if (!found) return null;
  }
  const tried: MailSettingsLookup["tried"] = [];
  for (const entry of body.tried) {
    if (!isObject(entry)) return null;
    const source = SOURCES.find((s) => s === entry.source);
    const problem = PROBLEMS.find((p) => p === entry.problem);
    if (!source || !problem) return null;
    tried.push({ source, problem });
  }
  return { domain: domain.toLowerCase(), found, tried };
}

/**
 * A host name split so its registrable domain can be emphasised: `rest` then `domain`
 * (`"imap."` and `"example.com"`). An approximation without the public suffix list: the
 * last two labels, or three when the last is a two-letter country code and the one before
 * it is short (`co.uk`, `com.au`). An IP address is all `domain`.
 */
export function splitRegistrable(host: string): { rest: string; domain: string } {
  const name = host.toLowerCase().replace(/\.$/, "");
  if (/^[0-9.]+$/.test(name) || name.includes(":")) return { rest: "", domain: name };
  const labels = name.split(".");
  let keep = 2;
  const last = labels[labels.length - 1] ?? "";
  const before = labels[labels.length - 2] ?? "";
  if (labels.length >= 3 && last.length === 2 && before.length <= 3) keep = 3;
  if (labels.length <= keep) return { rest: "", domain: name };
  const domain = labels.slice(-keep).join(".");
  return { rest: name.slice(0, name.length - domain.length), domain };
}

/** The domain of an email address (after the last `@`), lower case; "" when there is none. */
export function emailDomain(email: string): string {
  const at = email.trim().lastIndexOf("@");
  return at < 0
    ? ""
    : email
        .trim()
        .slice(at + 1)
        .toLowerCase()
        .replace(/\.$/, "");
}

/**
 * Whether a lookup that found nothing may fall back to the Mailcow layout (D1): only when
 * every source simply had nothing (the problems after which the engine asks the next
 * source). Unencrypted-only settings, a redirect to another domain or a server on a
 * private network stop it: the person is told instead.
 */
export function mayTryMailcowLayout(lookup: MailSettingsLookup): boolean {
  const nothing: readonly LookupProblem[] = [
    "not_published",
    "unreachable",
    "timed_out",
    "refused",
    "too_large",
    "not_settings",
  ];
  return lookup.found === null && lookup.tried.every((t) => nothing.includes(t.problem));
}

/** Plain wording for why a source gave nothing (What WeMailIt Tried). */
export function problemText(problem: LookupProblem): string {
  switch (problem) {
    case "not_published":
      return "nothing published there";
    case "unreachable":
      return "no answer";
    case "timed_out":
      return "no answer in time";
    case "refused":
      return "the site refused";
    case "too_large":
      return "the answer was too large";
    case "not_settings":
      return "the answer was not mail settings";
    case "no_secure_settings":
      return "only unencrypted settings, which WeMailIt never uses";
    case "redirected_elsewhere":
      return "it pointed to another domain, which WeMailIt did not follow";
    case "server_not_public":
      return "a suggested server is on a private network, so it was not used";
  }
}

/** Plain address of a source, for What WeMailIt Tried. */
export function triedAddress(source: LookupSource, domain: string): string {
  return source === "autoconfig_host" ? `autoconfig.${domain}` : `${domain}/.well-known/autoconfig`;
}

/** The host that published the settings, for the found box and D12's line. */
export function sourceHost(source: LookupSource, domain: string): string {
  return source === "autoconfig_host" ? `autoconfig.${domain}` : domain;
}

/** The ticks a found suggestion needs before it can be used. */
export interface LookupConfirm {
  /** I have checked both server names. Always needed. */
  hosts: boolean;
  /** Servers outside the address's domain. */
  elsewhere: boolean;
  /** Servers on a private network (desktop only; the server drops them). */
  notPublic: boolean;
}

export const NO_CONFIRM: LookupConfirm = { hosts: false, elsewhere: false, notPublic: false };

/** Which separate ticks `found` needs. */
export function confirmsNeeded(found: FoundMailSettings): {
  elsewhere: boolean;
  notPublic: boolean;
} {
  const both = [found.imap, found.smtp];
  return {
    elsewhere: both.some((s) => s.place === "elsewhere"),
    notPublic: both.some((s) => s.addresses === "not_public"),
  };
}

/** Whether every tick `found` needs is given. */
export function confirmed(found: FoundMailSettings, c: LookupConfirm): boolean {
  const need = confirmsNeeded(found);
  return c.hosts && (!need.elsewhere || c.elsewhere) && (!need.notPublic || c.notPublic);
}

/** The login name the suggestion names (D8): only when both servers name the same one. */
export function suggestedLogin(found: FoundMailSettings): string | null {
  return found.imap.username !== null && found.imap.username === found.smtp.username
    ? found.imap.username
    : null;
}

/** The servers name a login other than the address, but not the same one. */
export function loginsDiffer(found: FoundMailSettings): boolean {
  return (
    (found.imap.username !== null || found.smtp.username !== null) &&
    found.imap.username !== found.smtp.username
  );
}

/** The form's port-and-security choice for a suggested server. */
export function imapChoice(s: SuggestedServer): "993-tls" | "143-starttls" {
  return s.security === "tls" ? "993-tls" : "143-starttls";
}

export function smtpChoice(s: SuggestedServer): "465-tls" | "587-starttls" {
  return s.security === "tls" ? "465-tls" : "587-starttls";
}

/** Why nothing usable was found, as a title and a sentence (no fallback for these). */
export function stoppedText(lookup: MailSettingsLookup): { title: string; text: string } | null {
  const problems = lookup.tried.map((t) => t.problem);
  if (problems.includes("no_secure_settings"))
    return {
      title: "No Encrypted Settings Found.",
      text: `${lookup.domain} publishes mail settings, but none with TLS or STARTTLS, so WeMailIt does not use them. Ask your mail provider for encrypted settings, or enter them below.`,
    };
  if (problems.includes("redirected_elsewhere"))
    return {
      title: "Settings Not Used.",
      text: `${lookup.domain} sent WeMailIt to another domain for its settings, which WeMailIt does not follow. Enter the settings below; your mail provider can tell you what they are.`,
    };
  if (problems.includes("server_not_public"))
    return {
      title: "Settings Not Used.",
      text: `${lookup.domain} publishes a server on a private network, which WeMailIt does not take from a lookup here. Enter the settings below if that server is right.`,
    };
  return null;
}
