/**
 * The fake server's Mailcow control (`/admin/mailcow/*` and `/mailbox-password/*`), as
 * `wemailit-server`'s `api/mailcow.rs`: the same checks in the same order, the same error
 * codes, and a pretend Mailcow behind it. Used by `fake.ts` for tests and for UI work
 * without a server. Nothing here is ever deleted: like the server, there is no such route.
 *
 * Keys the pretend Mailcow knows: anything starting with `ro-` is a read-only key, `bad-`
 * is refused (`wrong_key`), `deny-` is refused for this server's address, `slow-` gets no
 * answer in time; any other key is read-write.
 */

import type {
  AppProtocol,
  ChangeEntry,
  KeyAccess,
  KeyRefusal,
  LinkToMe,
  LogKind,
  MailboxState,
  MailcowAlias,
  MailcowAppPassword,
  MailcowDomain,
  MailcowMailbox,
  MailcowStatus,
  Protocols,
  QuarantineItem,
  QueueItem,
  SpecialTarget,
} from "./mailcow.ts";
import type {
  MailcowFailure as PeopleMailcowFailure,
  MailcowState as PeopleMailcowState,
} from "./peopleTypes.ts";
import type { FieldProblem } from "./types.ts";

/** A mailbox as People reads it. */
export interface PeopleMailbox {
  address: string;
  name: string;
  createdAt: number | null;
  signInBlocked: boolean;
  turnedOff: boolean;
}

interface Answer {
  status: number;
  body?: unknown;
  headers?: Record<string, string>;
}

const ok = (body: unknown): Answer => ({ status: 200, body });

const err = (
  status: number,
  code: string,
  message: string,
  extra: { fields?: FieldProblem[]; retryAfterSeconds?: number } = {},
): Answer => ({
  status,
  body: { code, message, ...extra },
  ...(extra.retryAfterSeconds === undefined
    ? {}
    : { headers: { "Retry-After": String(extra.retryAfterSeconds) } }),
});

const invalid = (field: string, code: string, message: string): Answer =>
  err(422, "validation_failed", "Some values need attention.", {
    fields: [{ field, code, message }],
  });

const badBody = (): Answer =>
  err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Only `keys` (and the required ones present). */
function fieldsOnly(
  body: unknown,
  keys: string[],
  required: string[] = [],
): body is Record<string, unknown> {
  return (
    isObject(body) &&
    Object.keys(body).every((k) => keys.includes(k)) &&
    required.every((k) => k in body)
  );
}

const GB = 1024 ** 3;
const MIB = 1024 ** 2;
const LINK_SECONDS = 86_400;
/** As the server's guard: after this many refusals in 10 minutes it pauses. */
const MAX_REFUSALS = 3;

/** Who is asking (from the fake's session). */
export interface MailcowCaller {
  email: string;
  administrator: boolean;
  recovery: boolean;
  /** A fresh Confirm It Is You (`confirmedUntil` in the future). */
  proofOk: boolean;
  /** The session, for "confirmed for Mailcow in this session". */
  sessionId: string;
}

export interface MailcowPerson {
  id: string;
  name: string;
  email: string;
  administrator: boolean;
}

/** What the fake server lends the Mailcow part. */
export interface FakeMailcowHost {
  now(): number;
  people(): MailcowPerson[];
  /** The mailboxes people linked with their password: the person's address and the mailbox. */
  linkedMailboxes(): { owner: string; email: string }[];
  /** Uses up the session's Confirm It Is You (Link To Me). */
  useUpProof(sessionId: string): void;
  /** Adds a person with role User and no password; returns why not, or null. */
  addPerson(name: string, email: string): string | null;
}

/**
 * What the next contacts with the pretend Mailcow meet, one per contact (tests):
 * `unreachable` (no connection), `timeout`, `refusedKey` (401), `lost` (a change is made
 * but its answer is lost: the outcome is unknown), `refused` (200 with `danger`).
 */
export type FakeMailcowTrouble = "unreachable" | "timeout" | "refusedKey" | "lost" | "refused";

interface Connection {
  address: string;
  key: string;
  keyAccess: KeyAccess;
  changesAllowed: boolean;
  keySavedAt: number;
  keyTestedAt: number;
  keyRefused: { at: number; reason: KeyRefusal } | null;
  lastContactAt: number | null;
  mailcowVersion: string | null;
}

interface Box {
  address: string;
  name: string;
  state: MailboxState;
  quotaBytes: number;
  usedBytes: number;
  messages: number;
  lastSignIn: { service: string; at: number }[];
  protocols: Protocols;
}

/** A Link To Me link: `stopped`: the mail server no longer accepts its app password. */
interface AdministratorLink {
  owner: string;
  mailbox: string;
  accountId: string;
  linkedAt: number;
  appPasswordId: number;
  stopped: boolean;
}

interface Link {
  mailbox: string;
  expiresAt: number;
  blocked: boolean;
  used: boolean;
}

const ALL_ON: Protocols = {
  imap: true,
  pop3: false,
  smtp: true,
  sieve: true,
  sogo: true,
  eas: false,
  dav: true,
};

export class FakeMailcow {
  /** The Mail Server from First Time Setup (a Mailcow), and whether its key was saved. */
  suggestedAddress: string | null = "https://mail.example.test";
  setupKey = "rw-setup-key";
  connection: Connection | null = null;
  /** Tests: what the next contacts with Mailcow meet. */
  readonly nextTroubles: FakeMailcowTrouble[] = [];
  /** Tests: every request that reached the pretend Mailcow (`get`, `add` or `edit`). */
  readonly mailcowCalls: string[] = [];
  readonly changes: ChangeEntry[] = [];
  readonly mailboxes: Box[];
  readonly aliases: MailcowAlias[];
  readonly domains: MailcowDomain[];
  readonly appPasswords = new Map<string, MailcowAppPassword[]>();
  readonly quarantine: QuarantineItem[];
  readonly queue: QueueItem[];
  /** The server's public address links are built on (`linkBase`); null: none configured. */
  linkBase: string | null = null;
  /** Tests: mailboxes Mailcow lists whose address WeMailIt cannot read (`skipped`). */
  skippedMailboxes = 0;
  /** Tests: Link To Me's new app password is not accepted by the mail server. */
  linkNotAccepted = false;
  /** Tests: Link To Me answers `running` (it takes longer than the request waits). */
  linkSlow = false;
  readonly administratorLinks: AdministratorLink[] = [];
  /** One-time password links by token (the server keeps only a hash). */
  private readonly links = new Map<string, Link>();
  /**
   * As the server's `mailcow_link_blocks`: mailboxes whose sign-in WeMailIt blocked for a
   * password link (true: an Add Mailbox not yet confirmed). A link carries such a block
   * and lifts it when used; an administrator's own block is never in here.
   */
  private readonly linkBlocks = new Map<string, boolean>();
  private readonly confirmed = new Set<string>();
  private refusals: number[] = [];
  private nextId = 100;
  private nextLink = 1;
  private nextAppPassword = 1;

  private readonly host: FakeMailcowHost;

