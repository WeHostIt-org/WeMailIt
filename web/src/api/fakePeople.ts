/**
 * The fake server's Administration · People and Devices, own linked devices and the
 * browser side of linking a desktop app. It follows the real server's rules
 * (crates/wemailit-server/src/api/people.rs and devices.rs) closely enough for the
 * screens and their tests: administrators only, never yourself, never the last
 * administrator, Confirm It Is You only with two-step verification on, and the
 * Mailcow part as a separate outcome. Every value is fictional.
 */

import type {
  ActivityAction,
  BlockOutcome,
  DeviceStatus,
  DeviceView,
  LinkRequest,
  MailboxState,
  MailcowFailure,
  MailcowState,
  PersonDetail,
  PersonSession,
  PersonSummary,
  SignInMethod,
} from "./peopleTypes.ts";

/** One answer of the fake (as fake.ts). */
export interface PeopleAnswer {
  status: number;
  body?: unknown;
}

/** A person as the fake server keeps them. */
export interface HostPerson {
  id: string;
  name: string;
  email: string;
  role: "administrator" | "user";
  hasPassword: boolean;
  singleSignOn: boolean;
  twoStepOn: boolean;
  blocked: boolean;
}

/** What People needs from the rest of the fake server. */
export interface PeopleHost {
  /** The fake clock, Unix seconds. */
  now(): number;
  people(): HostPerson[];
  /** Creates a User with no password; null when the address is taken. */
  addPerson(name: string, email: string): HostPerson | null;
  /** Blocks or unblocks sign-in; blocking ends their sessions and returns how many. */
  setBlocked(id: string, blocked: boolean): number;
  sessionsOf(email: string): PersonSession[];
}

/** Who is asking. */
export interface PeopleCaller {
  person: HostPerson;
  recovery: boolean;
  proofFresh: boolean;
}

interface Extra {
  mailPasswordSaved: boolean;
  /** Signed in with Mail Account (Mailbox Login) at least once. */
  mailAccount: boolean;
  lastActiveAt: number | null;
  blockedAt: number | null;
  blockedBy: string | null;
  mailcowSignIn: PersonDetail["mailcowSignIn"];
  mailcowFailure: MailcowFailure | null;
  mailcowChangedAt: number | null;
}

interface FakeDevice {
  id: string;
  personId: string;
  name: string;
  platform: string;
  appVersion: string;
  linkedAt: number;
  lastCheckInAt: number | null;
  mailAccounts: number;
  lockedAt: number | null;
  lockSeen: boolean;
  signInRequired: boolean;
  unlinkRequestedAt: number | null;
}

interface FakeLinkRequest {
  id: string;
  kind: "link" | "sign_in";
  deviceName: string;
  platform: string;
  appVersion: string;
  code: string;
  expiresAt: number;
  state: LinkRequest["state"];
  /** Wrong codes typed so far; the fifth cancels the request. */
  wrongCodes: number;
  /** Sign in again: the device's person. */
  personId: string | null;
}

export interface FakeMailcowMailbox {
  address: string;
  name: string;
  createdAt: number | null;
  signInBlocked: boolean;
}

const NOT_SEEN_AFTER = 24 * 3600;
const CHECK_IN_SECONDS = 300;
const OFFLINE_LIMIT_SECONDS = 7 * 86_400;
const LINK_SECONDS = 600;
const MAX_WRONG_CODES = 5;
/** The Mailcow sign-in states Allow may lift: only a block WeMailIt made or asked for. */
const ALLOWABLE = new Set<PersonDetail["mailcowSignIn"]>([
  "blocked",
  "block_pending",
  "allow_failed",
  "allow_pending",
]);
const WRONG_CODE = "That code does not match the one in your app.";

/** Letters and digits only, upper case (as the server compares). */
const normalizeCode = (s: string) => s.replace(/[^0-9a-z]/gi, "").toUpperCase();

