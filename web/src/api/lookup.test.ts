import { describe, expect, it } from "vitest";

import {
  confirmed,
  confirmsNeeded,
  emailDomain,
  lookingUpText,
  loginsDiffer,
  mayTryMailcowLayout,
  NO_CONFIRM,
  parseMailSettingsLookup,
  stoppedText,
  suggestedLogin,
} from "./lookup.ts";
import type { FoundMailSettings, MailSettingsLookup, SuggestedServer } from "./types.ts";

const server = (host: string, extra: Partial<SuggestedServer> = {}): SuggestedServer => ({
  host,
  port: 993,
  security: "tls",
  place: "in_domain",
  addresses: "public",
  username: null,
  ...extra,
});

const found = (imap: SuggestedServer, smtp: SuggestedServer): FoundMailSettings => ({
  source: "autoconfig_host",
  sourceAddress: "https://autoconfig.example.com/mail/config-v1.1.xml",
  imap,
  smtp: { ...smtp, port: 465 },
  refused: 0,
});

describe("account setup from an email address: helpers", () => {
  it("reads the domain of an address", () => {
    expect(emailDomain(" priya@Example.COM ")).toBe("example.com");
    expect(emailDomain("no-at-sign")).toBe("");
    // CR L4: in ASCII, as the lookup's answer and the hosts are named.
    expect(emailDomain("zoe@Bücher.Example")).toBe("xn--bcher-kva.example");
    expect(lookingUpText("example.com")).toBe(
      "Asking autoconfig.example.com for the mail settings of example.com, then its web site if it has none…",
    );
  });

  it("needs the host tick always, and separate ticks for elsewhere and private servers", () => {
    const plain = found(server("mail.example.com"), server("mail.example.com"));
    expect(confirmsNeeded(plain)).toEqual({ elsewhere: false, notPublic: false });
    expect(confirmed(plain, NO_CONFIRM)).toBe(false);
    expect(confirmed(plain, { ...NO_CONFIRM, hosts: true })).toBe(true);

    const odd = found(
      server("imap.provider.example.net", { place: "elsewhere" }),
      server("mail.example.com", { addresses: "not_public" }),
    );
    expect(confirmsNeeded(odd)).toEqual({ elsewhere: true, notPublic: true });
    expect(confirmed(odd, { hosts: true, elsewhere: true, notPublic: false })).toBe(false);
    expect(confirmed(odd, { hosts: true, elsewhere: false, notPublic: true })).toBe(false);
    expect(confirmed(odd, { hosts: false, elsewhere: true, notPublic: true })).toBe(false);
    expect(confirmed(odd, { hosts: true, elsewhere: true, notPublic: true })).toBe(true);
  });

  it("fills a login name only when both servers name the same one (D8)", () => {
    const same = found(
      server("a.example.com", { username: "dana" }),
      server("a.example.com", { username: "dana" }),
    );
    expect(suggestedLogin(same)).toBe("dana");
    expect(loginsDiffer(same)).toBe(false);
    const differ = found(server("a.example.com", { username: "dana" }), server("a.example.com"));
    expect(suggestedLogin(differ)).toBeNull();
    expect(loginsDiffer(differ)).toBe(true);
  });

  it("falls back to the Mailcow layout only when nothing was published (D1)", () => {
    const lookup = (problems: MailSettingsLookup["tried"][number]["problem"][]) => ({
      domain: "example.com",
      found: null,
      tried: problems.map((problem) => ({ source: "autoconfig_host" as const, problem })),
    });
    expect(mayTryMailcowLayout(lookup(["not_published", "unreachable"]))).toBe(true);
    expect(mayTryMailcowLayout(lookup(["timed_out", "too_large", "not_settings"]))).toBe(true);
    for (const stop of [
      "no_secure_settings",
      "redirected_elsewhere",
      "server_not_public",
    ] as const) {
      expect(mayTryMailcowLayout(lookup(["not_published", stop]))).toBe(false);
      expect(stoppedText(lookup([stop]))).not.toBeNull();
    }
    expect(stoppedText(lookup(["not_published"]))).toBeNull();
  });

  it("refuses answers that are not lookups", () => {
    const ok = {
      domain: "example.com",
      found: found(server("mail.example.com"), server("mail.example.com")),
      tried: [],
    };
    expect(parseMailSettingsLookup(ok)).not.toBeNull();
    expect(parseMailSettingsLookup({ ...ok, domain: "" })).toBeNull();
    expect(
      parseMailSettingsLookup({ ...ok, tried: [{ source: "srv", problem: "refused" }] }),
    ).toBeNull();
    const bad = (patch: Partial<SuggestedServer>) =>
      parseMailSettingsLookup({
        ...ok,
        found: { ...ok.found, imap: { ...ok.found.imap, ...patch } },
      });
    expect(bad({ port: 110 })).toBeNull();
    expect(bad({ security: "plain" as never })).toBeNull();
    expect(bad({ host: "bücher.example" })).toBeNull();
    expect(bad({ place: "nearby" as never })).toBeNull();
    expect(bad({ username: "two words" })).toBeNull();
    // Sec L6: each security only with its own port.
    expect(bad({ port: 143 })).toBeNull();
    expect(bad({ port: 143, security: "starttls" })).not.toBeNull();
    expect(bad({ port: 993, security: "starttls" })).toBeNull();
    const smtp = (patch: Partial<SuggestedServer>) =>
      parseMailSettingsLookup({
        ...ok,
        found: { ...ok.found, smtp: { ...ok.found.smtp, ...patch } },
      });
    expect(smtp({ port: 587, security: "starttls" })).not.toBeNull();
    expect(smtp({ port: 587, security: "tls" })).toBeNull();
    expect(smtp({ port: 465, security: "starttls" })).toBeNull();
    expect(smtp({ port: 993, security: "tls" })).toBeNull();
  });
});