  constructor(host: FakeMailcowHost) {
    this.host = host;
    const now = host.now();
    const box = (
      address: string,
      name: string,
      quotaGb: number,
      usedGb: number,
      messages: number,
      state: MailboxState = "allowed",
    ): Box => ({
      address,
      name,
      state,
      quotaBytes: quotaGb * GB,
      usedBytes: Math.round(usedGb * GB),
      messages,
      lastSignIn: [{ service: "imap", at: now - 600 }],
      protocols: { ...ALL_ON },
    });
    this.mailboxes = [
      box("admin@example.test", "Test Administrator", 5, 2.1, 14_213),
      box("person@example.test", "Test Person", 5, 4.8, 30_551),
      box("lee.chen@example.test", "Lee Chen", 5, 1.2, 4_120),
      box("info@example.test", "Info (Shared)", 10, 2.6, 8_030),
      box("mailbox@example.test", "Mailbox Person", 5, 0.3, 540),
      box("priya.nair@example.net", "Priya Nair", 5, 0.9, 2_210, "sign_in_blocked"),
      box("old.intern@example.test", "Former Intern", 2, 0.4, 3_402, "turned_off"),
    ];
    this.aliases = [
      {
        id: 1,
        address: "sales@example.test",
        goto: ["admin@example.test", "person@example.test"],
        special: null,
        active: true,
      },
      {
        id: 2,
        address: "support@example.test",
        goto: ["info@example.test"],
        special: null,
        active: true,
      },
      {
        id: 3,
        address: "jobs@example.test",
        goto: ["old.intern@example.test"],
        special: null,
        active: false,
      },
    ];
    this.domains = [
      {
        name: "example.test",
        active: true,
        mailboxes: 5,
        maxMailboxes: 50,
        aliases: 3,
        maxAliases: 400,
        usedBytes: Math.round(11.1 * GB),
        givenBytes: 27 * GB,
        maxBytes: 100 * GB,
        dkim: '2048-bit key, selector "dkim"',
        dkimFailed: false,
      },
      {
        name: "example.net",
        active: true,
        mailboxes: 1,
        maxMailboxes: 10,
        aliases: 0,
        maxAliases: 100,
        usedBytes: Math.round(0.9 * GB),
        givenBytes: 5 * GB,
        maxBytes: 20 * GB,
        dkim: null,
        dkimFailed: false,
      },
    ];
    this.appPasswords.set("admin@example.test", [
      {
        id: 1,
        name: "Phone Mail App",
        protocols: ["imap", "smtp"],
        created: "2026-09-02 10:00:00",
        active: true,
      },
      {
        id: 2,
        name: "Old Tablet",
        protocols: ["imap"],
        created: "2025-01-09 10:00:00",
        active: false,
      },
    ]);
    this.quarantine = [
      {
        id: 1,
        sender: "billing@paypa1-support.example",
        recipient: "person@example.test",
        subject: "Your account is on hold",
        score: 18.4,
        action: "reject",
        virus: false,
        created: now - 3600,
        reasons: [
          { name: "PHISHING", score: 9 },
          { name: "DMARC_POLICY_QUARANTINE", score: 4.5 },
        ],
        reasonsFailed: false,
      },
      {
        id: 2,
        sender: "invoice@unknown-mailer.example",
        recipient: "info@example.test",
        subject: "Invoice 4471 attached",
        score: 15.2,
        action: "reject",
        virus: false,
        created: now - 86_400,
        reasons: [{ name: "MIME_BAD_ATTACHMENT", score: 8 }],
        reasonsFailed: false,
      },
    ];
    this.queue = [
      {
        queueId: "4A7F21C9E3",
        queueName: "deferred",
        arrival: now - 7200,
        size: 86_000,
        sender: "person@example.test",
        recipients: [{ address: "buyer@slow-host.example", reason: "connection timed out" }],
      },
    ];
  }

  // ------------------------------------------------------------ helpers

  private get now(): number {
    return this.host.now();
  }

  private record(caller: string, action: string, details: Record<string, unknown>): void {
    this.changes.unshift({
      id: this.changes.length + 1,
      at: this.now,
      actor: caller,
      action,
      clientIp: "203.0.113.24",
      details,
    });
  }

  private status(caller: MailcowCaller): MailcowStatus {
    const c = this.connection;
    return {
      connection: c
        ? {
            address: c.address,
            keySavedAt: c.keySavedAt,
            keyTestedAt: c.keyTestedAt,
            keyAccess: c.keyAccess,
            changesAllowed: c.changesAllowed,
            keyRefused: c.keyRefused,
            lastContactAt: c.lastContactAt,
            mailcowVersion: c.mailcowVersion,
            privateNetwork: false,
            adminPage: `${c.address}/admin`,
          }
        : null,
      suggestedAddress: this.suggestedAddress,
      setupKeyAvailable: this.suggestedAddress !== null && this.setupKey !== "",
      sessionConfirmed: this.confirmed.has(caller.sessionId),
      recoverySession: caller.recovery,
      pausedForSeconds: this.paused(),
    };
  }

  private paused(): number | null {
    this.refusals = this.refusals.filter((t) => t > this.now - 600);
    if (this.refusals.length < MAX_REFUSALS) return null;
    const oldest = this.refusals[0] ?? this.now;
    return Math.max(1, oldest + 600 - this.now);
  }

  private pausedAnswer(seconds: number): Answer {
    return err(
      429,
      "mailcow_paused",
      "Mailcow refused the API key several times, so WeMailIt waits before asking again. This keeps Mailcow from blocking this server.",
      { retryAfterSeconds: seconds },
    );
  }

  /**
   * One contact with the pretend Mailcow: `null` when it answered (and accepted the key),
   * else the error answer. A refused key is counted and never retried.
   */
  private contact(key: string, what: string, change = false): Answer | "lost" | "refused" | null {
    const paused = this.paused();
    if (paused !== null) return this.pausedAnswer(paused);
    this.mailcowCalls.push(what);
    const trouble = this.nextTroubles.shift();
    if (trouble === "unreachable")
      return err(502, "mailcow_unreachable", "Mailcow could not be reached.");
    if (trouble === "timeout" || key.startsWith("slow-"))
      return err(504, "mailcow_unreachable", "Mailcow did not answer within 10 seconds.");
    if (trouble === "refusedKey" || key.startsWith("bad-") || key.startsWith("deny-")) {
      this.refusals.push(this.now);
      const reason: KeyRefusal = key.startsWith("deny-") ? "address_not_allowed" : "wrong_key";
      if (this.connection && this.connection.key === key)
        this.connection.keyRefused = { at: this.now, reason };
      return this.keyRefusedAnswer(reason);
    }
    if (change && trouble === "lost") return "lost";
    if (change && trouble === "refused") return "refused";
    if (this.connection && this.connection.key === key) this.connection.lastContactAt = this.now;
    return null;
  }

  private accessOf(key: string): KeyAccess {
    return key.startsWith("ro-") ? "read_only" : "read_write";
  }

  // ------------------------------------------------------------ routes

  /** `/mailbox-password/*` (public). */
  publicRoute(method: string, path: string, body: unknown): Answer {
    if (method !== "POST") return err(404, "not_found", "No such API endpoint");
    if (path === "/mailbox-password/check") {
      if (!fieldsOnly(body, ["token"], ["token"]) || typeof body.token !== "string")
        return badBody();
      const link = this.liveLink(body.token);
      return link
        ? ok({ mailbox: link.mailbox, expiresAt: link.expiresAt })
        : err(404, "not_found", "This link does not work any more. Ask for a new one.");
    }
    if (path === "/mailbox-password/set") {
      if (
        !fieldsOnly(body, ["token", "password"], ["token", "password"]) ||
        typeof body.token !== "string" ||
        typeof body.password !== "string"
      )
        return badBody();
      const link = this.liveLink(body.token);
      if (!link)
        return err(404, "not_found", "This link does not work any more. Ask for a new one.");
      if (body.password.length < 12)
        return invalid("password", "policy", "Use at least 12 characters.");
      const box = this.mailboxes.find((b) => b.address === link.mailbox);
      // The public page never hears administrator or setup details.
      if (!box || !this.connection)
        return err(
          503,
          "mail_server_unavailable",
          "The mail server cannot take a new password right now. Ask your administrator.",
        );
      if (box.state === "turned_off") {
        link.used = true;
        return err(404, "not_found", "This link does not work any more. Ask for a new one.");
      }
      const trouble = this.contact(this.connection.key, `edit mailbox ${box.address}`, true);
      // Like the server: an unknown outcome spends the link; anything else
      // leaves it usable and answers with wording for the mailbox owner only.
      if (trouble === "lost") {
        link.used = true;
        return err(
          502,
          "mailcow_outcome_unknown",
          "The mail server did not answer, so it is not known whether your new password was set. Try signing in with it. If that does not work, ask your administrator for a new link.",
        );
      }
      if (trouble === "refused")
        return err(422, "mailcow_refused", "The mail server did not accept this password.");
      if (trouble)
        return err(
          503,
          "mail_server_unavailable",
          "The mail server cannot take a new password right now. Ask your administrator.",
        );
      // Only a block WeMailIt set for a link is lifted, never an administrator's.
      if (link.blocked && this.linkBlocks.has(box.address) && box.state === "sign_in_blocked") {
        box.state = "allowed";
        this.linkBlocks.delete(box.address);
      }
      link.used = true;
      this.record("anonymous", "mailcow.mailbox.password_set", {
        target: box.address,
        result: "done",
      });
      return { status: 204 };
    }
    return err(404, "not_found", "No such API endpoint");
  }

