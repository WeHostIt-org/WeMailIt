/**
 * The fake server's side of your own links (people-and-devices.html, views 1 and 2):
 * `/account/mailbox*`, `/account/sign-in-methods` and `/account/sso/*`. It follows the
 * server's rules (see crates/wemailit-server/src/api/links.rs) closely enough for the
 * pages: only a WeMailIt-password session links, the fake "mail server" accepts
 * `FAKE_LINK_PASSWORD` only, the address of another person is refused only after the
 * password was accepted, Unlink hides the mailbox and a new link shows it again.
 */

import type { LinkedMailbox, MailboxLink } from "./peopleTypes.ts";

/** The only mailbox password the fake mail server accepts for Link Mailbox. */
export const FAKE_LINK_PASSWORD = "fake-mailbox-password";

export interface LinksAnswer {
  status: number;
  body?: unknown;
}

/** Who asks, as the fake server knows them. */
export interface LinksCaller {
  email: string;
  administrator: boolean;
  /** `local_accounts`, `mailbox_login`, `single_sign_on`… */
  method: string;
  recovery: boolean;
  proofFresh: boolean;
  hasPassword: boolean;
  passwordSignInOn: boolean;
  mailboxLoginOn: boolean;
  /** Mailbox Login's allowed domains: Link Mailbox follows them even while it is off. */
  allowedDomains: string[];
  /** Single sign-on is on (the setting). */
  ssoOn: boolean;
  ssoProviders: { id: string; name: string }[];
  administratorsMayUseSso: boolean;
  /** Link To Me (fakeMailcow.ts): `administratorMailboxes` and `openedBy`. */
  linkToMe: Pick<MailboxLink, "administratorMailboxes" | "openedBy">;
  /** Every other person's WeMailIt address. */
  otherAddresses: string[];
  /**
   * Confirm It Is You for linking single sign-on, as the server checks it: the WeMailIt
   * password, and the code when two-step verification is on. `null` when it is right.
   */
  checkLinkProof: (password: unknown, code: unknown) => LinksAnswer | null;
}

interface FakeMailbox extends LinkedMailbox {
  owner: string;
  hidden: boolean;
}

function ok(body: unknown): LinksAnswer {
  return { status: 200, body };
}

function err(status: number, code: string, message: string, extra?: object): LinksAnswer {
  return { status, body: { code, message, ...extra } };
}