const err = (status: number, code: string, message: string): PeopleAnswer => ({
  status,
  body: { code, message },
});
const ok = (body: unknown, status = 200): PeopleAnswer => ({ status, body });
const conflict = (message: string) => err(409, "conflict", message);
/** A 422 for the typed code, shaped as the server answers it. */
const codeError = (code: string, message: string): PeopleAnswer => ({
  status: 422,
  body: {
    code: "validation_failed",
    message: "Check the highlighted fields.",
    fields: [{ field: "code", code, message }],
  },
});
const notFound = (what: string) => err(404, "not_found", `No such ${what}.`);

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** The fake's People state; tests change it directly. */
export class FakePeople {
  /** Where the Mailcow connection stands. */
  mailcow: MailcowState = "changes_allowed";
  /** When set, every Mailcow change fails with this. */
  mailcowFails: MailcowFailure | null = null;
  /** The mailboxes Mailcow has. */
  readonly mailboxes: FakeMailcowMailbox[] = [];
  readonly devices: FakeDevice[] = [];
  readonly linkRequests: FakeLinkRequest[] = [];
  /** Audit rows, newest last: what a person's panel shows. */
  readonly audit: { at: number; actor: string; action: ActivityAction; target: string }[] = [];
  /** Every Mailcow change asked: [address, blocked]. */
  readonly mailcowCalls: [string, boolean][] = [];

  private readonly extras = new Map<string, Extra>();
  private nextId = 1;
  private readonly host: PeopleHost;

  constructor(host: PeopleHost) {
    this.host = host;
  }

  private get now(): number {
    return this.host.now();
  }

  /** Everyone, as the rest of the fake server keeps them. */
  hostPeople(): HostPerson[] {
    return this.host.people();
  }

  /** Seeds the development data: mailboxes, a saved mail password, two devices. */
  seed(admin: HostPerson, user: HostPerson, mailboxAddress: string): void {
    const now = this.now;
    const box = (address: string, name: string, ago: number) => {
      this.mailboxes.push({ address, name, createdAt: now - ago, signInBlocked: false });
    };
    box(admin.email, admin.name, 400 * 86_400);
    box(user.email, user.name, 300 * 86_400);
    box(mailboxAddress, "Mailbox Person", 90 * 86_400);
    box("jonas.berg@example.test", "Jonas Berg", 20 * 86_400);
    this.extra(user.id).mailPasswordSaved = true;
    this.extra(user.id).lastActiveAt = now - 3600;
    this.extra(admin.id).lastActiveAt = now;
    this.addDevice(user.id, "PERSON-LAPTOP", "Windows 11", now - 600, 2);
    this.addDevice(admin.id, "ADMIN-DESK", "Windows 11", now - 120, 1);
  }

  /** Adds a linked desktop app (tests and development). */
  addDevice(
    personId: string,
    name: string,
    platform: string,
    lastCheckInAt: number | null,
    mailAccounts = 1,
  ): string {
    const id = `d-${String(this.nextId++)}`;
    this.devices.push({
      id,
      personId,
      name,
      platform,
      appVersion: "0.9.0",
      linkedAt: this.now - 40 * 86_400,
      lastCheckInAt,
      mailAccounts,
      lockedAt: null,
      lockSeen: false,
      signInRequired: false,
      unlinkRequestedAt: null,
    });
    return id;
  }

  /** A desktop app asks to be linked (as `POST /device-links`); returns its request id. */
  addLinkRequest(deviceName = "PERSON-DESK", code = "K7F-29Q"): string {
    const id = `lr-${String(this.nextId++)}`;
    this.linkRequests.push({
      id,
      kind: "link",
      deviceName,
      platform: "Windows 11",
      appVersion: "0.9.0",
      code,
      expiresAt: this.now + LINK_SECONDS,
      state: "waiting",
      wrongCodes: 0,
      personId: null,
    });
    return id;
  }

  /** The app's next check-in (tests): a pending lock becomes locked, an unlink completes. */
  checkIn(deviceId: string): void {
    const d = this.devices.find((x) => x.id === deviceId);
    if (!d) return;
    d.lastCheckInAt = this.now;
    if (d.lockedAt !== null) d.lockSeen = true;
    if (d.unlinkRequestedAt !== null) {
      this.devices.splice(this.devices.indexOf(d), 1);
    }
  }

  private extra(id: string): Extra {
    let e = this.extras.get(id);
    if (!e) {
      e = {
        mailPasswordSaved: false,
        mailAccount: false,
        lastActiveAt: null,
        blockedAt: null,
        blockedBy: null,
        mailcowSignIn: "unchanged",
        mailcowFailure: null,
        mailcowChangedAt: null,
      };
      this.extras.set(id, e);
    }
    return e;
  }

  private canRead(): boolean {
    return this.mailcow === "read_only" || this.mailcow === "changes_allowed";
  }