  private liveLink(token: string): Link | null {
    const link = this.links.get(token);
    return link && !link.used && link.expiresAt > this.now ? link : null;
  }

  /** `/admin/mailcow*` for a signed-in caller. */
  adminRoute(method: string, path: string, caller: MailcowCaller, body: unknown): Answer {
    if (!caller.administrator) return err(403, "forbidden", "Only administrators can do this.");
    const parts = path.split("/").slice(3).map(decodeURIComponent);
    const route = `${method} ${parts.join("/")}`;
    switch (route) {
      case "GET ":
        return ok(this.status(caller));
      case "POST test":
        return this.test(caller, body);
      case "PUT connection":
        return this.save(caller, body);
      case "PUT changes-allowed":
        return this.setChanges(caller, body);
      case "POST connection/remove":
        if (caller.recovery) return this.recoveryRefused();
        if (this.connection) {
          this.record(caller.email, "mailcow.connection.removed", {
            target: this.connection.address,
            result: "done",
          });
          this.connection = null;
          this.confirmed.clear();
          for (const l of this.links.values()) l.used = true;
          this.linkBlocks.clear();
        }
        return ok(this.status(caller));
      case "GET overview":
        return this.read(() => this.overview());
      case "GET mailboxes":
        return this.read(() => this.mailboxList(caller));
      case "GET aliases":
        return this.read(() =>
          ok({ aliases: this.aliases.map((a) => ({ ...a })), aliasDomains: 1, readAt: this.now }),
        );
      case "GET domains":
        return this.read(() =>
          ok({
            domains: this.domains.map((d) => ({ ...d })),
            aliasDomains: [
              { aliasDomain: "example.org", targetDomain: "example.test", active: true },
            ],
            incomplete: this.domains.some((d) => d.dkimFailed),
            readAt: this.now,
          }),
        );
      case "GET quarantine":
        return this.read(() =>
          ok({
            items: this.quarantine.map((q) => ({ ...q })),
            incomplete: this.quarantine.some((q) => q.reasonsFailed),
            readAt: this.now,
          }),
        );
      case "GET queue":
        return this.read(() => ok({ items: this.queue.map((q) => ({ ...q })), readAt: this.now }));
      case "GET changes":
        return ok({ entries: this.changes.map((c) => ({ ...c })) });
      case "POST mailboxes":
        return this.change(caller, () => this.addMailbox(caller, body));
      case "POST aliases":
        return this.change(caller, () => this.addAlias(caller, body));
      case "POST queue/retry":
        return this.change(caller, () => this.retry(caller, body));
      default:
        break;
    }
    if (method === "GET" && parts[0] === "logs" && parts.length === 2) {
      const kind = parts[1] as LogKind;
      if (!["postfix", "dovecot", "spam_filter", "api"].includes(kind))
        return err(400, "invalid_body", "No such log.");
      return this.read(() => ok(this.log(kind)));
    }
    if (parts[0] === "mailboxes" && parts.length >= 2) {
      const address = (parts[1] ?? "").toLowerCase();
      const box = this.mailboxes.find((b) => b.address === address);
      const rest = parts.slice(2).join("/");
      if (method === "GET" && rest === "app-passwords")
        return this.read(() =>
          box
            ? ok({
                mailbox: box.address,
                appPasswords: (this.appPasswords.get(box.address) ?? []).map((p) => ({ ...p })),
              })
            : err(404, "not_found", "Mailcow does not have that mailbox."),
        );
      if (method === "POST" && rest === "state")
        return this.change(caller, () => this.setState(caller, box, body));
      if (method === "PUT" && rest === "")
        return this.change(caller, () => this.editMailbox(caller, box, body));
      if (method === "PUT" && rest === "protocols")
        return this.change(caller, () => this.setProtocols(caller, box, body));
      if (method === "POST" && rest === "password-link") {
        // As the server: allowed from the recovery sign-in for the mailbox of a person who
        // is not an administrator (owner's decisions, 2026-12-05), with a fresh proof
        // every time.
        if (caller.recovery)
          return (
            this.recoveryMailbox(
              caller,
              address,
              "You cannot reset your own mailbox password from the recovery sign-in.",
            ) ??
            this.gateChecks(caller) ??
            this.passwordLink(caller, box, body)
          );
        return this.change(caller, () => this.passwordLink(caller, box, body));
      }
      // Only takes power away and never contacts Mailcow: no change switch or Confirm It Is You
      // (from the recovery sign-in: on the terms of Reset Password there).
      if (method === "POST" && rest === "password-link/withdraw")
        return (
          (caller.recovery
            ? this.recoveryMailbox(
                caller,
                address,
                "You cannot withdraw your own mailbox's link from the recovery sign-in.",
              )
            : null) ?? this.withdrawLink(caller, box)
        );
      if (method === "POST" && rest === "link-to-me")
        return this.change(caller, () => this.linkToMe(caller, box, body));
      // Always works: with changes off or Mailcow silent the app password stays on there.
      if (method === "POST" && rest === "unlink-from-me")
        return caller.recovery ? this.recoveryRefused() : this.unlinkFromMe(caller, address);
      if (method === "POST" && rest === "app-passwords")
        return this.change(caller, () => this.createAppPassword(caller, box, body));
      if (method === "POST" && parts[2] === "app-passwords" && parts[4] === "state")
        return this.change(caller, () =>
          this.setAppPasswordState(caller, box, Number(parts[3]), body),
        );
    }
    if (parts[0] === "aliases" && parts.length >= 2) {
      const alias = this.aliases.find((a) => String(a.id) === parts[1]);
      if (method === "PUT" && parts.length === 2)
        return this.change(caller, () => this.editAlias(caller, alias, body));
      if (method === "POST" && parts[2] === "state")
        return this.change(caller, () => this.setAliasState(caller, alias, body));
    }
    if (method === "POST" && parts[0] === "quarantine" && parts[2] === "release")
      return this.change(caller, () => this.release(caller, Number(parts[1])));
    return err(404, "not_found", "No such API endpoint");
  }

  private recoveryRefused(): Answer {
    return err(403, "forbidden", "Mailcow control is not available from the recovery sign-in.");
  }

  /** A read: a saved, unrefused connection; then one contact with Mailcow. */
  private read(then: () => Answer): Answer {
    const c = this.connection;
    if (!c) return err(409, "mailcow_not_set_up", "Mailcow control is not set up.");
    if (c.keyRefused) return this.keyRefusedAnswer(c.keyRefused.reason);
    const trouble = this.contact(c.key, "get");
    if (trouble === "lost" || trouble === "refused") return then();
    return trouble ?? then();
  }

  private keyRefusedAnswer(reason: KeyRefusal): Answer {
    return err(
      409,
      "mailcow_key_refused",
      reason === "wrong_key"
        ? "Mailcow refused the API key. Check that it was copied whole and still exists in Mailcow, then test it or save another key under Connection."
        : 'Mailcow does not allow API access from this WeMailIt server\'s address. Add it in Mailcow (System → Configuration → Access → API, "Allow API access from these IP addresses"), then test the key under Connection.',
    );
  }

  /** The change gate, in the server's order (`require_change`). */
  private change(caller: MailcowCaller, then: () => Answer): Answer {
    return this.gate(caller) ?? then();
  }

  /**
   * The change gate (`require_change`): `null` when a change may go ahead, else the
   * answer. People's Mailcow changes pass the same gate.
   */
  gate(caller: MailcowCaller): Answer | null {
    if (caller.recovery) return this.recoveryRefused();
    return this.gateChecks(caller);
  }

  /** The gate without the recovery refusal (Reset Password from the recovery sign-in). */
  private gateChecks(caller: MailcowCaller): Answer | null {
    const c = this.connection;
    if (!c) return err(409, "mailcow_not_set_up", "Mailcow control is not set up.");
    if (c.keyRefused) return this.keyRefusedAnswer(c.keyRefused.reason);
    if (c.keyAccess !== "read_write")
      return err(
        409,
        "mailcow_read_only_key",
        "The saved API key is read-only. Replace it with a read-write key under Connection.",
      );
    if (!c.changesAllowed)
      return err(
        409,
        "mailcow_changes_off",
        "Changes are switched off. Turn on Let WeMailIt Change Things In Mailcow under Connection.",
      );
    if (!this.confirmed.has(caller.sessionId)) {
      if (!caller.proofOk) return err(403, "confirm_required", "Confirm it is you first.");
      this.confirmed.add(caller.sessionId);
      this.record(caller.email, "mailcow.confirmed", { target: c.address, result: "done" });
    }
    return null;
  }