function field(name: string, code: string, message: string): LinksAnswer {
  return err(422, "validation_failed", "Some values need attention.", {
    fields: [{ field: name, code, message }],
  });
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function same(a: string, b: string): boolean {
  return a.trim().toLowerCase() === b.trim().toLowerCase();
}

export class FakeLinks {
  /** The administrator's Mail Server; null: none set up. Tests change it. */
  mailServer: { host: string; port: number } | null = { host: "mail.example.test", port: 993 };
  /** Tests: the mail server cannot be reached. */
  mailServerDown = false;
  readonly mailboxes: FakeMailbox[] = [];
  /** Provider ids linked, by address. */
  readonly ssoLinks = new Map<string, Set<string>>();
  /** When each link was made, by `address\nprovider`. */
  private readonly ssoLinkedAt = new Map<string, number>();
  /** Audit actions, newest last. */
  readonly audit: { actor: string; action: string }[] = [];
  private nextAccount = 100;

  constructor(private readonly clock: () => number) {}

  route(method: string, path: string, body: unknown, caller: LinksCaller): LinksAnswer {
    const input = isObject(body) ? body : {};
    const parts = path.split("/").slice(2); // ["mailbox", "101", "unlink"]
    if (method === "GET" && path === "/account/mailbox") return ok(this.mailboxBody(caller));
    if (method === "POST" && path === "/account/mailbox") return this.link(caller, input);
    if (parts[0] === "mailbox" && parts.length === 3) {
      const id = decodeURIComponent(parts[1] ?? "");
      if (method === "PUT" && parts[2] === "password") return this.replace(caller, id, input);
      if (method === "POST" && parts[2] === "unlink") return this.unlink(caller, id);
    }
    if (method === "GET" && path === "/account/sign-in-methods") return ok(this.methods(caller));
    if (parts[0] === "sso" && parts.length === 3 && method === "POST") {
      const id = decodeURIComponent(parts[1] ?? "");
      if (parts[2] === "link") return this.linkSso(caller, id, input);
      if (parts[2] === "unlink") return this.unlinkSso(caller, id);
    }
    return err(404, "not_found", "No such API endpoint");
  }

  private shown(caller: LinksCaller): FakeMailbox[] {
    return this.mailboxes.filter((m) => m.owner === caller.email && !m.hidden);
  }

  private view(m: FakeMailbox): LinkedMailbox {
    return {
      accountId: m.accountId,
      email: m.email,
      main: m.main,
      passwordSaved: m.passwordSaved,
      linkedAt: m.linkedAt,
      singleSignOn: false,
    };
  }

  private mailboxBody(caller: LinksCaller): unknown {
    return {
      address: caller.email,
      administrator: caller.administrator,
      mailServer: this.mailServer,
      allowedDomains: caller.allowedDomains,
      canLink: caller.method === "local_accounts" && !caller.recovery,
      mailboxes: this.mailServer ? this.shown(caller).map((m) => this.view(m)) : [],
      ...caller.linkToMe,
    };
  }

  private passwordSession(caller: LinksCaller, what: string): LinksAnswer | null {
    return caller.method === "local_accounts" && !caller.recovery
      ? null
      : err(
          403,
          "forbidden",
          `${what} while signed in with your WeMailIt password. Sign out and sign in with it, then try again.`,
        );
  }

  private check(password: unknown): LinksAnswer | null {
    if (typeof password !== "string" || password === "")
      return field("password", "required", "Enter the mailbox password.");
    if (this.mailServerDown)
      return err(
        502,
        "mail_server_unavailable",
        "The mail server could not be reached. Nothing was saved. Try again in a few minutes.",
      );
    if (password !== FAKE_LINK_PASSWORD)
      return err(
        422,
        "mail_authentication_failed",
        "The mail server did not accept this password. Check it and try again. Nothing was saved.",
      );
    return null;
  }

  private confirmRequired(): LinksAnswer {
    return err(403, "confirm_required", "Confirm it is you first.");
  }

  private link(caller: LinksCaller, input: Record<string, unknown>): LinksAnswer {
    const refused = this.passwordSession(caller, "Link your mailbox");
    if (refused) return refused;
    if (!caller.proofFresh) return this.confirmRequired();
    if (!this.mailServer)
      return err(
        409,
        "conflict",
        "Your administrator has not set up a mail server yet. Nothing was saved.",
      );
    const email = typeof input.email === "string" ? input.email.trim() : "";
    const at = email.lastIndexOf("@");
    if (at < 1 || at === email.length - 1)
      return field("email", "invalid", "Enter an email address.");
    const domain = email.slice(at + 1);
    if (caller.allowedDomains.length > 0 && !caller.allowedDomains.some((d) => same(d, domain)))
      return field(
        "email",
        "domain_not_allowed",
        `This server links mailboxes at ${caller.allowedDomains.join(", ")} only.`,
      );
    if (caller.administrator && !same(email, caller.email))
      return field(
        "email",
        "not_own_address",
        "Administrators can link only the mailbox with their own WeMailIt address.",
      );
    // As the server: an empty password is asked for before "already linked".
    if (typeof input.password !== "string" || input.password === "")
      return field("password", "required", "Enter the mailbox password.");
    if (this.shown(caller).length > 0)
      return err(
        409,
        "conflict",
        "You already have a linked mailbox. More mailboxes later, with the same form.",
      );
    const problem = this.check(input.password);
    if (problem) return problem;
    if (caller.otherAddresses.some((a) => same(a, email)))
      return err(
        409,
        "conflict",
        "This mailbox belongs to another WeMailIt account. Nothing was saved.",
      );
    const now = this.clock();
    let mailbox = this.mailboxes.find((m) => m.owner === caller.email && same(m.email, email));
    const shownAgain = mailbox?.hidden === true;
    if (mailbox) Object.assign(mailbox, { hidden: false, passwordSaved: true, linkedAt: now });
    else {
      mailbox = {
        owner: caller.email,
        accountId: String(this.nextAccount++),
        email: email.toLowerCase(),
        main: same(email, caller.email),
        passwordSaved: true,
        linkedAt: now,
        hidden: false,
        singleSignOn: false,
      };
      this.mailboxes.push(mailbox);
    }
    this.audit.push({ actor: caller.email, action: "mail.mailbox_linked" });
    return ok({ mailbox: this.view(mailbox), shownAgain });
  }

  private own(caller: LinksCaller, id: string): FakeMailbox | undefined {
    return this.shown(caller).find((m) => m.accountId === id);
  }

  private replace(caller: LinksCaller, id: string, input: Record<string, unknown>): LinksAnswer {
    const refused = this.passwordSession(caller, "Replace the mailbox password");
    if (refused) return refused;
    const mailbox = this.own(caller, id);
    if (!mailbox) return err(404, "not_found", "Not found.");
    const problem = this.check(input.password);
    if (problem) return problem;
    mailbox.passwordSaved = true;
    this.audit.push({ actor: caller.email, action: "mail.password_replaced" });
    return { status: 204 };
  }

  private unlink(caller: LinksCaller, id: string): LinksAnswer {
    if (caller.recovery) return err(403, "forbidden", "This sign-in cannot change your own links.");
    const mailbox = this.own(caller, id);
    if (!mailbox) return err(404, "not_found", "Not found.");
    if (!caller.proofFresh) return this.confirmRequired();
    Object.assign(mailbox, { hidden: true, passwordSaved: false });
    this.audit.push({ actor: caller.email, action: "mail.mailbox_unlinked" });
    return { status: 204 };
  }

  private linked(email: string): Set<string> {
    let set = this.ssoLinks.get(email);
    if (!set) {
      set = new Set();
      this.ssoLinks.set(email, set);
    }
    return set;
  }

  private methods(caller: LinksCaller): unknown {
    const linked = this.linked(caller.email);
    return {
      address: caller.email,
      administrator: caller.administrator,
      hasPassword: caller.hasPassword,
      passwordSignInOn: caller.passwordSignInOn,
      mailboxLoginOn: caller.mailboxLoginOn,
      linkedMailbox: this.mailServer ? (this.shown(caller)[0]?.email ?? null) : null,
      ssoOn: caller.ssoOn,
      administratorsMayUseSso: caller.administratorsMayUseSso,
      canLink: caller.method === "local_accounts" && !caller.recovery,
      // As the server: a linked provider is listed even while single sign-on is off.
      providers: caller.ssoProviders
        .filter((p) => caller.ssoOn || linked.has(p.id))
        .map((p) => ({
          id: p.id,
          name: p.name,
          linked: linked.has(p.id),
          linkedAt: linked.has(p.id)
            ? (this.ssoLinkedAt.get(`${caller.email}\n${p.id}`) ?? this.clock())
            : null,
          lastUsedAt: null,
        })),
    };
  }

  /**
   * As the server, then the provider: the fake has no provider, so a start that the
   * server would let through links at once and answers with the page it comes back to.
   */
  private linkSso(caller: LinksCaller, id: string, input: Record<string, unknown>): LinksAnswer {
    const refused = this.passwordSession(caller, "Link single sign-on");
    if (refused) return refused;
    if (!caller.ssoOn || !caller.ssoProviders.some((p) => p.id === id))
      return err(404, "not_found", "Not found.");
    if (caller.administrator && !caller.administratorsMayUseSso)
      return err(
        403,
        "forbidden",
        "Administrators do not use single sign-on on this server. Sign in with your WeMailIt password.",
      );
    const linked = this.linked(caller.email);
    if (linked.has(id))
      return err(409, "conflict", "Your account is already linked to this provider.");
    // Confirm It Is You in the request: the password, and the code when two-step is on.
    const proof = caller.checkLinkProof(input.password, input.code);
    if (proof) return proof;
    linked.add(id);
    this.ssoLinkedAt.set(`${caller.email}\n${id}`, this.clock());
    this.audit.push({ actor: caller.email, action: "sso.self_linked" });
    return ok({ url: "/settings/sign-in-methods?sso=linked" });
  }

  private unlinkSso(caller: LinksCaller, id: string): LinksAnswer {
    if (caller.recovery) return err(403, "forbidden", "This sign-in cannot change your own links.");
    const linked = this.linked(caller.email);
    if (!linked.has(id)) return err(404, "not_found", "Not found.");
    // As the server: only ways in that work now count.
    const password = caller.passwordSignInOn && caller.hasPassword;
    const otherLink =
      caller.ssoOn &&
      (!caller.administrator || caller.administratorsMayUseSso) &&
      [...linked].some((p) => p !== id && caller.ssoProviders.some((x) => x.id === p));
    const mailboxLogin =
      caller.mailboxLoginOn &&
      !caller.administrator &&
      this.mailServer !== null &&
      this.shown(caller).some((m) => m.main);
    if (!password && !otherLink && !mailboxLogin)
      return err(
        409,
        "conflict",
        "This is your only way to sign in. Set a WeMailIt password first, or ask your administrator.",
      );
    if (!caller.proofFresh) return this.confirmRequired();
    linked.delete(id);
    this.ssoLinkedAt.delete(`${caller.email}\n${id}`);
    this.audit.push({ actor: caller.email, action: "sso.self_unlinked" });
    return { status: 204 };
  }
}
