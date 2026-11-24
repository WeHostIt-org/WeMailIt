// The fake server's contacts (round one): address books, the contacts sync,
// searching, completion with Recently Written To, and the sender check, with the
// server's wire shapes, checks and codes (a subset). Every person's contacts and
// recents are their own, as on the server; another person's id is a 404.
//
// The people below are fictional (example.test).

import { addressKey, fold, letterOf, nameKey, wordsStart } from "../contacts/names.ts";
import type {
  AddressBookWire,
  CompletionContactWire,
  ContactCardWire,
  ContactLabelWire,
  ContactsOutcome,
  ContactsSyncWire,
  ContactSummaryWire,
  RecentAddressWire,
  SenderMatchWire,
} from "./types.ts";

type Answer = { status: number; body?: unknown; headers?: Record<string, string> };

const ok = (body: unknown): Answer => ({ status: 200, body });
const err = (
  status: number,
  code: string,
  message: string,
  extra: { fields?: unknown[]; retryAfterSeconds?: number } = {},
): Answer => ({
  status,
  body: { code, message, ...extra },
  ...(extra.retryAfterSeconds === undefined
    ? {}
    : { headers: { "Retry-After": String(extra.retryAfterSeconds) } }),
});
const fields = (field: string, code: string, message: string): Answer =>
  err(422, "validation_failed", "Some values need attention.", {
    fields: [{ field, code, message }],
  });

const isObject = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** The server's limits (`contacts::MAX_*`). */
export const CONTACTS_LIMITS = {
  page: 500,
  defaultPage: 200,
  queryChars: 200,
  queryWords: 10,
  completions: 10,
  defaultCompletions: 8,
  senders: 200,
  senderChars: 320,
  recent: 500,
} as const;

/** A 1×1 PNG (grey), for the contact with a photo. */
const PHOTO =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mN8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==";

const label = (kind: string, custom?: string): ContactLabelWire =>
  custom === undefined ? { kind } : { kind, custom };

/** A stored card: its book and what the server reads of it. */
interface FakeCard {
  id: string;
  bookId: string;
  card: ContactCardWire;
}

function card(parts: Partial<ContactCardWire> & { formattedName: string }): ContactCardWire {
  return {
    version: "3.0",
    oldVersion: false,
    name: { family: "", given: "", additional: "", prefix: "", suffix: "" },
    nickname: "",
    company: "",
    title: "",
    emails: [],
    phones: [],
    addresses: [],
    birthday: null,
    websites: [],
    note: "",
    hasPhoto: false,
    photo: null,
    photoProblem: null,
    unknownCount: 0,
    unknown: [],
    ...parts,
  };
}

const named = (given: string, family: string) => ({
  family,
  given,
  additional: "",
  prefix: "",
  suffix: "",
});