  // ------------------------------------------------------------ what People sees
  // As the server's adapter (`mailcow/people.rs`): People reads this pretend Mailcow
  // and changes sign-in through it, so both pages agree.

  /** Tests: the session counts as confirmed for Mailcow (Confirm It Is You done). */
  confirmSession(sessionId: string): void {
    this.confirmed.add(sessionId);
  }

  /** Tests: People's Mailcow status is "not answering" (as when a read is cut off). */
  peopleNotAnswering = false;

  /** People's Mailcow state, from the saved connection (never contacts Mailcow). */
  peopleState(): PeopleMailcowState {
    const c = this.connection;
    if (this.peopleNotAnswering && c) return "not_answering";
    if (!c) return "not_set_up";
    if (c.keyRefused) return "key_refused";
    if (c.keyAccess !== "read_write" || !c.changesAllowed) return "read_only";
    return "changes_allowed";
  }

  /** Tests: puts the connection in the state People should see. */
  setPeopleState(state: PeopleMailcowState): void {
    this.peopleNotAnswering = state === "not_answering";
    if (state === "not_set_up") {
      this.connection = null;
      return;
    }
    const c = this.connection ?? {
      address: "https://mail.example.test",
      key: "rw-saved-key",
      keyAccess: "read_write" as KeyAccess,
      changesAllowed: true,
      keySavedAt: this.now - 12 * 86_400,
      keyTestedAt: this.now - 12 * 86_400,
      keyRefused: null,
      lastContactAt: this.now - 120,
      mailcowVersion: "2026-10",
    };
    c.keyRefused = state === "key_refused" ? { at: this.now - 300, reason: "wrong_key" } : null;
    c.keyAccess = "read_write";
    c.changesAllowed = state !== "read_only";
    this.connection = c;
  }

  /** When Mailcow last answered. */
  lastContact(): number | null {
    return this.connection?.lastContactAt ?? null;
  }

  /** The mailboxes, as People reads them (`get/mailbox/all`); null when not readable now. */
  peopleMailboxes(): PeopleMailbox[] | null {
    const state = this.peopleState();
    const c = this.connection;
    if (!c || (state !== "read_only" && state !== "changes_allowed")) return null;
    const trouble = this.contact(c.key, "get");
    if (trouble && trouble !== "lost" && trouble !== "refused") return null;
    return this.mailboxes.map((b) => ({
      address: b.address,
      name: b.name,
      createdAt: null,
      signInBlocked: b.state === "sign_in_blocked",
      turnedOff: b.state === "turned_off",
    }));
  }

  /** Adds a mailbox if Mailcow has none with this address (development data). */
  ensureMailbox(address: string, name: string): void {
    if (this.mailboxes.some((b) => b.address.toLowerCase() === address.toLowerCase())) return;
    this.mailboxes.push({
      address,
      name,
      state: "allowed",
      quotaBytes: 5 * GB,
      usedBytes: Math.round(0.3 * GB),
      messages: 540,
      lastSignIn: [],
      protocols: { ...ALL_ON },
    });
  }

  /**
   * People's Block Person (in WeMailIt, with or without the Mailcow box): the mailbox's
   * open Reset Password links are withdrawn in the same step, so a blocked person cannot
   * set a mailbox password through an older link. Needs no gate: nothing is sent to
   * Mailcow. Returns how many.
   */
  peopleWithdrawLinks(caller: MailcowCaller, address: string, why: string): number {
    const box = this.mailboxes.find((b) => b.address.toLowerCase() === address.toLowerCase());
    const mailbox = box?.address ?? address;
    let n = 0;
    for (const l of this.links.values())
      if (l.mailbox.toLowerCase() === mailbox.toLowerCase() && !l.used && l.expiresAt > this.now) {
        l.used = true;
        n += 1;
      }
    if (n > 0)
      this.record(caller.email, "mailcow.mailbox.password_link_withdrawn", {
        target: mailbox,
        via: "people",
        result: "done",
        count: n,
        why,
      });
    return n;
  }

  /**
   * Block Sign-In / Allow Sign-In from People (after `gate`): `null` when done (or
   * already so), else the failure class. A block withdraws the mailbox's open links
   * first. People records the outcome; nothing is recorded here for the change.
   */
  peopleSetSignIn(
    caller: MailcowCaller,
    address: string,
    block: boolean,
  ): PeopleMailcowFailure | null {
    // Mailcow's addresses are compared without case (`same_mailbox`), the local part too.
    const box = this.mailboxes.find((b) => b.address.toLowerCase() === address.toLowerCase());
    if (box && block) this.withdrawLinks(caller, box.address, "sign_in_blocked");
    else if (box) this.linkBlocks.delete(box.address);
    const c = this.connection;
    if (!c) return "not_set_up";
    if (c.keyRefused) return "key_refused";
    if (c.keyAccess !== "read_write" || !c.changesAllowed) return "read_only";
    // The read before the change.
    const read = this.contact(c.key, `get mailbox ${address}`);
    if (read && read !== "lost" && read !== "refused")
      return read.status === 409 ? "key_refused" : "unreachable";
    if (!box) return "no_such_mailbox";
    if (box.state === "turned_off") return "turned_off";
    const want: MailboxState = block ? "sign_in_blocked" : "allowed";
    if (box.state === want) return null;
    const trouble = this.contact(c.key, `edit mailbox ${address}`, true);
    if (trouble === "lost") {
      box.state = want;
      return "not_answering";
    }
    if (trouble === "refused") return "refused";
    if (trouble) return trouble.status === 409 ? "key_refused" : "unreachable";
    box.state = want;
    return null;
  }

  /**
   * Sends one change: `null` when Mailcow made it, else the answer (and the record).
   * `apply` makes the change in the pretend Mailcow: when it answered, and also when
   * its answer was lost (the change was made; WeMailIt cannot tell).
   */
  private send(
    caller: MailcowCaller,
    action: string,
    target: string,
    apply: () => void = () => undefined,
  ): Answer | null {
    const c = this.connection;
    if (!c) return err(409, "mailcow_not_set_up", "Mailcow control is not set up.");
    const trouble = this.contact(c.key, `${action} ${target}`, true);
    if (trouble === null) {
      apply();
      return null;
    }
    if (trouble === "lost") {
      apply();
      this.record(caller.email, action, { target, result: "unknown", reason: "no_answer" });
      return err(
        502,
        "mailcow_outcome_unknown",
        "Mailcow did not answer, so WeMailIt cannot tell yet whether the change was made. Check what Mailcow has now before trying again.",
      );
    }
    if (trouble === "refused") {
      this.record(caller.email, action, {
        target,
        result: "refused",
        reason: "Quota exceeds the domain's remaining quota",
      });
      return err(422, "mailcow_refused", "Quota exceeds the domain's remaining quota.");
    }
    this.record(caller.email, action, { target, result: "failed" });
    return trouble;
  }

  private done(
    caller: MailcowCaller,
    action: string,
    target: string,
    extra: Record<string, unknown> = {},
  ): void {
    this.record(caller.email, action, { target, result: "done", ...extra });
  }

  // ------------------------------------------------------------ connection

  private keyFor(body: Record<string, unknown>): { key: string } | Answer {
    const source = body.keySource;
    if (source === "new") {
      const key = typeof body.apiKey === "string" ? body.apiKey.trim() : "";
      return key === ""
        ? invalid(
            "apiKey",
            "invalid",
            "Paste the API key from Mailcow (letters, digits and dashes).",
          )
        : { key };
    }
    if (source === "setup") {
      return this.suggestedAddress !== null &&
        this.setupKey !== "" &&
        body.address === this.suggestedAddress
        ? { key: this.setupKey }
        : invalid(
            "keySource",
            "setup_key_unavailable",
            "No key from First Time Setup is saved for this address. Paste a key.",
          );
    }
    if (source === "saved") {
      return this.connection && this.connection.address === body.address
        ? { key: this.connection.key }
        : invalid(
            "keySource",
            "saved_key_unavailable",
            "No key is saved for this address. Paste a key.",
          );
    }
    return badBody();
  }