  private canBlock(): boolean {
    return this.mailcow === "changes_allowed" || this.mailcow === "not_answering";
  }

  private status() {
    return { state: this.mailcow, checkedAt: this.now - 60, canBlock: this.canBlock() };
  }

  /** Only the server's action names (`ActivityAction`), so the panel's words are tested. */
  private record(actor: string, action: ActivityAction, target: string): void {
    this.audit.push({ at: this.now, actor, action, target });
  }

  private summary(p: HostPerson): PersonSummary {
    const e = this.extra(p.id);
    const how: SignInMethod[] = [];
    if (p.hasPassword) how.push("wemailit_password");
    if (e.mailAccount || e.mailPasswordSaved) how.push("mail_account");
    if (p.singleSignOn) how.push("single_sign_on");
    let mailbox: MailboxState;
    if (e.mailcowSignIn === "block_failed" || e.mailcowSignIn === "allow_failed")
      mailbox = e.mailcowSignIn;
    else if (this.canRead()) {
      const m = this.mailboxes.find((x) => x.address === p.email);
      mailbox = !m
        ? "no_such_mailbox"
        : m.signInBlocked
          ? "sign_in_blocked"
          : e.mailPasswordSaved
            ? "linked"
            : "not_linked";
    } else if (
      e.mailcowSignIn === "blocked" ||
      e.mailcowSignIn === "block_pending" ||
      e.mailcowSignIn === "allow_pending"
    )
      mailbox = "unknown";
    else mailbox = e.mailPasswordSaved ? "linked" : "not_linked";
    return {
      id: p.id,
      name: p.name,
      email: p.email,
      role: p.role,
      signsInWith: how,
      twoStepEnabled: p.twoStepOn,
      mailbox,
      devices: this.devices.filter((d) => d.personId === p.id).length,
      lastActiveAt: e.lastActiveAt,
      status: p.blocked ? "blocked" : "active",
    };
  }

  private deviceStatus(d: FakeDevice, blocked: boolean): DeviceStatus {
    if (d.unlinkRequestedAt !== null) return "unlink_pending";
    if (blocked) return "person_blocked";
    if (d.lockedAt !== null) return d.lockSeen ? "locked" : "lock_pending";
    if (d.signInRequired) return "sign_in_required";
    if (d.lastCheckInAt === null || this.now - d.lastCheckInAt >= NOT_SEEN_AFTER) return "not_seen";
    return "active";
  }

  private deviceView(d: FakeDevice): DeviceView {
    const p = this.host.people().find((x) => x.id === d.personId);
    const blocked = p?.blocked ?? false;
    return {
      id: d.id,
      name: d.name,
      platform: d.platform,
      appVersion: d.appVersion,
      linkedAt: d.linkedAt,
      lastCheckInAt: d.lastCheckInAt,
      mailAccounts: d.mailAccounts,
      status: this.deviceStatus(d, blocked),
      person: { id: d.personId, name: p?.name ?? "", email: p?.email ?? "", blocked },
    };
  }

  /** Only yourself, as on the server: whoever blocks remains an administrator. */
  private refusal(you: HostPerson, p: HostPerson): string | null {
    if (p.id === you.id) return "You cannot block yourself. Another administrator can.";
    return null;
  }

  private panel(you: HostPerson, before: HostPerson) {
    // Read again: blocking or unblocking just changed them.
    const p = this.host.people().find((x) => x.id === before.id) ?? before;
    const e = this.extra(p.id);
    const detail: PersonDetail = {
      person: this.summary(p),
      isYou: p.id === you.id,
      mailPasswordSaved: e.mailPasswordSaved,
      blockedAt: e.blockedAt,
      blockedBy: e.blockedBy,
      mailcowSignIn: e.mailcowSignIn,
      mailcowFailure: e.mailcowFailure,
      mailcowChangedAt: e.mailcowChangedAt,
      sessions: this.host.sessionsOf(p.email),
      devices: this.devices.filter((d) => d.personId === p.id).map((d) => this.deviceView(d)),
      activity: this.audit
        .filter((a) => a.actor === p.email || a.target === p.email)
        .slice(-10)
        .reverse()
        .map(({ at, actor, action, target }) => {
          const byThem = actor === p.email;
          return {
            at,
            actor,
            action,
            role: byThem ? ("by_them" as const) : ("to_them" as const),
            target: byThem && target !== p.email && target !== "" ? target : null,
          };
        }),
      blockRefusal: p.blocked ? null : this.refusal(you, p),
    };
    return { mailcow: this.status(), detail };
  }