/** The fictional address books every mailbox finds on its first contacts sync. */
export function fakeAddressCards(): { books: AddressBookWire[]; cards: FakeCard[] } {
  const books: AddressBookWire[] = [
    { id: "b1", accountId: "a1", name: "Personal", readOnly: false, contacts: 0 },
    { id: "b2", accountId: "a1", name: "Team (Shared With You)", readOnly: true, contacts: 0 },
  ];
  const cards: FakeCard[] = [
    {
      id: "c1",
      bookId: "b1",
      card: card({
        formattedName: "Mira Okafor",
        name: named("Mira", "Okafor"),
        company: "Okafor Design",
        title: "Founder",
        emails: [
          { label: label("work"), address: "mira@okafor.example.test" },
          { label: label("home"), address: "mira.okafor@home.example.test" },
        ],
        phones: [
          { label: label("mobile"), text: "+44 7700 900123", dial: "+447700900123" },
          { label: label("work"), text: "020 7946 0018 ext. 4", dial: null },
        ],
        addresses: [
          {
            label: label("work"),
            street: "12 Example Street",
            locality: "London",
            region: "",
            code: "EC1A 1AA",
            country: "United Kingdom",
          },
        ],
        birthday: { year: 1988, month: 4, day: 21 },
        websites: ["https://okafor.example.test/"],
        note: "Met at the spring conference.",
        hasPhoto: true,
        photo: PHOTO,
      }),
    },
    {
      id: "c2",
      bookId: "b1",
      card: card({
        formattedName: "Daniel Berg",
        name: named("Daniel", "Berg"),
        emails: [{ label: label("work"), address: "daniel@berg.example.test" }],
        phones: [{ label: label("mobile"), text: "+49 151 2345 6789", dial: "+4915123456789" }],
      }),
    },
    {
      id: "c3",
      bookId: "b1",
      card: card({
        formattedName: "Zoë Müller",
        name: named("Zoë", "Müller"),
        emails: [{ label: label("home"), address: "zoe@mueller.example.test" }],
        unknownCount: 2,
        unknown: ["X-ABRELATEDNAMES", "X-SOCIALPROFILE"],
      }),
    },
    {
      id: "c4",
      bookId: "b1",
      card: card({
        formattedName: "Lena Hoffmann",
        name: named("Lena", "Hoffmann"),
        company: "Example Bakery",
        emails: [{ label: label("other", undefined), address: "lena@bakery.example.test" }],
        version: "2.1",
        oldVersion: true,
      }),
    },
    {
      id: "c5",
      bookId: "b1",
      card: card({
        formattedName: "Example Accounting",
        company: "Example Accounting",
        emails: [{ label: label("work"), address: "billing@accounting.example.test" }],
      }),
    },
    {
      id: "c6",
      bookId: "b2",
      card: card({
        formattedName: "Ana Souza",
        name: named("Ana", "Souza"),
        company: "Team",
        emails: [{ label: label("custom", "Projects"), address: "ana@team.example.test" }],
      }),
    },
    {
      id: "c7",
      bookId: "b2",
      card: card({
        formattedName: "8th Floor Reception",
        emails: [{ label: label("work"), address: "reception@team.example.test" }],
      }),
    },
  ];
  return { books, cards };
}

/** One person's contacts, as the server keeps them per owner. */
interface ContactsOf {
  books: AddressBookWire[];
  cards: FakeCard[];
  sync: ContactsSyncWire;
  /** GET polls left before a running sync finishes. */
  pollsLeft: number;
  /** Recently Written To, newest first, one entry per address. */
  recent: RecentAddressWire[];
}

const idleSync = (): ContactsSyncWire => ({
  state: "idle",
  running: false,
  background: false,
  lastSyncedAt: null,
  contacts: 0,
  startedAt: null,
  finding: false,
  booksDone: 0,
  booksTotal: 0,
  finishedAt: null,
  outcome: null,
  complete: false,
  tried: [],
  reason: null,
  limit: null,
  errorCode: null,
  errorMessage: null,
});

/** The listed name and sort key of a card under `sort`. */
function names(c: FakeCard, sort: string): { name: string; listed: string; key: string } {
  const name = c.card.formattedName || c.card.company || (c.card.emails[0]?.address ?? "");
  const { given, family } = c.card.name;
  if (sort === "last_name" && family !== "")
    return {
      name,
      listed: given === "" ? family : `${family}, ${given}`,
      key: fold(`${family} ${given}`),
    };
  return { name, listed: name, key: fold(name) };
}

/** The fake contacts of every person, by email (the owner). */
export class FakeContacts {
  /** Tests: what the next contacts syncs end with (then `synced` again). */
  readonly nextOutcomes: ContactsOutcome[] = [];
  /** Tests: GET polls a sync stays running for before it finishes (0: at once). */
  runningPolls = 0;
  /** Tests: a running sync stays running, however often it is asked about, while true. */
  holdRunning = false;
  /** Tests: every contacts request answers `403 forbidden`. */
  forbidden = false;
  /** Tests: syncs found nothing at all (no books, as for a server without contacts). */
  empty = false;
  /** Tests: requests that were throttled (`429 rate_limited`) next, one per request. */
  throttleNext = 0;
  private readonly people = new Map<string, ContactsOf>();
  private readonly clock: () => number;

