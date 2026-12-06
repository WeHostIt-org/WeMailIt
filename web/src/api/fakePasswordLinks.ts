/**
 * The fake server's Reset WeMailIt Password (design/mockups/admin-password-reset.html):
 * `/admin/people/{id}/password-link*`, the person's public page (`/set-password/*`) and
 * the notice at their next sign-in (`/account/password-link-notice*`). It follows the real
 * server (crates/wemailit-server/src/api/password_links.rs) closely enough for the screens
 * and their tests: administrators only, a fresh proof to make one, never yourself, only
 * people with a WeMailIt password who are not blocked, 10 per administrator per hour and 3
 * per person per day, one open link per person, 24 hours, once, and the same 404 for every
 * link that does not work. Every value is fictional.
 */

import { charCount } from "../setup/web/model.ts";
import type { ActivityAction } from "./peopleTypes.ts";

/** One answer of the fake (as fake.ts). */
export interface PasswordLinkAnswer {
  status: number;
  body?: unknown;
}

/** A person as Reset WeMailIt Password sees them. */
export interface PasswordLinkPerson {
  id: string;
  name: string;
  email: string;
  administrator: boolean;
  hasPassword: boolean;
  blocked: boolean;
  twoStepOn: boolean;
  passkeys: number;
  /** The names of their linked desktop apps. */
  linkedApps: string[];
  /** When a link stopped their password, while it is stopped. */
  stoppedAt: number | null;
}

/** What Reset WeMailIt Password needs from the rest of the fake server. */
export interface PasswordLinkHost {
  now(): number;
  person(id: string): PasswordLinkPerson | null;
  mailcowConnected(): boolean;
  /** Stops the password; ends every session and trusted browser; how many sessions. */
  stopPassword(id: string): number;
  /** Sets the password (clears a stop); ends every session and trusted browser. */
  setPassword(id: string, password: string): number;
  /** A Recent Activity row. */
  audit(actor: string, action: ActivityAction, target: string): void;
}

/** Who is asking. */
export interface PasswordLinkCaller {
  id: string;
  name: string;
  email: string;
  administrator: boolean;
  recovery: boolean;
  proofFresh: boolean;
}

interface FakeLink {
  token: string;
  personId: string;
  madeBy: string;
  madeById: string | null;
  createdAt: number;
  expiresAt: number;
  stoppedPassword: boolean;
  fromRecovery: boolean;
  usedAt: number | null;
  usedIp: string | null;
  usedLabel: string | null;
  noticeSeen: boolean;
  withdrawnAt: number | null;
  withdrawnReason: "withdrawn" | "new_link" | "blocked" | "password_changed" | null;
}

const LINK_SECONDS = 24 * 3600;
const ADMIN_PER_HOUR = 10;
const PERSON_PER_DAY = 3;
const GONE = "This link cannot be used. Ask your administrator for a new one.";

const err = (status: number, code: string, message: string, extra: object = {}) => ({
  status,
  body: { code, message, ...extra },
});
const ok = (body: unknown, status = 200): PasswordLinkAnswer => ({ status, body });

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function notFromRecovery(name: string): string {
  return `${name} is an administrator. Not from the recovery sign-in: sign in normally, or use the server command make-password-link. Nothing changed.`;
}

function firstName(name: string): string {
  return name.split(" ")[0] ?? name;
}

/** The fake's password links; tests may read and change them. */
export class FakePasswordLinks {
  readonly links: FakeLink[] = [];
  /** Anonymous refused page visits (`account.password_link_refused`). */
  refused = 0;
  /** The client address and browser the fake page is used from. */
  pageIp = "203.0.113.24";
  pageLabel = "Firefox On Windows";
  private next = 1;
  private readonly host: PasswordLinkHost;

  constructor(host: PasswordLinkHost) {
    this.host = host;
  }

  private open(personId: string): FakeLink | undefined {
    const now = this.host.now();
    return this.links.find(
      (l) =>
        l.personId === personId && l.usedAt === null && l.withdrawnAt === null && l.expiresAt > now,
    );
  }

  /** Closes every unused link of the person; true when one still worked. */
  withdraw(personId: string, why: NonNullable<FakeLink["withdrawnReason"]>): boolean {
    const live = this.open(personId) !== undefined;
    for (const l of this.links)
      if (l.personId === personId && l.usedAt === null && l.withdrawnAt === null) {
        l.withdrawnAt = this.host.now();
        l.withdrawnReason = why;
      }
    return live;
  }

  /** Block Person and the person's own password change (D9, D12). */
  withdrawFor(personId: string, by: string, why: "blocked" | "password_changed"): void {
    const person = this.host.person(personId);
    if (this.withdraw(personId, why) && person)
      this.host.audit(by, "account.password_link_withdrawn", person.email);
  }