  private connectionInput(body: unknown): Record<string, unknown> | Answer {
    if (
      !fieldsOnly(
        body,
        ["address", "keySource", "apiKey", "changesAllowed"],
        ["address", "keySource"],
      )
    )
      return badBody();
    const address = typeof body.address === "string" ? body.address.trim() : "";
    if (!/^https:\/\/[a-z0-9.-]+(:\d+)?$/i.test(address.replace(/\/$/, "")))
      return invalid("address", "not_https", "Use the Mailcow address starting with https://.");
    return { ...body, address: address.replace(/\/$/, "").toLowerCase() };
  }

  private test(caller: MailcowCaller, body: unknown): Answer {
    if (caller.recovery) return this.recoveryRefused();
    const input = this.connectionInput(body);
    if ("status" in input && typeof input.status === "number") return input as Answer;
    const key = this.keyFor(input as Record<string, unknown>);
    if ("status" in key) return key;
    const address = (input as { address: string }).address;
    const trouble = this.contact(key.key, "get version");
    if (trouble && trouble !== "lost" && trouble !== "refused") {
      this.record(caller.email, "mailcow.connection.tested", {
        target: address,
        result: "failed",
      });
      return trouble;
    }
    const access = this.accessOf(key.key);
    if ((input as Record<string, unknown>).keySource === "saved" && this.connection) {
      this.connection.keyAccess = access;
      this.connection.keyTestedAt = this.now;
      this.connection.keyRefused = null;
      if (access !== "read_write") this.connection.changesAllowed = false;
    }
    this.record(caller.email, "mailcow.connection.tested", { target: address, result: "done" });
    return ok({
      address,
      keyAccess: access,
      mailcowVersion: "2026-10",
      domains: this.domains.length,
    });
  }

  private save(caller: MailcowCaller, body: unknown): Answer {
    if (caller.recovery) return this.recoveryRefused();
    const input = this.connectionInput(body);
    if ("status" in input && typeof input.status === "number") return input as Answer;
    const b = input as Record<string, unknown>;
    const newKey = b.keySource !== "saved";
    const changes = b.changesAllowed === true;
    const alreadyOn = this.connection?.changesAllowed === true;
    if ((newKey || (changes && !alreadyOn)) && !caller.proofOk)
      return err(403, "confirm_required", "Confirm it is you first.");
    const key = this.keyFor(b);
    if ("status" in key) return key;
    const trouble = this.contact(key.key, "get version");
    if (trouble && trouble !== "lost" && trouble !== "refused") return trouble;
    const access = this.accessOf(key.key);
    if (changes && access !== "read_write")
      return err(
        409,
        "mailcow_read_only_key",
        "The saved API key is read-only. Replace it with a read-write key under Connection.",
      );
    const address = b.address as string;
    const before = this.connection;
    if (newKey) this.confirmed.clear();
    this.connection = {
      address,
      key: key.key,
      keyAccess: access,
      changesAllowed: changes,
      keySavedAt: newKey || !before ? this.now : before.keySavedAt,
      keyTestedAt: this.now,
      keyRefused: null,
      lastContactAt: this.now,
      mailcowVersion: "2026-10",
    };
    if (!changes) this.confirmed.clear();
    this.done(caller, "mailcow.connection.saved", address, {
      keyAccess: access,
      keyReplaced: newKey,
    });
    if (changes && !(before?.changesAllowed === true && before.address === address))
      this.done(caller, "mailcow.changes.allowed", address);
    if (changes) this.confirmed.add(caller.sessionId);
    return ok(this.status(caller));
  }

  private setChanges(caller: MailcowCaller, body: unknown): Answer {
    if (caller.recovery) return this.recoveryRefused();
    if (!fieldsOnly(body, ["allowed"], ["allowed"]) || typeof body.allowed !== "boolean")
      return badBody();
    const c = this.connection;
    if (!c) return err(409, "mailcow_not_set_up", "Mailcow control is not set up.");
    if (body.allowed) {
      if (c.keyAccess !== "read_write")
        return err(
          409,
          "mailcow_read_only_key",
          "The saved API key is read-only. Replace it with a read-write key under Connection.",
        );
      if (c.keyRefused) return this.keyRefusedAnswer(c.keyRefused.reason);
      if (!caller.proofOk) return err(403, "confirm_required", "Confirm it is you first.");
    }
    if (c.changesAllowed !== body.allowed) {
      c.changesAllowed = body.allowed;
      if (body.allowed) this.confirmed.add(caller.sessionId);
      else this.confirmed.clear();
      this.done(
        caller,
        body.allowed ? "mailcow.changes.allowed" : "mailcow.changes.turned_off",
        c.address,
      );
    }
    return ok(this.status(caller));
  }

  // ------------------------------------------------------------ reads

  private person(address: string): { id: string; name: string; administrator: boolean } | null {
    const p = this.host.people().find((x) => x.email.toLowerCase() === address);
    return p ? { id: p.id, name: p.name, administrator: p.administrator } : null;
  }

  /** Whose mailbox it is: the person with its address, or who linked it with its password. */
  private personOf(address: string): MailcowPerson | undefined {
    const people = this.host.people();
    const linked = this.host.linkedMailboxes().find((m) => m.email.toLowerCase() === address);
    return (
      people.find((p) => p.email.toLowerCase() === address) ??
      people.find((p) => p.email === linked?.owner)
    );
  }

  private linkToMeView(caller: MailcowCaller, address: string): LinkToMe {
    const person = this.personOf(address);
    const links = this.administratorLinks.filter((l) => l.mailbox === address);
    const mine = links.find((l) => l.owner === caller.email);
    const ownLinked = this.host
      .linkedMailboxes()
      .some((m) => m.owner === caller.email && m.email.toLowerCase() === address);
    const state = ownLinked
      ? "own_linked"
      : person?.email === caller.email
        ? "own"
        : mine
          ? mine.stopped
            ? "stopped"
            : "linked"
          : "none";
    return {
      state,
      linkedAt: mine?.linkedAt ?? null,
      personName: person?.name ?? null,
      others: links
        .filter((l) => l !== mine)
        .map((l) => ({
          name: this.host.people().find((p) => p.email === l.owner)?.name ?? l.owner,
          linkedAt: l.linkedAt,
        })),
    };
  }

  /** Settings → Mail Accounts: `administratorMailboxes` and `openedBy` of a person. */
  mailAccountsOf(email: string) {
    const people = this.host.people();
    return {
      administratorMailboxes: this.administratorLinks
        .filter((l) => l.owner === email)
        .map((l) => ({
          accountId: l.accountId,
          email: l.mailbox,
          personName: this.personOf(l.mailbox)?.name ?? null,
          linkedAt: l.linkedAt,
          passwordSaved: !l.stopped,
        })),
      openedBy: this.administratorLinks
        .filter((l) => l.owner !== email && this.personOf(l.mailbox)?.email === email)
        .map((l) => ({
          administrator: people.find((p) => p.email === l.owner)?.name ?? l.owner,
          email: l.mailbox,
          linkedAt: l.linkedAt,
        })),
    };
  }