  constructor(clock: () => number) {
    this.clock = clock;
  }

  private of(owner: string): ContactsOf {
    let found = this.people.get(owner);
    if (!found) {
      found = { books: [], cards: [], sync: idleSync(), pollsLeft: 0, recent: [] };
      this.people.set(owner, found);
    }
    return found;
  }

  /** Tests: adds a contact to the person's first address book (after a sync). */
  addContact(owner: string, parts: Partial<ContactCardWire> & { formattedName: string }): string {
    const of = this.of(owner);
    const id = `c${String(100 + of.cards.length)}`;
    of.cards.push({ id, bookId: of.books[0]?.id ?? "b1", card: card(parts) });
    this.recount(of);
    return id;
  }

  /**
   * Tests: background sync starts a contacts sync of the person's account (it runs until
   * asked about `runningPolls` times, or while `holdRunning`).
   */
  startBackgroundSync(owner: string): void {
    const of = this.of(owner);
    if (of.sync.state === "running") return;
    of.sync = { ...idleSync(), state: "running", running: true, background: true };
    of.sync.startedAt = this.clock();
    of.sync.finding = of.books.length === 0;
    of.sync.contacts = of.cards.length;
    of.pollsLeft = this.runningPolls;
  }

  /** Tests: the person's contacts as last synced at `at` (Unix seconds), without a sync. */
  syncedAt(owner: string, at: number): void {
    const of = this.of(owner);
    if (of.books.length === 0) {
      const seed = fakeAddressCards();
      of.books = seed.books;
      of.cards = seed.cards;
    }
    for (const b of of.books) b.lastSyncedAt = at;
    of.sync = {
      ...idleSync(),
      state: "finished",
      startedAt: at,
      finishedAt: at,
      outcome: "synced",
      complete: true,
    };
    this.recount(of);
  }

  /** The sync as the server answers it: `running` and `lastSyncedAt` filled in. */
  private view(of: ContactsOf): ContactsSyncWire {
    const times = of.books.map((b) => b.lastSyncedAt ?? 0).filter((t) => t > 0);
    return {
      ...of.sync,
      running: of.sync.state === "running",
      background: of.sync.state === "running" && of.sync.background,
      lastSyncedAt: times.length > 0 ? Math.max(...times) : null,
      tried: [...of.sync.tried],
    };
  }

  /** Tests: the person's Recently Written To. */
  recentOf(owner: string): RecentAddressWire[] {
    return [...this.of(owner).recent];
  }

  /**
   * Records the recipients a message from `owner` was accepted for (the server does
   * this after the mail server accepted them), keeping the last 500 addresses.
   */
  recordSent(owner: string, recipients: { address: string; name: string | null }[]): void {
    const of = this.of(owner);
    const at = this.clock();
    for (const r of recipients) {
      const key = addressKey(r.address);
      of.recent = of.recent.filter((x) => addressKey(x.address) !== key);
      of.recent.unshift({ address: r.address, name: r.name, lastSentAt: at });
    }
    of.recent.length = Math.min(of.recent.length, CONTACTS_LIMITS.recent);
  }

  private recount(of: ContactsOf): void {
    for (const b of of.books) b.contacts = of.cards.filter((c) => c.bookId === b.id).length;
    of.sync.contacts = of.cards.length;
  }