  private refusal(caller: PasswordLinkCaller, p: PasswordLinkPerson) {
    if (p.id === caller.id) return "yourself" as const;
    if (!p.hasPassword) return "no_password" as const;
    if (p.blocked) return "blocked" as const;
    // Security review H1: never for an administrator from the recovery sign-in.
    if (caller.recovery && p.administrator) return "administrator_from_recovery" as const;
    return null;
  }

  private status(caller: PasswordLinkCaller, p: PasswordLinkPerson): unknown {
    const open = this.open(p.id);
    return {
      id: p.id,
      name: p.name,
      email: p.email,
      administrator: p.administrator,
      twoStepOn: p.twoStepOn,
      refused: this.refusal(caller, p),
      openLink: open
        ? {
            createdAt: open.createdAt,
            expiresAt: open.expiresAt,
            madeBy: open.madeBy,
            stoppedPassword: open.stoppedPassword,
          }
        : null,
      passwordStoppedAt: p.stoppedAt,
      linkedDesktopApps: p.linkedApps.length,
      linkedDesktopAppNames: caller.recovery ? null : p.linkedApps,
      passkeys: p.passkeys,
      mailcowConnected: this.host.mailcowConnected(),
      recovery: caller.recovery,
    };
  }

  /** `/admin/people/{id}/password-link` and `…/withdraw`. */
  adminRoute(
    method: string,
    path: string,
    body: unknown,
    caller: PasswordLinkCaller,
  ): PasswordLinkAnswer {
    if (!caller.administrator) return err(403, "forbidden", "Only administrators can do this.");
    const parts = path.split("/").slice(3); // [id, "password-link", "withdraw"?]
    const person = this.host.person(decodeURIComponent(parts[0] ?? ""));
    const now = this.host.now();
    if (method === "GET" && parts.length === 2) {
      if (!person) return err(404, "not_found", "No such person.");
      return ok(this.status(caller, person));
    }
    if (method === "POST" && parts.length === 3 && parts[2] === "withdraw") {
      // Security review M1: from the recovery sign-in, a fresh proof and never an
      // administrator or yourself.
      if (caller.recovery && !caller.proofFresh)
        return err(403, "confirm_required", "Confirm it is you first.");
      if (!person) return err(404, "not_found", "No such person.");
      if (caller.recovery && person.id === caller.id)
        return err(
          409,
          "conflict",
          "Not from the recovery sign-in for your own account. Nothing changed.",
        );
      if (caller.recovery && person.administrator)
        return err(409, "conflict", notFromRecovery(person.name));
      if (!this.withdraw(person.id, "withdrawn"))
        return err(409, "conflict", `There is no open password link for ${person.name}.`);
      this.host.audit(caller.email, "account.password_link_withdrawn", person.email);
      return { status: 204 };
    }
    if (method !== "POST" || parts.length !== 2)
      return err(404, "not_found", "No such API endpoint");
    if (!caller.proofFresh) return err(403, "confirm_required", "Confirm it is you first.");
    const input = isObject(body) ? body : {};
    const reason = typeof input.reason === "string" ? input.reason.trim() : "";
    if (charCount(reason) > 200 || /\p{Cc}/u.test(reason))
      return err(422, "validation_failed", "Some values need attention.", {
        fields: [
          { field: "reason", code: "invalid", message: "Use at most 200 characters on one line." },
        ],
      });
    if (!person) return err(404, "not_found", "No such person.");
    switch (this.refusal(caller, person)) {
      case "yourself":
        return err(
          409,
          "conflict",
          "You cannot make a password link for yourself. Change your own password in Account Security.",
        );
      case "no_password":
        return err(
          409,
          "conflict",
          `${person.name} has no WeMailIt password: they sign in with their mailbox password or single sign-on. Nothing was made.`,
        );
      case "blocked":
        return err(
          409,
          "conflict",
          `${person.name} is blocked, so no link was made. Unblock ${firstName(person.name)} first.`,
        );
      case "administrator_from_recovery":
        return err(409, "conflict", notFromRecovery(person.name));
      case null:
        break;
    }
    const byAdmin = this.links.filter((l) => l.madeById === caller.id && l.createdAt > now - 3600);
    if (byAdmin.length >= ADMIN_PER_HOUR) {
      const oldest = Math.min(...byAdmin.map((l) => l.createdAt));
      return err(
        429,
        "rate_limited",
        `You have made ${String(ADMIN_PER_HOUR)} password links in the last hour. Nothing was made.`,
        { retryAfterSeconds: Math.max(1, oldest + 3600 - now) },
      );
    }
    const forPerson = this.links.filter(
      (l) => l.personId === person.id && l.madeById !== null && l.createdAt > now - 86_400,
    );
    if (forPerson.length >= PERSON_PER_DAY) {
      const oldest = Math.min(...forPerson.map((l) => l.createdAt));
      return err(
        429,
        "rate_limited",
        `${String(PERSON_PER_DAY)} password links were made for ${person.name} in the last day. Nothing was made.`,
        { retryAfterSeconds: Math.max(1, oldest + 86_400 - now) },
      );
    }
    if (this.withdraw(person.id, "new_link"))
      this.host.audit(caller.email, "account.password_link_withdrawn", person.email);
    const stop = input.stopCurrentPassword !== false;
    if (stop) this.host.stopPassword(person.id);
    const token = `fake-password-link-${String(this.next)}`.padEnd(43, "x");
    this.next += 1;
    this.links.push({
      token,
      personId: person.id,
      madeBy: caller.name,
      madeById: caller.id,
      createdAt: now,
      expiresAt: now + LINK_SECONDS,
      stoppedPassword: stop,
      fromRecovery: caller.recovery,
      usedAt: null,
      usedIp: null,
      usedLabel: null,
      noticeSeen: false,
      withdrawnAt: null,
      withdrawnReason: null,
    });
    this.host.audit(caller.email, "account.password_link_made", person.email);
    return ok({
      linkToken: token,
      expiresAt: now + LINK_SECONDS,
      passwordStopped: stop,
      linkBase: null,
    });
  }