  private linkToMe(caller: MailcowCaller, box: Box | undefined, body: unknown): Answer {
    if (!fieldsOnly(body, ["allowed"], []) || (body.allowed ?? false) !== Boolean(body.allowed))
      return badBody();
    if (!caller.proofOk) return err(403, "confirm_required", "Confirm it is you first.");
    if (!box) return this.noMailbox();
    const now = this.linkToMeView(caller, box.address);
    if (now.state === "own" || now.state === "own_linked")
      return err(
        409,
        "conflict",
        "This is your own mailbox. Link it with its password under Settings, Mail Accounts.",
      );
    if (now.personName !== null && body.allowed !== true)
      return invalid("allowed", "required", "Tick that you are allowed to open this mailbox.");
    if (box.state !== "allowed")
      return err(
        409,
        "conflict",
        "Sign-in is blocked for this mailbox, so WeMailIt could not open it. Allow sign-in first.",
      );
    if (now.state === "linked")
      return err(409, "conflict", "This mailbox is already linked to you.");
    // One confirmation, one link.
    this.host.useUpProof(caller.sessionId);
    const people = this.host.people();
    const administrator = people.find((p) => p.email === caller.email)?.name ?? caller.email;
    const details = {
      administrator,
      ...(now.personName !== null ? { person: now.personName, allowed: true } : {}),
    };
    const action = "mailcow.mailbox.linked_to_me";
    const list = this.appPasswords.get(box.address) ?? [];
    const app: MailcowAppPassword = {
      id: this.nextId++,
      name: `WeMailIt: ${administrator} 2026-11-30 12:00:00`,
      protocols: ["imap", "smtp", "dav", "sieve"],
      created: "2026-11-30 12:00:00",
      active: true,
    };
    const sent = this.send(caller, action, box.address, () => {
      list.push(app);
      this.appPasswords.set(box.address, list);
    });
    if (sent) return sent;
    if (this.linkNotAccepted) {
      app.active = false;
      this.record(caller.email, action, {
        target: box.address,
        result: "failed",
        reason: "not_accepted",
        appPassword: "turned_off",
        ...details,
      });
      return err(
        422,
        "mail_authentication_failed",
        "Mailcow made the app password, but the mail server did not accept it. Nothing was kept. Mailcow may need a minute before a new app password works.",
      );
    }
    const mine = this.administratorLinks.find(
      (l) => l.owner === caller.email && l.mailbox === box.address,
    );
    if (mine) Object.assign(mine, { linkedAt: this.now, appPasswordId: app.id, stopped: false });
    else
      this.administratorLinks.push({
        owner: caller.email,
        mailbox: box.address,
        accountId: String(this.nextId++),
        linkedAt: this.now,
        appPasswordId: app.id,
        stopped: false,
      });
    this.done(caller, action, box.address, details);
    return ok({ result: this.linkSlow ? "running" : "linked" });
  }

  private unlinkFromMe(caller: MailcowCaller, address: string): Answer {
    if (!caller.proofOk) return err(403, "confirm_required", "Confirm it is you first.");
    const i = this.administratorLinks.findIndex(
      (l) => l.owner === caller.email && l.mailbox === address,
    );
    const link = this.administratorLinks[i];
    if (!link) return err(404, "not_found", "This mailbox is not linked to you.");
    const person = this.personOf(address)?.name;
    this.administratorLinks.splice(i, 1);
    const c = this.connection;
    const mayChange =
      c !== null && !c.keyRefused && c.keyAccess === "read_write" && c.changesAllowed;
    const off = mayChange && this.contact(c.key, `edit app-passwd ${address}`, true) === null;
    const app = (this.appPasswords.get(address) ?? []).find((p) => p.id === link.appPasswordId);
    if (off && app) app.active = false;
    const appPassword = off ? "turned_off" : "still_on";
    this.done(caller, "mailcow.mailbox.unlinked_from_me", address, {
      administrator: this.host.people().find((p) => p.email === caller.email)?.name ?? caller.email,
      appPassword,
      ...(person === undefined ? {} : { person }),
    });
    return ok({ appPassword });
  }

  private view(caller: MailcowCaller, b: Box): MailcowMailbox {
    const link = [...this.links.values()].find(
      (l) => l.mailbox === b.address && !l.used && l.expiresAt > this.now,
    );
    return {
      address: b.address,
      name: b.name,
      domain: b.address.split("@")[1] ?? "",
      state: b.state,
      quotaBytes: b.quotaBytes,
      usedBytes: b.usedBytes,
      messages: b.messages,
      lastSignIn: b.lastSignIn.map((s) => ({ ...s })),
      protocols: { ...b.protocols },
      person: this.person(b.address),
      resetLinkExpiresAt: link ? link.expiresAt : null,
      blockedForLink: b.state === "sign_in_blocked" && this.linkBlocks.has(b.address),
      linkToMe: this.linkToMeView(caller, b.address),
    };
  }

  private mailboxList(caller: MailcowCaller): Answer {
    return ok({
      mailboxes: this.mailboxes.map((b) => this.view(caller, b)),
      skipped: this.skippedMailboxes,
      domains: this.domains.map((d) => ({
        name: d.name,
        defaultMailboxBytes: 5 * GB,
        freeBytes: d.maxBytes - d.givenBytes,
      })),
      domainCount: this.domains.length,
      readAt: this.now,
    });
  }

  private overview(): Answer {
    const near = this.mailboxes.filter((b) => b.usedBytes / b.quotaBytes >= 0.9);
    const used = this.mailboxes.reduce((n, b) => n + b.usedBytes, 0);
    const withMailbox = new Set(this.mailboxes.map((b) => b.address));
    const domains = new Set(this.domains.map((d) => d.name));
    const without = this.host
      .people()
      .filter((p) => domains.has(p.email.split("@")[1] ?? "") && !withMailbox.has(p.email));
    const attention: unknown[] = near.map((b) => ({
      kind: "nearQuota",
      address: b.address,
      percent: Math.round((b.usedBytes / b.quotaBytes) * 100),
      quotaBytes: b.quotaBytes,
    }));
    const oldest = this.queue.reduce<number | null>(
      (m, q) => (m === null || q.arrival < m ? q.arrival : m),
      null,
    );
    if (this.queue.length > 0 && oldest !== null)
      attention.push({ kind: "queue", count: this.queue.length, oldest });
    const unread = this.quarantine.filter((q) => this.person(q.recipient) === null);
    if (unread.length > 0)
      attention.push({
        kind: "quarantineUnread",
        count: unread.length,
        address: unread[0]?.recipient ?? "",
      });
    if (without.length > 0)
      attention.push({
        kind: "peopleWithoutMailbox",
        names: without.slice(0, 5).map((p) => p.name),
        count: without.length,
      });
    return ok({
      mailcowVersion: this.connection?.mailcowVersion ?? null,
      domains: this.domains.length,
      domainsOn: this.domains.filter((d) => d.active).length,
      mailboxes: {
        total: this.mailboxes.length,
        signInBlocked: this.mailboxes.filter((b) => b.state === "sign_in_blocked").length,
        turnedOff: this.mailboxes.filter((b) => b.state === "turned_off").length,
      },
      usedBytes: used,
      domainQuotaBytes: this.domains.reduce((n, d) => n + d.maxBytes, 0),
      queue: this.queue.length,
      queueOldest: oldest,
      quarantine: this.quarantine.length,
      readAt: this.now,
      needsAttention: attention,
    });
  }

  private log(kind: LogKind) {
    const t = this.now;
    const lines: Record<LogKind, [number, "info" | "warning" | "error", string][]> = {
      postfix: [
        [t - 30, "info", "postfix/smtpd: connect from mx.partner-firm.example[198.51.100.20]"],
        [t - 120, "warning", "postfix/smtp: 4A7F21C9E3: status=deferred (connection timed out)"],
        [t - 300, "error", "postfix/smtpd: NOQUEUE: reject: 554 5.7.1 Spam message rejected"],
      ],
      dovecot: [[t - 20, "info", "imap-login: Login: user=<person@example.test>, method=PLAIN"]],
      spam_filter: [[t - 3600, "error", "Rejected: billing@paypa1-support.example, score 18.4"]],
      api: [[t - 60, "info", "GET /api/v1/get/mailbox/all from 192.0.2.10: ok"]],
    };
    return {
      kind,
      lines: lines[kind].map(([time, level, text]) => ({ time, level, text })),
      readAt: this.now,
    };
  }

  // ------------------------------------------------------------ changes

