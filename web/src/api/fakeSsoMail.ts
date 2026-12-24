/**
 * The fake server's side of mail for people who sign in with single sign-on
 * (design/mockups/single-sign-on-mail.html): `/account/single-sign-on-mailbox*` and the
 * Mail column of the Single Sign-On page. It follows the server's rules (see
 * crates/wemailit-server/src/store/sso_mail.rs) closely enough for the pages. Tests put
 * what Mailcow would find into `people`.
 */

import type { OwnSsoMailbox } from "./peopleTypes.ts";
import type { MailAccess, SsoMailcow, SsoMailState, SsoPersonMail } from "./types.ts";

export interface SsoMailAnswer {
  status: number;
  body?: unknown;
}

/** What is known of one person's mailbox. */
export interface FakeSsoMailbox {
  state: SsoMailState;
  reason?: string;
  at?: number;
  by?: "automatic" | "administrator" | "person" | "ended";
  byName?: string;
  other?: { id: string; name: string };
  addressVerified?: boolean;
}

const ok = (body: unknown): SsoMailAnswer => ({ status: 200, body });

export class FakeSsoMail {
  /** Whether WeMailIt can connect mailboxes in Mailcow. */
  mailcow: SsoMailcow = "ready";
  /** By address. */
  readonly people = new Map<string, FakeSsoMailbox>();
  /** What a look in Mailcow finds, by address; the mailbox is there when left out. */
  readonly finds = new Map<string, FakeSsoMailbox>();
  /** How often a person's page asked to look. */
  checks = 0;

  constructor(private readonly clock: () => number) {}

  private of(email: string): FakeSsoMailbox {
    return this.people.get(email) ?? { state: "not_checked" };
  }

  /** The Mail column. */
  person(email: string): SsoPersonMail | null {
    const m = this.of(email);
    if (m.state === "none") return null;
    return {
      state: m.state,
      reason: m.reason ?? null,
      mailbox: email,
      at: m.at ?? null,
      by: m.by ?? null,
      byName: m.byName ?? null,
      other: m.other ?? null,
      addressVerified: m.addressVerified ?? false,
      canConnect: ["waiting", "off", "stopped", "unavailable", "disconnected"].includes(m.state),
    };
  }

  connect(email: string, by: "automatic" | "administrator" | "person", byName?: string): void {
    this.people.set(email, {
      state: "connected",
      at: this.clock(),
      by,
      ...(byName === undefined ? {} : { byName }),
    });
  }

  /** False: none is connected. */
  disconnect(email: string, by: "administrator" | "person", byName?: string): boolean {
    const was = this.of(email);
    // An administrator also makes the person's own Disconnect final.
    const final = by === "administrator" && was.state === "disconnected" && was.by !== by;
    if (!["connected", "stopped"].includes(was.state) && !final) return false;
    this.people.set(email, {
      state: "disconnected",
      reason: `disconnected_by_${by}`,
      at: this.clock(),
      by,
      ...(byName === undefined ? {} : { byName }),
    });
    return true;
  }

  private view(email: string, providerName: string): OwnSsoMailbox {
    const m = this.of(email);
    const connected = m.state === "connected" || m.state === "stopped";
    const ended = m.state === "disconnected";
    return {
      state: m.state,
      address: email,
      providerName,
      connectedAt: connected ? (m.at ?? null) : null,
      disconnectedAt: ended ? (m.at ?? null) : null,
      disconnectedByYou: ended && m.by === "person",
      canConnect: m.state === "stopped" || (ended && m.by !== "administrator"),
    };
  }

  /** `provider`: the one the person signs in with; null without single sign-on. */
  route(
    method: string,
    path: string,
    email: string,
    recovery: boolean,
    provider: { name: string; mailAccess: MailAccess } | null,
  ): SsoMailAnswer {
    const action = path.split("/")[3];
    if (recovery)
      return {
        status: 403,
        body: {
          code: "forbidden",
          message: "The recovery sign-in cannot open mail. Sign in normally to read your mail.",
        },
      };
    if (provider === null)
      return ok({
        state: "none",
        address: email,
        providerName: null,
        connectedAt: null,
        disconnectedAt: null,
        disconnectedByYou: false,
        canConnect: false,
      } satisfies OwnSsoMailbox);
    if (method === "GET" && action === undefined) return ok(this.view(email, provider.name));
    if (method === "POST" && action === "check") {
      this.checks += 1;
      this.check(email, provider.mailAccess);
      return ok(this.view(email, provider.name));
    }
    if (method === "POST" && action === "connect") {
      if (this.view(email, provider.name).canConnect) this.connect(email, "person");
      return ok(this.view(email, provider.name));
    }
    if (method === "POST" && action === "disconnect")
      return this.disconnect(email, "person")
        ? ok(this.view(email, provider.name))
        : {
            status: 404,
            body: {
              code: "not_found",
              message: "No mailbox is connected through single sign-on.",
            },
          };
    return { status: 404, body: { code: "not_found", message: "No such API endpoint" } };
  }

  private check(email: string, access: MailAccess): void {
    if (["none", "connected", "stopped", "disconnected"].includes(this.of(email).state)) return;
    const found = this.finds.get(email);
    if (access === "off") this.people.set(email, { state: "off", reason: "off" });
    else if (found) this.people.set(email, found);
    else if (access === "ask")
      this.people.set(email, { state: "waiting", reason: "ask_an_administrator" });
    else if (this.mailcow !== "ready")
      this.people.set(email, { state: "waiting", reason: this.mailcow });
    else this.connect(email, "automatic");
  }
}