  private peoplePage(you: HostPerson) {
    const people = this.host
      .people()
      .slice()
      .sort(
        (a, b) =>
          Number(b.role === "administrator") - Number(a.role === "administrator") ||
          a.name.localeCompare(b.name),
      );
    const taken = new Set(people.map((p) => p.email));
    return {
      mailcow: this.status(),
      people: people.map((p) => this.summary(p)),
      sync: this.canRead()
        ? {
            readAt: this.now - 60,
            mailboxes: this.mailboxes.length,
            withoutAccount: this.mailboxes
              .filter((m) => !taken.has(m.address))
              .map(({ address, name, createdAt }) => ({ address, name, createdAt })),
          }
        : null,
      you: you.id,
    };
  }

  private devicesPage() {
    return {
      devices: this.devices.map((d) => this.deviceView(d)),
      checkInSeconds: CHECK_IN_SECONDS,
      offlineLimitSeconds: OFFLINE_LIMIT_SECONDS,
    };
  }

  /** Mailcow's answer to a change. */
  private mailcowChange(p: HostPerson, block: boolean): MailcowFailure | null {
    this.mailcowCalls.push([p.email, block]);
    if (this.mailcowFails) return this.mailcowFails;
    if (this.mailcow === "not_answering") return "not_answering";
    if (this.mailcow === "read_only") return "read_only";
    if (this.mailcow === "not_set_up") return "not_set_up";
    const m = this.mailboxes.find((x) => x.address === p.email);
    if (!m) return "no_such_mailbox";
    m.signInBlocked = block;
    return null;
  }

  private applyMailcow(you: HostPerson, p: HostPerson, block: boolean): BlockOutcome["mailcow"] {
    const failure = this.mailcowChange(p, block);
    const e = this.extra(p.id);
    e.mailcowFailure = failure;
    e.mailcowChangedAt = this.now;
    // Too slow: Mailcow may have done it, so the outcome is not known.
    const unknown = failure === "not_answering";
    const verb = block ? "block" : "allow";
    e.mailcowSignIn = unknown
      ? `${verb}_pending`
      : failure
        ? `${verb}_failed`
        : block
          ? "blocked"
          : "unchanged";
    const action: ActivityAction = block
      ? unknown
        ? "person.mailcow_block_unknown"
        : failure
          ? "person.mailcow_block_failed"
          : "person.mailcow_blocked"
      : unknown
        ? "person.mailcow_allow_unknown"
        : failure
          ? "person.mailcow_allow_failed"
          : "person.mailcow_allowed";
    this.record(you.email, action, p.email);
    return unknown ? "unknown" : failure ? "failed" : "done";
  }

  private mailcowRefusal(): PeopleAnswer | null {
    if (this.mailcow === "read_only")
      return conflict(
        "Mailcow is set up read-only. An administrator can allow changes on Administration · Mailcow.",
      );
    if (this.mailcow === "not_set_up") return conflict("Mailcow is not set up.");
    if (this.mailcow === "key_refused")
      return conflict(
        "Mailcow refused the saved API key. Test or replace it on Administration · Mailcow.",
      );
    return null;
  }