  private live(token: unknown): { link: FakeLink; person: PasswordLinkPerson } | null {
    if (typeof token !== "string") return null;
    const now = this.host.now();
    const link = this.links.find((l) => l.token === token);
    if (!link || link.usedAt !== null || link.withdrawnAt !== null || link.expiresAt <= now)
      return null;
    const person = this.host.person(link.personId);
    if (!person || person.blocked || !person.hasPassword) return null;
    if (link.fromRecovery && person.administrator) return null;
    return { link, person };
  }

  private gone(): PasswordLinkAnswer {
    this.refused += 1;
    return err(404, "not_found", GONE);
  }

  /** `POST /set-password/check` and `/set`: public, the link is the only credential. */
  publicRoute(method: string, path: string, body: unknown): PasswordLinkAnswer {
    const input = isObject(body) ? body : {};
    if (method === "POST" && path === "/set-password/check") {
      const found = this.live(input.token);
      if (!found) return this.gone();
      return ok({ email: found.person.email, expiresAt: found.link.expiresAt });
    }
    if (method === "POST" && path === "/set-password/set") {
      const found = this.live(input.token);
      if (!found) return this.gone();
      const password = typeof input.password === "string" ? input.password : "";
      const problem =
        charCount(password) < 12
          ? "Use at least 12 characters."
          : charCount(password) > 256
            ? "Use at most 256 characters."
            : password.trim().toLowerCase() === found.person.email
              ? "The password cannot be your email address."
              : null;
      if (problem)
        return err(422, "validation_failed", "Some values need attention.", {
          fields: [{ field: "password", code: "policy", message: problem }],
        });
      const now = this.host.now();
      found.link.usedAt = now;
      found.link.usedIp = this.pageIp;
      found.link.usedLabel = this.pageLabel;
      this.host.setPassword(found.person.id, password);
      this.host.audit(found.person.email, "account.password_set_by_link", found.person.email);
      return { status: 204 };
    }
    return err(404, "not_found", "No such API endpoint");
  }

  /** `GET /account/password-link-notice` and `POST …/dismiss`. */
  noticeRoute(method: string, path: string, personId: string): PasswordLinkAnswer {
    const link = this.links
      .filter((l) => l.personId === personId && l.usedAt !== null && !l.noticeSeen)
      .sort((a, b) => (b.usedAt ?? 0) - (a.usedAt ?? 0))[0];
    if (method === "GET" && path === "/account/password-link-notice") {
      const person = this.host.person(personId);
      return ok({
        notice: link
          ? {
              madeBy: link.madeBy,
              madeAt: link.createdAt,
              setAt: link.usedAt,
              fromLabel: link.usedLabel,
              fromIp: link.usedIp,
              passkeys: person?.passkeys ?? 0,
            }
          : null,
      });
    }
    if (method === "POST" && path === "/account/password-link-notice/dismiss") {
      for (const l of this.links)
        if (l.personId === personId && l.usedAt !== null) l.noticeSeen = true;
      return { status: 204 };
    }
    return err(404, "not_found", "No such API endpoint");
  }
}