  private finish(of: ContactsOf): void {
    const outcome = this.nextOutcomes.shift() ?? "synced";
    const now = this.clock();
    const done: ContactsSyncWire = {
      ...idleSync(),
      state: "finished",
      startedAt: of.sync.startedAt ?? now,
      finishedAt: now,
      outcome,
    };
    if (outcome === "synced" && !this.empty) {
      if (of.books.length === 0) {
        const seed = fakeAddressCards();
        of.books = seed.books;
        of.cards = seed.cards;
      }
      for (const b of of.books) b.lastSyncedAt = now;
      done.complete = true;
    } else if (outcome === "synced") {
      done.complete = true;
    } else if (outcome === "none_found") {
      done.tried = [
        { url: "https://mail.example.test/.well-known/carddav", reason: "not_found" },
        { url: "https://mail.example.test/SOGo/dav/", reason: "not_dav" },
      ];
    } else if (outcome === "unavailable") {
      done.reason = "unreachable";
    } else if (outcome === "too_large_to_keep") {
      done.limit = "account";
    } else if (outcome === "failed") {
      done.errorCode = "dav_failed";
      done.errorMessage = "The address books could not be synced.";
    }
    of.sync = done;
    this.recount(of);
  }

  /**
   * The contacts routes below `/mail` for `owner` (`parts`: the path after `/mail/`),
   * or null when the path is not a contacts route.
   */
  route(
    method: string,
    parts: string[],
    body: unknown,
    owner: string,
    accountId: string | null,
  ): Answer | null {
    const isContacts =
      (parts[0] === "address-books" && parts.length === 1) ||
      (parts[0] === "accounts" && parts[2] === "contacts" && parts[3] === "sync") ||
      parts[0] === "contacts";
    if (!isContacts) return null;
    if (this.forbidden)
      return err(403, "forbidden", "Single sign-on sessions cannot open mail yet.");
    if (this.throttleNext > 0) {
      this.throttleNext -= 1;
      return err(429, "rate_limited", "Too many requests.", { retryAfterSeconds: 60 });
    }
    const of = this.of(owner);
    const notFound = err(404, "not_found", "Not found.");
    const path = `${method} ${parts.join("/")}`;
    if (path === "GET address-books") {
      if (accountId === null) return ok({ accounts: [] });
      return ok({
        accounts: [{ accountId, books: of.books.map((b) => ({ ...b })), sync: this.view(of) }],
      });
    }
    if (parts[0] === "accounts" && parts.length === 4) {
      if (parts[1] !== accountId) return notFound;
      if (method === "POST") {
        if (of.sync.state !== "running") {
          of.sync = {
            ...idleSync(),
            state: "running",
            running: true,
            startedAt: this.clock(),
            finding: true,
          };
          of.sync.contacts = of.cards.length;
          of.pollsLeft = this.runningPolls;
          if (this.runningPolls === 0 && !this.holdRunning) this.finish(of);
        }
        return ok(this.view(of));
      }
      if (method === "GET") {
        if (of.sync.state === "running") {
          if (of.pollsLeft <= 0 && !this.holdRunning) this.finish(of);
          else {
            of.pollsLeft = Math.max(0, of.pollsLeft - 1);
            // (Held: it stays as it is, still finding its address books.)
            if (!this.holdRunning) {
              of.sync.finding = false;
              of.sync.booksTotal = 2;
              of.sync.booksDone = 1;
            }
          }
        }
        return ok(this.view(of));
      }
      return null;
    }
    if (path === "POST contacts/query") return this.query(of, body);
    if (path === "POST contacts/complete") return this.complete(of, body);
    if (path === "POST contacts/senders") return this.senders(of, body);
    if (path === "POST contacts/recent/forget") return this.forget(of, body);
    if (method === "GET" && parts.length === 2 && parts[0] === "contacts") {
      const found = of.cards.find((c) => c.id === parts[1]);
      if (!found) return notFound;
      const book = of.books.find((b) => b.id === found.bookId);
      return ok({
        summary: this.summary(of, found, "first_name"),
        bookName: book?.name ?? "",
        card: found.card,
        unreadable: null,
      });
    }
    return null;
  }