  /** `/admin/people*` and `/admin/devices*`. */
  adminRoute(method: string, path: string, body: unknown, caller: PeopleCaller): PeopleAnswer {
    const you = caller.person;
    if (you.role !== "administrator" || you.blocked)
      return err(403, "forbidden", "Only administrators can do this.");
    const parts = path.split("/").slice(2); // ["people", id, "block"]
    if (caller.recovery)
      return err(
        403,
        "forbidden",
        "Sign in normally to do this. The recovery sign-in cannot see or change people or devices.",
      );
    if (parts[0] === "devices") return this.deviceRoute(method, parts, you);
    if (parts[0] !== "people") return err(404, "not_found", "No such API endpoint");
    if (method === "GET" && parts.length === 1) return ok(this.peoplePage(you));
    if (method === "POST" && parts.length === 1) return this.add(you, body);
    const target = this.host.people().find((p) => p.id === decodeURIComponent(parts[1] ?? ""));
    if (!target) return notFound("person");
    if (method === "GET" && parts.length === 2) return ok(this.panel(you, target));
    if (method !== "POST") return err(404, "not_found", "No such API endpoint");
    const action = parts.slice(2).join("/");
    if (you.twoStepOn && !caller.proofFresh)
      return err(403, "confirm_required", "Confirm it is you first.");
    switch (action) {
      case "block":
        return this.block(you, target, body);
      case "unblock": {
        if (!target.blocked) return conflict("This person is not blocked.");
        this.host.setBlocked(target.id, false);
        const e = this.extra(target.id);
        e.blockedAt = null;
        e.blockedBy = null;
        for (const d of this.devices)
          if (d.personId === target.id && d.lockedAt === null) d.signInRequired = true;
        this.record(you.email, "person.unblocked", target.email);
        return ok(this.panel(you, target));
      }
      case "mailcow/block":
      case "mailcow/allow": {
        const block = action === "mailcow/block";
        if (block && target.id === you.id)
          return conflict("You cannot block yourself. Another administrator can.");
        const refused = this.mailcowRefusal();
        if (refused) return refused;
        if (!block && !ALLOWABLE.has(this.extra(target.id).mailcowSignIn))
          return conflict(
            "WeMailIt has not blocked sign-in in Mailcow for this person. A block made in Mailcow itself is changed in Mailcow.",
          );
        const mailcow = this.applyMailcow(you, target, block);
        return ok({
          outcome: {
            signedInBlocked: false,
            sessionsEnded: 0,
            devicesLocked: 0,
            mailPasswordsDeleted: 0,
            mailcow,
            mailcowFailure: this.extra(target.id).mailcowFailure,
          },
          ...this.panel(you, target),
        });
      }
      default:
        return err(404, "not_found", "No such API endpoint");
    }
  }

  private block(you: HostPerson, target: HostPerson, body: unknown): PeopleAnswer {
    const input = isObject(body) ? body : {};
    const blockSignIn = input.blockSignIn === true;
    const blockMailcow = input.blockMailcow === true;
    if (!blockSignIn && !blockMailcow) return conflict("Choose what to block.");
    if (blockMailcow) {
      const refused = this.mailcowRefusal();
      if (refused) return refused;
    }
    if (target.id === you.id)
      return conflict("You cannot block yourself. Another administrator can.");
    const outcome: BlockOutcome = {
      signedInBlocked: false,
      sessionsEnded: 0,
      devicesLocked: 0,
      mailPasswordsDeleted: 0,
      mailcow: "not_asked",
      mailcowFailure: null,
    };
    if (blockSignIn && target.blocked && !blockMailcow)
      return conflict("This person is already blocked.");
    if (blockSignIn) {
      if (!target.blocked) {
        const e = this.extra(target.id);
        outcome.signedInBlocked = true;
        outcome.sessionsEnded = this.host.setBlocked(target.id, true);
        const devices = this.devices.filter((d) => d.personId === target.id);
        outcome.devicesLocked = devices.length;
        outcome.mailPasswordsDeleted = e.mailPasswordSaved ? 1 : 0;
        e.mailPasswordSaved = false;
        e.blockedAt = this.now;
        e.blockedBy = you.email;
        for (const d of devices) d.signInRequired = true;
      }
    }
    this.record(
      you.email,
      outcome.signedInBlocked ? "person.blocked" : "person.mailcow_block_asked",
      target.email,
    );
    if (blockMailcow) {
      outcome.mailcow = this.applyMailcow(you, target, true);
      outcome.mailcowFailure = this.extra(target.id).mailcowFailure;
    }
    return ok({ outcome, ...this.panel(you, target) });
  }

  private add(you: HostPerson, body: unknown): PeopleAnswer {
    const input = isObject(body) ? body : {};
    const email = typeof input.email === "string" ? input.email.trim().toLowerCase() : "";
    const name = typeof input.name === "string" ? input.name.trim() : "";
    if (name === "" || name.length > 100)
      return err(422, "validation_failed", "Enter a name of at most 100 characters.");
    if (!this.canRead()) return conflict("Mailcow cannot be read right now.");
    if (!this.mailboxes.some((m) => m.address === email))
      return conflict("Mailcow has no mailbox with this address.");
    const person = this.host.addPerson(name, email);
    if (!person) return conflict("Someone already has this address.");
    this.extra(person.id).mailAccount = true;
    this.record(you.email, "person.added", email);
    return ok(this.panel(you, person), 201);
  }

