/**
 * The fake server's side of shared mailboxes (crates/wemailit-server/src/api/
 * shared_mailboxes.rs), closely enough for the pages: only mailboxes that are nobody's own
 * are shared, changes need Confirm It Is You, and taking somebody off ends their link.
 */

import type { MailcowCaller, MailcowPerson } from "./fakeMailcow.ts";
import type { OwnSharedMailboxes, SharedMailboxes } from "./sharedMailboxes.ts";

export interface SharedAnswer {
  status: number;
  body?: unknown;
}

export interface FakeSharedHost {
  now(): number;
  people(): MailcowPerson[];
  linkedMailboxes(): { owner: string; email: string }[];
  /** `null` when Mailcow may be changed, else the answer. */
  gate(caller: MailcowCaller): SharedAnswer | null;
  mailboxExists(address: string): boolean;
}

interface Shared {
  address: string;
  sharedAt: number;
  /** Addresses of the people picked. */
  people: string[];
}

interface Link {
  owner: string;
  mailbox: string;
  accountId: string;
  addedAt: number;
  connected: boolean;
}

function err(status: number, code: string, message: string, extra?: object): SharedAnswer {
  return { status, body: { code, message, ...extra } };
}

function invalid(field: string, code: string, message: string): SharedAnswer {
  return err(422, "validation_failed", "Some values need attention.", {
    fields: [{ field, code, message }],
  });
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function idList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : [];
}

export class FakeSharedMailboxes {
  readonly shared: Shared[] = [];
  readonly links: Link[] = [];
  /** Tests: the mail server does not answer when somebody adds a mailbox. */
  addFails = false;
  private nextId = 900;
  private readonly host: FakeSharedHost;

  constructor(host: FakeSharedHost) {
    this.host = host;
  }

  /** Tests: shares `address` with the people who have these WeMailIt addresses. */
  share(address: string, people: string[]): void {
    this.shared.push({ address, sharedAt: this.host.now(), people: [...people] });
  }

  /** Tests: `owner` added `mailbox`. */
  link(owner: string, mailbox: string): void {
    const now = this.host.now();
    const old = this.links.find((l) => l.owner === owner && l.mailbox === mailbox);
    if (old) Object.assign(old, { addedAt: now, connected: true });
    else
      this.links.push({
        owner,
        mailbox,
        accountId: String(this.nextId++),
        addedAt: now,
        connected: true,
      });
  }

  private ownerOf(address: string): MailcowPerson | undefined {
    const people = this.host.people();
    const linked = this.host.linkedMailboxes().find((m) => m.email.toLowerCase() === address);
    return people.find((p) => p.email === address) ?? people.find((p) => p.email === linked?.owner);
  }

  private end(owner: string, mailbox: string): boolean {
    const i = this.links.findIndex((l) => l.owner === owner && l.mailbox === mailbox);
    if (i >= 0) this.links.splice(i, 1);
    return i >= 0;
  }

  private list(): SharedAnswer {
    const people = this.host.people();
    const body: SharedMailboxes = {
      mailboxes: [...this.shared]
        .sort((a, b) => a.address.localeCompare(b.address))
        .map((s) => ({
          address: s.address,
          sharedAt: s.sharedAt,
          otherMailcow: false,
          nowBelongsTo: this.ownerOf(s.address)?.name ?? null,
          people: people
            .filter((p) => s.people.includes(p.email))
            .map((p) => ({
              id: p.id,
              name: p.name,
              email: p.email,
              added: this.links.some((l) => l.owner === p.email && l.mailbox === s.address),
              blocked: false,
            })),
        })),
      choices: people.map((p) => ({ id: p.id, name: p.name, email: p.email })),
    };
    return { status: 200, body };
  }