  private summary(of: ContactsOf, c: FakeCard, sort: string): ContactSummaryWire {
    const n = names(c, sort);
    const book = of.books.find((b) => b.id === c.bookId);
    return {
      id: c.id,
      bookId: c.bookId,
      accountId: book?.accountId ?? "a1",
      name: c.card.formattedName,
      listedName: n.listed,
      letter: letterOf(n.key),
      email: c.card.emails[0]?.address ?? null,
      company: c.card.company,
      readOnly: true,
    };
  }

  private query(of: ContactsOf, body: unknown): Answer {
    const known = ["q", "accountId", "bookId", "sort", "offset", "limit"];
    if (!isObject(body) || Object.keys(body).some((k) => !known.includes(k)))
      return err(400, "invalid_body", "The request body is not valid.");
    const q = body.q ?? "";
    const sort = body.sort ?? "first_name";
    const offset = body.offset ?? 0;
    const limit = body.limit ?? CONTACTS_LIMITS.defaultPage;
    if (
      typeof q !== "string" ||
      (sort !== "first_name" && sort !== "last_name") ||
      typeof offset !== "number" ||
      typeof limit !== "number"
    )
      return err(400, "invalid_body", "The request body is not valid.");
    if (overLimits(q)) return fields("q", "too_long", "Use at most 200 characters and 10 words.");
    if (!Number.isInteger(limit) || limit < 1 || limit > CONTACTS_LIMITS.page)
      return fields("limit", "invalid", "Use a whole number from 1 to 500.");
    if (body.bookId !== undefined && !of.books.some((b) => b.id === body.bookId))
      return err(404, "not_found", "Not found.");
    if (body.accountId !== undefined && !of.books.some((b) => b.accountId === body.accountId))
      if (body.accountId !== "a1") return err(404, "not_found", "Not found.");
    const matching = of.cards
      .filter((c) => body.bookId === undefined || c.bookId === body.bookId)
      .filter((c) => {
        if (fold(q) === "") return true;
        const hay = [
          c.card.formattedName,
          c.card.company,
          c.card.nickname,
          ...c.card.emails.map((e) => e.address),
        ].join(" ");
        return wordsStart(hay, q);
      })
      .map((c) => ({ c, key: names(c, sort).key }))
      .sort((a, b) => a.key.localeCompare(b.key) || a.c.id.localeCompare(b.c.id));
    return ok({
      items: matching.slice(offset, offset + limit).map((m) => this.summary(of, m.c, sort)),
      total: matching.length,
      offset,
      limit,
    });
  }

  private complete(of: ContactsOf, body: unknown): Answer {
    if (
      !isObject(body) ||
      typeof body.q !== "string" ||
      Object.keys(body).some((k) => k !== "q" && k !== "limit") ||
      (body.limit !== undefined && typeof body.limit !== "number")
    )
      return err(400, "invalid_body", "The request body is not valid.");
    const q = body.q;
    if (overLimits(q)) return fields("q", "too_long", "Use at most 200 characters and 10 words.");
    const limit = body.limit ?? CONTACTS_LIMITS.defaultCompletions;
    if (!Number.isInteger(limit) || limit < 1 || limit > CONTACTS_LIMITS.completions)
      return fields("limit", "invalid", "Use a whole number from 1 to 10.");
    if (fold(q) === "") return ok({ contacts: [], recent: [] });
    const sentAt = (address: string) =>
      of.recent.find((r) => addressKey(r.address) === addressKey(address))?.lastSentAt ?? null;
    const seen = new Set<string>();
    const contacts: CompletionContactWire[] = [];
    for (const c of of.cards) {
      const byName = wordsStart(`${c.card.formattedName} ${c.card.company}`, q);
      for (const e of c.card.emails) {
        const key = addressKey(e.address);
        if (!(byName || wordsStart(e.address, q)) || seen.has(key)) continue;
        seen.add(key);
        contacts.push({
          contactId: c.id,
          name: c.card.formattedName,
          address: e.address,
          label: c.card.emails.length > 1 ? e.label : null,
          bookName: of.books.find((b) => b.id === c.bookId)?.name ?? "",
          lastSentAt: sentAt(e.address),
        });
      }
    }
    contacts.sort(
      (a, b) =>
        (b.lastSentAt ?? -1) - (a.lastSentAt ?? -1) ||
        a.name.toLowerCase().localeCompare(b.name.toLowerCase()),
    );
    const everyContactAddress = new Set(
      of.cards.flatMap((c) => c.card.emails.map((e) => addressKey(e.address))),
    );
    const recent = of.recent
      .filter((r) => !everyContactAddress.has(addressKey(r.address)))
      .filter((r) => wordsStart(`${r.name ?? ""} ${r.address}`, q))
      .slice(0, limit);
    return ok({ contacts: contacts.slice(0, limit), recent });
  }