  private deviceRoute(method: string, parts: string[], you: HostPerson): PeopleAnswer {
    if (method === "GET" && parts.length === 1) return ok(this.devicesPage());
    if (method !== "POST" || parts.length !== 3)
      return err(404, "not_found", "No such API endpoint");
    const d = this.devices.find((x) => x.id === decodeURIComponent(parts[1] ?? ""));
    if (!d) return notFound("device");
    const owner = this.host.people().find((p) => p.id === d.personId);
    if ((parts[2] === "lock" || parts[2] === "unlock") && d.unlinkRequestedAt !== null)
      return conflict("This device unlinks at its next check-in.");
    switch (parts[2]) {
      case "lock":
        if (d.lockedAt !== null) return conflict("This device is already locked.");
        d.lockedAt = this.now;
        d.lockSeen = false;
        this.record(you.email, "device.locked", owner?.email ?? "");
        break;
      case "unlock":
        if (owner?.blocked) return conflict("Unblock the person first.");
        if (d.lockedAt === null) return conflict("This device is not locked.");
        d.lockedAt = null;
        d.lockSeen = false;
        this.record(you.email, "device.unlocked", owner?.email ?? "");
        break;
      case "unlink":
        if (d.unlinkRequestedAt !== null) return conflict("This device is already unlinking.");
        d.unlinkRequestedAt = this.now;
        this.record(you.email, "device.unlinked", owner?.email ?? "");
        break;
      default:
        return err(404, "not_found", "No such API endpoint");
    }
    return ok(this.devicesPage());
  }

  /** `GET /account/devices`. */
  ownDevices(caller: PeopleCaller): PeopleAnswer {
    return ok({
      devices: this.devices
        .filter((d) => d.personId === caller.person.id)
        .map((d) => {
          const v = this.deviceView(d);
          return {
            id: v.id,
            name: v.name,
            platform: v.platform,
            appVersion: v.appVersion,
            linkedAt: v.linkedAt,
            lastCheckInAt: v.lastCheckInAt,
            status: v.status,
          };
        }),
    });
  }

  /** `GET /device-links/{id}`, `POST …/approve` and `…/deny` (the browser page). */
  linkRoute(method: string, path: string, body: unknown, caller: PeopleCaller): PeopleAnswer {
    if (caller.recovery) return err(403, "forbidden", "Sign in normally to link a desktop app.");
    const parts = path.split("/").slice(2); // [id] or [id, "approve"]
    const r = this.linkRequests.find((x) => x.id === decodeURIComponent(parts[0] ?? ""));
    if (!r || (r.personId !== null && r.personId !== caller.person.id))
      return notFound("link request");
    if (r.state === "waiting" && r.expiresAt <= this.now) r.state = "expired";
    const view = (): LinkRequest => ({
      requestId: r.id,
      kind: r.kind,
      deviceName: r.deviceName,
      platform: r.platform,
      appVersion: r.appVersion,
      expiresAt: r.expiresAt,
      state: r.state,
    });
    if (method === "GET" && parts.length === 1) return ok(view());
    if (method !== "POST" || parts.length !== 2)
      return err(404, "not_found", "No such API endpoint");
    if (r.state !== "waiting")
      return conflict("This request is no longer waiting. Start again in the desktop app.");
    if (parts[1] === "approve") {
      const typed = normalizeCode(isObject(body) && typeof body.code === "string" ? body.code : "");
      if (typed.length !== 6)
        return codeError(
          typed === "" ? "required" : "invalid",
          typed === ""
            ? "Enter the code your desktop app shows."
            : "The code has 6 letters and digits, like ABC-123.",
        );
      if (typed !== normalizeCode(r.code)) {
        r.wrongCodes += 1;
        if (r.wrongCodes < MAX_WRONG_CODES) {
          this.record(caller.person.email, "device.link_wrong_code", caller.person.email);
          return codeError("wrong_code", WRONG_CODE);
        }
        r.state = "denied";
        this.record(caller.person.email, "device.link_cancelled_wrong_codes", caller.person.email);
        return conflict(`${WRONG_CODE} This request is cancelled. Start again in the desktop app.`);
      }
      r.state = "approved";
      this.record(caller.person.email, "device.link_approved", caller.person.email);
    } else if (parts[1] === "deny") {
      r.state = "denied";
      this.record(caller.person.email, "device.link_cancelled", caller.person.email);
    } else return err(404, "not_found", "No such API endpoint");
    return ok(view());
  }
}