  adminRoute(method: string, path: string, caller: MailcowCaller, body: unknown): SharedAnswer {
    if (!caller.administrator) return err(403, "forbidden", "Only administrators can do this.");
    const rest = path.slice("/admin/shared-mailboxes".length);
    if (method === "GET" && rest === "") return this.list();
    if (method !== "POST") return err(404, "not_found", "No such API endpoint");
    if (caller.recovery)
      return err(403, "forbidden", "The recovery sign-in cannot change shared mailboxes.");
    const people = this.host.people();
    const input = isObject(body) ? body : {};
    const known = (ids: string[]) => ids.flatMap((id) => people.filter((p) => p.id === id));
    if (rest === "") {
      const refused = this.host.gate(caller);
      if (refused) return refused;
      if (!caller.proofOk) return err(403, "confirm_required", "Confirm it is you first.");
      const address = String(input.address).trim().toLowerCase();
      if (!/^[^@\s]+@[^@\s]+$/.test(address))
        return invalid("address", "invalid", "Enter the address of a mailbox on your Mailcow.");
      const own = this.ownerOf(address);
      if (own)
        return err(
          409,
          "conflict",
          `This is ${own.name}'s own mailbox. Only mailboxes that are nobody's own can be shared. Nothing was saved.`,
        );
      if (!this.host.mailboxExists(address))
        return invalid(
          "address",
          "not_found",
          "Mailcow has no mailbox with this address. An alias cannot be shared.",
        );
      if (this.shared.some((s) => s.address === address))
        return err(
          409,
          "conflict",
          "This mailbox is shared already. Use People to change who can open it.",
        );
      this.share(
        address,
        known(idList(input.people)).map((p) => p.email),
      );
      return this.list();
    }
    const [, address = "", what] = rest.split("/").map(decodeURIComponent);
    const i = this.shared.findIndex((s) => s.address === address);
    const box = this.shared[i];
    if (!box) return err(404, "not_found", "This mailbox is not shared.");
    if (what === "stop") {
      for (const p of box.people) this.end(p, address);
      this.shared.splice(i, 1);
      return this.list();
    }
    if (what !== "people") return err(404, "not_found", "No such API endpoint");
    const off = known(idList(input.remove)).map((p) => p.email);
    const on = known(idList(input.add)).map((p) => p.email);
    if (on.length > 0 && !caller.proofOk)
      return err(403, "confirm_required", "Confirm it is you first.");
    for (const p of off) this.end(p, address);
    box.people = [...new Set([...box.people.filter((p) => !off.includes(p)), ...on])];
    return this.list();
  }

  accountRoute(method: string, path: string, caller: MailcowCaller): SharedAnswer {
    const me = caller.email;
    const people = this.host.people();
    const others = (mailbox: string) =>
      this.links
        .filter((l) => l.owner !== me && l.mailbox === mailbox)
        .map((l) => people.find((p) => p.email === l.owner)?.name ?? l.owner);
    const rest = path.slice("/account/shared-mailboxes".length);
    if (method === "GET" && rest === "") {
      const mine = this.links.filter((l) => l.owner === me);
      const body: OwnSharedMailboxes = {
        available: this.shared
          .filter((s) => s.people.includes(me) && !this.ownerOf(s.address))
          .filter((s) => !mine.some((l) => l.mailbox === s.address))
          .map((s) => ({ address: s.address, others: others(s.address) })),
        added: mine.map((l) => ({
          accountId: l.accountId,
          address: l.mailbox,
          addedAt: l.addedAt,
          connected: l.connected,
          others: others(l.mailbox),
        })),
        ownSharedWith: this.links
          .filter((l) => l.owner !== me && this.ownerOf(l.mailbox)?.email === me)
          .map((l) => ({
            name: people.find((p) => p.email === l.owner)?.name ?? l.owner,
            addedAt: l.addedAt,
          })),
      };
      return { status: 200, body };
    }
    if (method !== "POST") return err(404, "not_found", "No such API endpoint");
    const [, address = "", what] = rest.split("/").map(decodeURIComponent);
    if (what === "unlink")
      return this.end(me, address)
        ? { status: 204 }
        : err(404, "not_found", "You have not added this mailbox.");
    if (what !== "add") return err(404, "not_found", "No such API endpoint");
    if (!this.shared.some((s) => s.address === address && s.people.includes(me)))
      return err(404, "not_found", "This mailbox has not been given to you.");
    if (this.addFails)
      return err(
        502,
        "mail_server_unavailable",
        "The mail server did not answer. Nothing was changed. Try again in a moment.",
      );
    this.link(me, address);
    return { status: 200, body: { result: "linked" } };
  }
}