  private senders(of: ContactsOf, body: unknown): Answer {
    if (!isObject(body) || !Array.isArray(body.senders) || Object.keys(body).length !== 1)
      return err(400, "invalid_body", "The request body is not valid.");
    const list = body.senders as unknown[];
    if (list.length > CONTACTS_LIMITS.senders)
      return fields("senders", "too_many", "Ask about at most 200 senders.");
    const out: SenderMatchWire[] = [];
    for (const s of list) {
      if (
        !isObject(s) ||
        typeof s.address !== "string" ||
        (s.name !== undefined && s.name !== null && typeof s.name !== "string")
      )
        return err(400, "invalid_body", "The request body is not valid.");
      const name = typeof s.name === "string" ? s.name : null;
      if (
        s.address.length > CONTACTS_LIMITS.senderChars ||
        (name?.length ?? 0) > CONTACTS_LIMITS.senderChars
      )
        return fields("senders", "too_long", "Use at most 320 characters per address and name.");
      const key = addressKey(s.address);
      const saved = of.cards.find((c) => c.card.emails.some((e) => addressKey(e.address) === key));
      const bookName = (c: FakeCard) => of.books.find((b) => b.id === c.bookId)?.name ?? "";
      let nameClash: SenderMatchWire["nameClash"] = null;
      if (!saved && name !== null && nameKey(name) !== "") {
        const clash = of.cards.find((c) => nameKey(c.card.formattedName) === nameKey(name));
        if (clash)
          nameClash = {
            contactId: clash.id,
            name: clash.card.formattedName,
            addresses: clash.card.emails.slice(0, 5).map((e) => e.address),
          };
      }
      out.push({
        address: s.address,
        saved: saved
          ? {
              contactId: saved.id,
              name: saved.card.formattedName,
              bookName: bookName(saved),
              readOnly: of.books.find((b) => b.id === saved.bookId)?.readOnly ?? true,
            }
          : null,
        nameClash,
      });
    }
    return ok({ senders: out });
  }

  private forget(of: ContactsOf, body: unknown): Answer {
    if (
      !isObject(body) ||
      Object.keys(body).some((k) => k !== "address" && k !== "all") ||
      (body.address !== undefined && typeof body.address !== "string") ||
      (body.all !== undefined && typeof body.all !== "boolean")
    )
      return err(400, "invalid_body", "The request body is not valid.");
    if (body.all === true && body.address === undefined) {
      const forgotten = of.recent.length;
      of.recent = [];
      return ok({ forgotten });
    }
    if (typeof body.address !== "string" || body.all === true)
      return fields("address", "required", "Give one address, or ask to forget all of them.");
    const key = addressKey(body.address);
    const before = of.recent.length;
    of.recent = of.recent.filter((r) => addressKey(r.address) !== key);
    return ok({ forgotten: before - of.recent.length });
  }
}

function overLimits(text: string): boolean {
  return (
    Array.from(text).length > CONTACTS_LIMITS.queryChars ||
    text.split(/\s+/u).filter(Boolean).length > CONTACTS_LIMITS.queryWords
  );
}