  private addMailbox(caller: MailcowCaller, body: unknown): Answer {
    if (
      !fieldsOnly(
        body,
        ["localPart", "domain", "name", "quotaMib", "addPerson"],
        ["localPart", "domain", "name", "quotaMib"],
      ) ||
      typeof body.localPart !== "string" ||
      typeof body.domain !== "string" ||
      typeof body.name !== "string" ||
      typeof body.quotaMib !== "number"
    )
      return badBody();
    const local = body.localPart.trim().toLowerCase();
    // Mailcow's own rule for a new mailbox's local part.
    if (!/^[a-z0-9._-]{1,64}$/.test(local))
      return invalid("localPart", "invalid", "Use letters, digits, dots, dashes and underscores.");
    if (!this.domains.some((d) => d.name === body.domain))
      return invalid("domain", "invalid", "Choose one of Mailcow's domains.");
    if (body.name.trim() === "") return invalid("name", "required", "Enter a name.");
    if (body.quotaMib < 1) return invalid("quotaMib", "invalid", "Enter a quota.");
    const address = `${local}@${body.domain}`;
    const found = this.mailboxes.find((b) => b.address === address);
    if (found && this.linkBlocks.get(address) === true && found.state === "sign_in_blocked") {
      // Try Again after an unknown outcome: the first Add worked. Go on to the link.
      this.done(caller, "mailcow.mailbox.added", address, {
        quotaMib: body.quotaMib,
        foundOnTryAgain: true,
      });
    } else {
      if (found) {
        this.linkBlocks.delete(address);
        this.record(caller.email, "mailcow.mailbox.added", {
          target: address,
          result: "refused",
          reason: "object_exists",
        });
        return err(422, "mailcow_refused", "That address already exists in Mailcow.");
      }
      // Recorded before Add is sent, as the server does.
      this.linkBlocks.set(address, true);
      const name = body.name.trim();
      const quotaBytes = body.quotaMib * MIB;
      const sent = this.send(caller, "mailcow.mailbox.added", address, () => {
        this.mailboxes.push({
          address,
          name,
          state: "sign_in_blocked",
          quotaBytes,
          usedBytes: 0,
          messages: 0,
          lastSignIn: [],
          protocols: { ...ALL_ON },
        });
      });
      if (sent) {
        if (sent.body && (sent.body as { code?: string }).code !== "mailcow_outcome_unknown")
          this.linkBlocks.delete(address);
        return sent;
      }
      this.done(caller, "mailcow.mailbox.added", address, { quotaMib: body.quotaMib });
    }
    this.linkBlocks.set(address, false);
    const token = this.newLink(address, true);
    this.done(caller, "mailcow.mailbox.password_link", address, { blockedSignIn: true });
    let personAdded = false;
    let personNotAdded: string | null = null;
    if (body.addPerson === true) {
      personNotAdded = this.host.addPerson(body.name.trim(), address);
      personAdded = personNotAdded === null;
    }
    return ok({
      address,
      linkToken: token,
      linkExpiresAt: this.now + LINK_SECONDS,
      linkBase: this.linkBase,
      personAdded,
      personNotAdded,
    });
  }

  private newLink(mailbox: string, blocked: boolean): string {
    const token = `fake-link-${String(this.nextLink++).padStart(36, "0")}`;
    for (const l of this.links.values()) if (l.mailbox === mailbox) l.used = true;
    this.links.set(token, { mailbox, expiresAt: this.now + LINK_SECONDS, blocked, used: false });
    return token;
  }

  private noMailbox(): Answer {
    return err(404, "not_found", "Mailcow does not have that mailbox.");
  }

  private setState(caller: MailcowCaller, box: Box | undefined, body: unknown): Answer {
    if (!fieldsOnly(body, ["state"], ["state"])) return badBody();
    const state = body.state as MailboxState;
    if (!["allowed", "sign_in_blocked", "turned_off"].includes(state)) return badBody();
    if (!box) return this.noMailbox();
    const action =
      state === "allowed"
        ? "mailcow.mailbox.sign_in_allowed"
        : state === "sign_in_blocked"
          ? "mailcow.mailbox.sign_in_blocked"
          : "mailcow.mailbox.turned_off";
    // Like the server: Block Sign-In and Turn Off withdraw open links first,
    // also when Mailcow already had that state.
    // Allowing is the administrator's decision too: a later block is never a link's.
    if (state === "allowed") this.linkBlocks.delete(box.address);
    const withdrawn =
      state === "allowed"
        ? 0
        : this.withdrawLinks(
            caller,
            box.address,
            state === "sign_in_blocked" ? "sign_in_blocked" : "turned_off",
          );
    if (box.state === state) return ok({ result: "already", linksWithdrawn: withdrawn });
    const sent = this.send(caller, action, box.address, () => {
      box.state = state;
    });
    if (sent) return sent;
    this.done(caller, action, box.address);
    return ok({ result: "done", linksWithdrawn: withdrawn });
  }

  /** Marks the mailbox's open links withdrawn (kept, never deleted); audited when any. */
  private withdrawLinks(caller: MailcowCaller, mailbox: string, why: string): number {
    // An administrator's Block Sign-In or Turn Off: the block is theirs from now on.
    if (why !== "withdrawn") this.linkBlocks.delete(mailbox);
    let n = 0;
    for (const l of this.links.values())
      if (l.mailbox === mailbox && !l.used && l.expiresAt > this.now) {
        l.used = true;
        n += 1;
      }
    if (n > 0)
      this.record(caller.email, "mailcow.mailbox.password_link_withdrawn", {
        target: mailbox,
        result: "done",
        count: n,
        why,
      });
    return n;
  }

  /**
   * As the server, from the recovery sign-in, for a Reset Password link change: a fresh
   * proof, never your own mailbox, and only the mailbox of a person who is not an
   * administrator. Null when allowed.
   */
  private recoveryMailbox(caller: MailcowCaller, address: string, own: string): Answer | null {
    if (!caller.proofOk) return err(403, "confirm_required", "Confirm it is you first.");
    if (address.toLowerCase() === caller.email.toLowerCase()) return err(409, "conflict", own);
    const p = this.host.people().find((x) => x.email.toLowerCase() === address.toLowerCase());
    if (!p || p.administrator)
      return err(
        409,
        "conflict",
        "From the recovery sign-in this works only for the mailbox of a person who is not an administrator. Sign in normally to do this.",
      );
    return null;
  }

  private withdrawLink(caller: MailcowCaller, box: Box | undefined): Answer {
    if (!box) return this.noMailbox();
    const n = this.withdrawLinks(caller, box.address, "withdrawn");
    return ok({ result: n > 0 ? "done" : "already", linksWithdrawn: n });
  }

  private editMailbox(caller: MailcowCaller, box: Box | undefined, body: unknown): Answer {
    if (!fieldsOnly(body, ["name", "quotaMib"])) return badBody();
    if (!box) return this.noMailbox();
    if (body.name !== undefined && (typeof body.name !== "string" || body.name.trim() === ""))
      return invalid("name", "required", "Enter a name.");
    if (body.quotaMib !== undefined && (typeof body.quotaMib !== "number" || body.quotaMib < 1))
      return invalid("quotaMib", "invalid", "Enter a quota.");
    const sent = this.send(caller, "mailcow.mailbox.changed", box.address, () => {
      if (typeof body.name === "string") box.name = body.name.trim();
      if (typeof body.quotaMib === "number") box.quotaBytes = body.quotaMib * MIB;
    });
    if (sent) return sent;
    this.done(caller, "mailcow.mailbox.changed", box.address, {
      ...(typeof body.name === "string" ? { name: true } : {}),
      ...(typeof body.quotaMib === "number" ? { quotaMib: body.quotaMib } : {}),
    });
    return ok({ result: "done", linksWithdrawn: 0 });
  }

  private setProtocols(caller: MailcowCaller, box: Box | undefined, body: unknown): Answer {
    const keys = ["imap", "pop3", "smtp", "sieve", "sogo", "eas", "dav"];
    if (!fieldsOnly(body, keys)) return badBody();
    if (!box) return this.noMailbox();
    const sent = this.send(caller, "mailcow.mailbox.protocols", box.address, () => {
      for (const k of keys) {
        const v = body[k];
        if (typeof v === "boolean") box.protocols[k as keyof Protocols] = v;
      }
    });
    if (sent) return sent;
    this.done(caller, "mailcow.mailbox.protocols", box.address);
    return ok({ result: "done", linksWithdrawn: 0 });
  }

  private passwordLink(caller: MailcowCaller, box: Box | undefined, body: unknown): Answer {
    if (
      !fieldsOnly(body, ["blockSignIn"], ["blockSignIn"]) ||
      typeof body.blockSignIn !== "boolean"
    )
      return badBody();
    if (!box) return this.noMailbox();
    if (box.state === "turned_off")
      return err(409, "conflict", "This mailbox is turned off. Turn it on first.");
    // As the server: a block WeMailIt set for a link (Add Mailbox, an earlier link, or
    // a block whose answer was lost) is carried to the new link and lifted when it is
    // used; a block an administrator set is never lifted by a link.
    const wasBlocked = box.state === "sign_in_blocked";
    let blocks: boolean;
    if (wasBlocked) blocks = this.linkBlocks.has(box.address);
    else if (body.blockSignIn) {
      this.linkBlocks.set(box.address, false);
      const sent = this.send(caller, "mailcow.mailbox.sign_in_blocked", box.address, () => {
        box.state = "sign_in_blocked";
      });
      if (sent) {
        if ((sent.body as { code?: string } | undefined)?.code !== "mailcow_outcome_unknown")
          this.linkBlocks.delete(box.address);
        return sent;
      }
      this.done(caller, "mailcow.mailbox.sign_in_blocked", box.address, { for: "password_link" });
      blocks = true;
    } else {
      this.linkBlocks.delete(box.address);
      blocks = false;
    }
    const staysBlocked = wasBlocked && !blocks;
    const token = this.newLink(box.address, blocks);
    this.done(caller, "mailcow.mailbox.password_link", box.address, {
      blockedSignIn: blocks,
      staysBlocked,
    });
    return ok({
      linkToken: token,
      expiresAt: this.now + LINK_SECONDS,
      blockedSignIn: blocks,
      staysBlocked,
      linkBase: this.linkBase,
    });
  }

  private targets(
    body: Record<string, unknown>,
  ): { goto: string[]; special: SpecialTarget | null } | Answer {
    const goto = Array.isArray(body.goto) ? body.goto : [];
    if (!goto.every((g): g is string => typeof g === "string")) return badBody();
    const special = (body.special ?? null) as SpecialTarget | null;
    const cleaned = goto.map((g) => g.trim().toLowerCase()).filter((g) => g !== "");
    // Mailcow keeps a special target and drops addresses sent with it.
    if (special !== null && cleaned.length > 0)
      return invalid("goto", "invalid", "Choose either addresses or a special target, not both.");
    if (special === null && cleaned.length === 0)
      return invalid("goto", "required", "Enter at least one address.");
    if (cleaned.some((g) => !/^[^@\s]+@[^@\s]+\.[^@\s.]+$/.test(g)))
      return invalid("goto", "invalid", "Enter email addresses separated by commas.");
    return { goto: [...new Set(cleaned)], special };
  }

  private addAlias(caller: MailcowCaller, body: unknown): Answer {
    if (
      !fieldsOnly(body, ["address", "goto", "special"], ["address"]) ||
      typeof body.address !== "string"
    )
      return badBody();
    const address = body.address.trim().toLowerCase();
    if (!this.domains.some((d) => address.endsWith(`@${d.name}`)))
      return invalid("address", "invalid", "Use an address in one of Mailcow's domains.");
    const t = this.targets(body);
    if ("status" in t) return t;
    const sent = this.send(caller, "mailcow.alias.added", address, () => {
      this.aliases.push({
        id: this.nextId++,
        address,
        goto: t.goto,
        special: t.special,
        active: true,
      });
    });
    if (sent) return sent;
    this.done(caller, "mailcow.alias.added", address);
    return ok({ result: "done", linksWithdrawn: 0 });
  }

  private editAlias(caller: MailcowCaller, alias: MailcowAlias | undefined, body: unknown): Answer {
    if (!fieldsOnly(body, ["goto", "special"])) return badBody();
    if (!alias) return err(404, "not_found", "Mailcow does not have that alias.");
    const t = this.targets(body);
    if ("status" in t) return t;
    const sent = this.send(caller, "mailcow.alias.changed", alias.address, () => {
      alias.goto = t.special === null ? t.goto : [];
      alias.special = t.special;
    });
    if (sent) return sent;
    this.done(caller, "mailcow.alias.changed", alias.address);
    return ok({ result: "done", linksWithdrawn: 0 });
  }

  private setAliasState(
    caller: MailcowCaller,
    alias: MailcowAlias | undefined,
    body: unknown,
  ): Answer {
    if (!fieldsOnly(body, ["active"], ["active"]) || typeof body.active !== "boolean")
      return badBody();
    if (!alias) return err(404, "not_found", "Mailcow does not have that alias.");
    if (alias.active === body.active) return ok({ result: "already", linksWithdrawn: 0 });
    const action = body.active ? "mailcow.alias.turned_on" : "mailcow.alias.turned_off";
    const active = body.active;
    const sent = this.send(caller, action, alias.address, () => {
      alias.active = active;
    });
    if (sent) return sent;
    this.done(caller, action, alias.address);
    return ok({ result: "done", linksWithdrawn: 0 });
  }

  private createAppPassword(caller: MailcowCaller, box: Box | undefined, body: unknown): Answer {
    if (
      !fieldsOnly(body, ["name", "protocols"], ["name", "protocols"]) ||
      typeof body.name !== "string" ||
      !Array.isArray(body.protocols)
    )
      return badBody();
    if (!box) return this.noMailbox();
    const name = body.name.trim();
    if (name === "") return invalid("name", "required", "Enter a name.");
    const protocols = [...new Set(body.protocols as AppProtocol[])];
    if (protocols.length === 0)
      return invalid("protocols", "required", "Tick at least one protocol.");
    const sent = this.send(caller, "mailcow.app_password.created", box.address, () => {
      const list = this.appPasswords.get(box.address) ?? [];
      list.push({
        id: this.nextId++,
        name,
        protocols: [...protocols],
        created: "2026-11-30 12:00:00",
        active: true,
      });
      this.appPasswords.set(box.address, list);
    });
    if (sent) return sent;
    this.done(caller, "mailcow.app_password.created", box.address, { name, protocols });
    const n = this.nextAppPassword++;
    const password = `Q7mR-2vXk-9pLt-H${String(n).padStart(3, "0")}`;
    return ok({ mailbox: box.address, name, protocols: [...protocols], password });
  }

  private setAppPasswordState(
    caller: MailcowCaller,
    box: Box | undefined,
    id: number,
    body: unknown,
  ): Answer {
    if (!fieldsOnly(body, ["active"], ["active"]) || typeof body.active !== "boolean")
      return badBody();
    const p = box ? (this.appPasswords.get(box.address) ?? []).find((x) => x.id === id) : undefined;
    if (!box || !p) return err(404, "not_found", "Mailcow does not have that app password.");
    if (p.active === body.active) return ok({ result: "already", linksWithdrawn: 0 });
    const action = body.active
      ? "mailcow.app_password.turned_on"
      : "mailcow.app_password.turned_off";
    const active = body.active;
    const sent = this.send(caller, action, box.address, () => {
      p.active = active;
    });
    if (sent) return sent;
    this.done(caller, action, box.address, { name: p.name });
    return ok({ result: "done", linksWithdrawn: 0 });
  }

  private release(caller: MailcowCaller, id: number): Answer {
    const i = this.quarantine.findIndex((q) => q.id === id);
    const item = this.quarantine[i];
    if (!item) return err(404, "not_found", "Mailcow does not have that message.");
    // Mailcow delivers it, trains the spam filter and takes it out of the quarantine.
    const sent = this.send(
      caller,
      "mailcow.quarantine.released",
      `quarantine:${String(id)}`,
      () => {
        this.quarantine.splice(i, 1);
      },
    );
    if (sent) return sent;
    this.done(caller, "mailcow.quarantine.released", `quarantine:${String(id)}`);
    return ok({ result: "done", linksWithdrawn: 0 });
  }

  private retry(caller: MailcowCaller, body: unknown): Answer {
    if (!fieldsOnly(body, ["queueId"])) return badBody();
    const id = isObject(body) && typeof body.queueId === "string" ? body.queueId : null;
    if (id !== null && !this.queue.some((q) => q.queueId === id))
      return err(404, "not_found", "Mailcow does not have that message.");
    const target = `queue:${id ?? "all"}`;
    const sent = this.send(caller, "mailcow.queue.retried", target);
    if (sent) return sent;
    this.done(caller, "mailcow.queue.retried", target);
    return ok({ result: "done", linksWithdrawn: 0 });
  }
}
