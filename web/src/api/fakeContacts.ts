// The fake server's contacts (rounds one to five): address books, the contacts sync,
// searching, completion with Recently Written To, the sender check, changes, lists
// (used as recipients; made, changed, undone, copied and deleted), and duplicates found,
// merged and the merge undone, with the server's wire
// shapes, checks and codes (a subset). Every person's contacts and
// recents are their own, as on the server; another person's id is a 404.
//
// The people below are fictional (example.test).

import {
  birthdayProblem,
  isEmail,
  isPhone,
  isWebsite,
  pairEntries,
  sameAddress,
  sameEmail,
  samePlace,
} from "../contacts/contactEdit.ts";
import { samePhone } from "../contacts/mergeModel.ts";
import { addressKey, fold, letterOf, nameKey, wordsStart } from "../contacts/names.ts";
import { safeFileName } from "../mail/saveFile.ts";
import type {
  AddressBookWire,
  CompletionContactWire,
  CompletionListWire,
  ContactListWire,
  ContactCardWire,
  ContactFieldsWire,
  ContactLabelWire,
  ContactsOutcome,
  ContactsSyncWire,
  ContactSummaryWire,
  DuplicateGroupWire,
  DuplicatesWire,
  MergeStepWire,
  MergeUndoPartWire,
  RecentAddressWire,
  RecipientsWire,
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
  /** Contacts and lists of one recipients request. */
  recipientIds: 500,
  /** Addresses one recipients request answers with. */
  recipients: 1000,
  /** Members of one list read (`vcard::MAX_MEMBERS`); the rest are counted as `more`. */
  listMembers: 1000,
  /** List members one recipients request looks at in all (`MAX_RECIPIENT_MEMBER_ROWS`). */
  recipientMemberRows: 5000,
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
  /** Its version on the server (the etag is `"e{version}"`). */
  version?: number;
  /** Its `UID` (members name people by it). */
  uid?: string;
  /** A list (a vCard of kind `group`): its members, each once, in the card's order. */
  members?: FakeMember[];
}

/** A list member: a card's `UID`, a plain address (`mailto:`), or one that cannot be used. */
export type FakeMember = { uid: string } | { address: string } | { unusable: true };

const isList = (c: FakeCard): boolean => c.members !== undefined;

/** A deleted card's copy under Recently Deleted. */
interface DeletedCopy {
  id: string;
  card: FakeCard;
  deletedAt: number;
  /** Part of a merge (Undo Merge). */
  mergeId?: string;
  /** The kept contact as it was before the merge (Undo Merge only, never Restore). */
  mergeKept?: boolean;
  /** A merged-away contact whose delete has not happened yet: not listed. */
  mergePending?: boolean;
}

/** A merge, kept for Undo Merge and Try The Last Step Again. */
interface FakeMerge {
  id: string;
  keptId: string;
  /** The kept contact as it was. */
  keptBefore: FakeCard;
  /** The version the merge wrote on the kept contact (null: it was not changed). */
  keptMade: number | null;
  /** Lists pointed to the kept contact: their members before and the version made. */
  lists: { cardId: string; name: string; before: FakeMember[]; made: number }[];
  /** The copies of the merged-away contacts. */
  away: string[];
}

/** Recently Deleted keeps copies this long (seconds). */
export const DELETED_KEPT_S = 30 * 24 * 3600;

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
    {
      id: "b1",
      accountId: "a1",
      name: "Personal",
      readOnly: false,
      personal: true,
      contacts: 0,
    },
    {
      id: "b2",
      accountId: "a1",
      name: "Team (Shared With You)",
      readOnly: true,
      personal: false,
      contacts: 0,
    },
  ];
  const cards: FakeCard[] = [
    {
      id: "c1",
      bookId: "b1",
      uid: "mira-okafor",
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
      uid: "daniel-berg",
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
      uid: "example-accounting",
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

/**
 * The fictional lists: "Design Team" (Mira, Daniel, a plain address, and a card that was
 * deleted) in Personal, and "Book Club" (Mira, Example Accounting) also in Personal. Kept
 * apart from the people so the round-one counts stay as they were: tests ask for them with
 * `FakeContacts.withLists` (the development server does too).
 */
export function fakeLists(): FakeCard[] {
  return [
    {
      id: "l1",
      bookId: "b1",
      card: card({ formattedName: "Design Team", version: "4.0" }),
      members: [
        { uid: "mira-okafor" },
        { uid: "daniel-berg" },
        { address: "studio@okafor.example.test" },
        { uid: "left-the-team" },
      ],
    },
    {
      id: "l2",
      bookId: "b1",
      card: card({ formattedName: "Book Club" }),
      members: [{ uid: "mira-okafor" }, { uid: "example-accounting" }],
    },
  ];
}

/**
 * The fictional possible duplicates: "Mira Okafor" again in Personal (her work address and
 * another note; likely, by the address), and "Daniel Berg" in the read-only team book
 * (possible, by the name; merged only by copying details).
 */
export function fakeDuplicates(): FakeCard[] {
  return [
    {
      id: "d1",
      bookId: "b1",
      uid: "mira-work",
      card: card({
        formattedName: "Mira Okafor",
        name: named("Mira", "Okafor"),
        company: "Okafor Design",
        title: "Creative Director",
        emails: [
          { label: label("work"), address: "Mira@Okafor.example.test" },
          { label: label("work"), address: "studio@okafor.example.test" },
        ],
        phones: [{ label: label("work"), text: "+44 20 7946 0018", dial: "+442079460018" }],
        note: "Prefers calls before noon.",
      }),
    },
    {
      id: "d2",
      bookId: "b2",
      uid: "daniel-team",
      card: card({
        formattedName: "Daniel Berg",
        name: named("Daniel", "Berg"),
        company: "Team",
        emails: [{ label: label("work"), address: "daniel.berg@team.example.test" }],
      }),
    },
  ];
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
  /** Recently Deleted, newest first. */
  deleted: DeletedCopy[];
  /** Saved on the mail server but not kept here (`kept: false`): the next sync brings them. */
  pending: FakeCard[];
  /** Lists as they were before a change, for Undo (two minutes). */
  undos: ListUndo[];
  /** Not The Same Person: pairs of contact ids (`a|b`, sorted). */
  notSame: Set<string>;
  /** Merges that can still be undone. */
  merges: FakeMerge[];
}

/** A list kept for Undo: its name and members before the change, and the version it made. */
interface ListUndo {
  id: string;
  cardId: string;
  name: string;
  members: FakeMember[];
  /** The version the change made: Undo writes only over it. */
  made: number;
  at: number;
}

/** The server's list limits (`contacts::lists`). */
export const LIST_LIMITS = {
  members: 1000,
  add: 500,
  remove: 1000,
  nameChars: 255,
  undoSeconds: 120,
} as const;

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
  /** The first sync also finds the lists of `fakeLists` (the development server's seed). */
  withLists = false;
  /**
   * The first sync also finds the cards of `fakeDuplicates`: a second Mira Okafor and a Daniel
   * Berg in the read-only book (the development server's seed).
   */
  withDuplicates = false;
  /** Tests: the next merge stops at deleting the merged-away contacts (`unavailable`). */
  mergeStopNext = false;
  /** Tests: requests that were throttled (`429 rate_limited`) next, one per request. */
  throttleNext = 0;
  /**
   * Tests: before the next change of a card is written, someone changes it on the server
   * (its job title becomes "Creative Director"), so the change finds a newer version.
   */
  changeOnServerNext = false;
  /** Tests: these contacts changed on the server, so deleting them finds a newer version. */
  readonly changedOnServer = new Set<string>();
  /** Tests: the next change (save, delete, restore, copy) cannot reach the mail server. */
  unreachableNext = false;
  /**
   * Tests: the next save (new, changed or copied) is written on the mail server but not kept
   * here (`kept: false`); a new card shows after the next sync.
   */
  notKeptNext = false;
  /** Tests: the next change of a card finds it deleted on the server (`gone`). */
  goneNext = false;
  /**
   * Tests: what `changeOnServerNext` does to the card's fields (default: the job title
   * becomes "Creative Director").
   */
  serverEdit: ((f: ContactFieldsWire) => ContactFieldsWire) | null = null;
  /** Tests: deleting these contacts finds no room for the copy (`copy_not_kept`). */
  readonly copyNotKept = new Set<string>();
  /**
   * Tests: deleting these contacts gets no answer from the mail server (`unavailable`):
   * the copy is kept, the card stays (so Restore finds it there: `exists`).
   */
  readonly noAnswerOnDelete = new Set<string>();
  private readonly people = new Map<string, ContactsOf>();
  private readonly clock: () => number;

  constructor(clock: () => number) {
    this.clock = clock;
  }

  private of(owner: string): ContactsOf {
    let found = this.people.get(owner);
    if (!found) {
      found = {
        books: [],
        cards: [],
        sync: idleSync(),
        pollsLeft: 0,
        recent: [],
        deleted: [],
        pending: [],
        undos: [],
        notSame: new Set(),
        merges: [],
      };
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
   * Tests: adds a list to the person's first address book (after a sync): members by `UID`
   * (`{ uid }`), plain addresses (`{ address }`) or unusable ones, each once, any number (past
   * 1,000 they are counted as `more`, as the engine does). `uid` is the list's own `UID`.
   */
  addList(owner: string, name: string, members: FakeMember[], uid?: string): string {
    const of = this.of(owner);
    const id = `l${String(100 + of.cards.length)}`;
    of.cards.push({
      id,
      bookId: of.books[0]?.id ?? "b1",
      card: card({ formattedName: name, version: "4.0" }),
      members,
      ...(uid === undefined ? {} : { uid }),
    });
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
    if (of.books.length === 0) this.seed(of);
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

  /** The address books a first sync finds. */
  private seed(of: ContactsOf): void {
    const seed = fakeAddressCards();
    of.books = seed.books;
    of.cards = [
      ...seed.cards,
      ...(this.withLists ? fakeLists() : []),
      ...(this.withDuplicates ? fakeDuplicates() : []),
    ];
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
    if (outcome === "synced") {
      of.cards.push(...of.pending);
      of.pending = [];
    }
    if (outcome === "synced" && !this.empty) {
      if (of.books.length === 0) this.seed(of);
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
    query = "",
  ): Answer | null {
    const isContacts =
      (parts[0] === "address-books" && parts.length === 1) ||
      (parts[0] === "address-books" && parts.length === 3 && parts[2] === "contacts") ||
      (parts[0] === "address-books" && parts.length === 3 && parts[2] === "lists") ||
      (parts[0] === "accounts" && parts[2] === "contacts" && parts[3] === "sync") ||
      (parts[0] === "accounts" && parts.length === 3 && parts[2] === "contact-duplicates") ||
      parts[0] === "contact-duplicates" ||
      parts[0] === "contact-merges" ||
      parts[0] === "contacts" ||
      parts[0] === "lists" ||
      parts[0] === "list-changes";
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
    if (method === "GET" && parts[0] === "accounts" && parts[2] === "contact-duplicates") {
      if (parts[1] !== accountId) return notFound;
      const search = new URLSearchParams(query);
      const hidden = search.get("hidden");
      if (hidden !== null && hidden !== "true" && hidden !== "false")
        return fields("hidden", "invalid", "Use true or false.");
      const found = this.duplicates(of, hidden === "true");
      // One contact's groups (the card's line).
      const one = search.get("contactId");
      if (one !== null)
        found.groups = found.groups.filter((g) => g.contacts.some((c) => c.contact.id === one));
      return ok(found);
    }
    if (path === "POST contact-duplicates/hidden") return this.hideDuplicates(of, body);
    if (path === "POST contact-merges/preview") return this.mergePreview(of, body);
    if (path === "POST contact-merges") return this.merge(of, body);
    if (method === "POST" && parts[0] === "contact-merges" && parts.length === 3) {
      if (parts[2] === "finish") return this.finishMerge(of, parts[1] ?? "");
      if (parts[2] === "undo") return this.undoMerge(of, parts[1] ?? "");
    }
    if (path === "POST contacts/query") return this.query(of, body);
    if (path === "POST contacts/complete") return this.complete(of, body);
    if (path === "POST contacts/senders") return this.senders(of, body);
    if (path === "POST contacts/recent/forget") return this.forget(of, body);
    if (path === "POST contacts/recipients") return this.recipients(of, body);
    if (path === "GET contacts/deleted") return this.deletedList(of);
    if (path === "POST contacts/delete") return this.remove(of, body);
    if (path === "POST contacts/deleted/restore") return this.restore(of, body);
    if (path === "POST contacts/export") return this.exportCards(of, body);
    if (method === "POST" && parts[0] === "address-books" && parts[2] === "lists")
      return this.createList(of, parts[1] ?? "", body);
    if (method === "PUT" && parts[0] === "lists" && parts.length === 2)
      return this.updateList(of, parts[1] ?? "", body);
    if (method === "POST" && parts[0] === "lists" && parts.length === 3 && parts[2] === "copy")
      return this.copyList(of, parts[1] ?? "", body);
    if (method === "POST" && parts[0] === "list-changes" && parts[2] === "undo")
      return this.undoList(of, parts[1] ?? "");
    if (method === "GET" && parts[0] === "contacts" && parts.length === 3 && parts[2] === "lists")
      return this.listsOfContact(of, parts[1] ?? "");
    if (method === "POST" && parts[0] === "address-books" && parts.length === 3)
      return this.create(of, parts[1] ?? "", body);
    if (method === "POST" && parts[0] === "contacts" && parts.length === 3 && parts[2] === "copy")
      return this.copy(of, parts[1] ?? "", body);
    if (method === "PUT" && parts.length === 2 && parts[0] === "contacts")
      return this.update(of, parts[1] ?? "", body);
    if (method === "GET" && parts.length === 2 && parts[0] === "contacts") {
      const found = of.cards.find((c) => c.id === parts[1]);
      if (!found) return notFound;
      return ok(this.contactView(of, found));
    }
    return null;
  }

  /** `ContactView` with the version and whether WeMailIt may change the card. */
  private contactView(of: ContactsOf, c: FakeCard) {
    const book = of.books.find((b) => b.id === c.bookId);
    const notEditable = book?.readOnly
      ? "read_only_book"
      : c.card.version !== "3.0" && c.card.version !== "4.0"
        ? "old_version"
        : null;
    // A list has no fields: Edit List changes it by member keys.
    const person = notEditable === null && !isList(c);
    return {
      summary: this.summary(of, c, "first_name"),
      bookName: book?.name ?? "",
      card: c.card,
      unreadable: null,
      revision: FakeContacts.etag(c),
      editable: notEditable === null,
      notEditable,
      // The editor's values as the server reads them from the stored card.
      fields: person ? fieldsOfFakeCard(c.card) : null,
      lockedFields: person ? lockedOf(c.card) : [],
      list: isList(c) ? this.listOf(of, c).list : null,
    };
  }

  /**
   * A list's members as the engine finds them, in the list's own book only, reading at most
   * `budget` of them (the first 1,000; the rest are `more`): a `UID` named by exactly one card
   * (a list: `nested`; none or two: not found); a plain address, the one person of the book
   * with it when there is exactly one. Also says how many were read.
   */
  private listOf(
    of: ContactsOf,
    list: FakeCard,
    budget: number = CONTACTS_LIMITS.listMembers,
  ): { list: ContactListWire; read: number } {
    const all = list.members ?? [];
    const stored = all.slice(0, CONTACTS_LIMITS.listMembers);
    const read = stored.slice(0, Math.max(0, budget));
    const out: ContactListWire = {
      members: [],
      notFound: 0,
      nested: 0,
      more: all.length - stored.length,
    };
    const inBook = of.cards.filter((p) => p.bookId === list.bookId);
    for (const m of read) {
      if ("address" in m) {
        const wanted = addressKey(m.address);
        const people = inBook.filter(
          (p) => !isList(p) && p.card.emails.some((e) => addressKey(e.address) === wanted),
        );
        const person = people.length === 1 ? people[0] : undefined;
        const key = FakeContacts.memberKey(m);
        out.members.push(
          person
            ? { contactId: person.id, name: person.card.formattedName, address: m.address, key }
            : { contactId: null, name: "", address: m.address, key },
        );
      } else if ("uid" in m) {
        const named = inBook.filter((p) => p.uid === m.uid);
        const found = named.length === 1 ? named[0] : undefined;
        if (found === undefined) out.notFound += 1;
        else if (isList(found)) out.nested += 1;
        else
          out.members.push({
            contactId: found.id,
            name: found.card.formattedName,
            address: found.card.emails[0]?.address ?? null,
            key: FakeContacts.memberKey(m),
          });
      } else out.notFound += 1;
    }
    return { list: out, read: read.length };
  }

  /** A member's key, as the engine names it (`c:<uid>` or `a:<address>`). */
  private static memberKey(m: FakeMember): string | null {
    if ("uid" in m) return `c:${m.uid.toLowerCase()}`;
    if ("address" in m) return `a:${addressKey(m.address)}`;
    return null;
  }

  private static etag(c: FakeCard): string {
    return `"e${String(c.version ?? 1)}"`;
  }

  /** The answer of a change that cannot reach the mail server (a test asked for it). */
  private unreachable(): Answer | null {
    if (!this.unreachableNext) return null;
    this.unreachableNext = false;
    return err(502, "mail_connection_failed", "The mail server could not be reached.");
  }

  private nextId(of: ContactsOf): string {
    const used = new Set([...of.cards.map((c) => c.id), ...of.deleted.map((d) => d.card.id)]);
    let n = 100 + of.cards.length;
    while (used.has(`c${String(n)}`)) n += 1;
    return `c${String(n)}`;
  }

  private create(of: ContactsOf, bookId: string, body: unknown): Answer {
    const book = of.books.find((b) => b.id === bookId);
    if (!book) return err(404, "not_found", "Not found.");
    if (!isObject(body) || Object.keys(body).some((k) => k !== "fields"))
      return err(400, "invalid_body", "The request body is not valid.");
    const fieldsIn = readFields(body.fields);
    if (!fieldsIn) return err(400, "invalid_body", "The request body is not valid.");
    if (book.readOnly) return refused();
    const problems = checkFields(fieldsIn, null);
    if (problems.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields: problems });
    const down = this.unreachable();
    if (down) return down;
    const newId = this.nextId(of);
    const c: FakeCard = {
      id: newId,
      bookId,
      card: cardOf(fieldsIn, card({ formattedName: "" })),
      version: 1,
      uid: `uid-${newId}`,
    };
    of.cards.push(c);
    this.recount(of);
    return this.savedAnswer(of, c, false);
  }

  private update(of: ContactsOf, id: string, body: unknown): Answer {
    const c = of.cards.find((x) => x.id === id);
    if (!c) return err(404, "not_found", "Not found.");
    if (
      !isObject(body) ||
      Object.keys(body).some((k) => !["revision", "base", "fields"].includes(k)) ||
      typeof body.revision !== "string"
    )
      return err(400, "invalid_body", "The request body is not valid.");
    const base = readFields(body.base);
    const next = readFields(body.fields);
    if (!base || !next) return err(400, "invalid_body", "The request body is not valid.");
    // Read-only first; then the checks (against the stored card, never `base`); then the
    // other reasons a card is not changed.
    if (isList(c)) return refused();
    const book = of.books.find((b) => b.id === c.bookId);
    if (book?.readOnly ?? true) return refused();
    const stored = fieldsOfFakeCard(c.card);
    const problems = checkFields(next, stored, lockedOf(c.card));
    if (problems.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields: problems });
    if (this.contactView(of, c).notEditable !== null) return refused();
    const down = this.unreachable();
    if (down) return down;
    if (this.goneNext) {
      this.goneNext = false;
      of.cards = of.cards.filter((x) => x.id !== c.id);
      this.recount(of);
      return ok({ outcome: "gone", contact: null, kept: false, merged: null });
    }
    if (this.changeOnServerNext) {
      this.changeOnServerNext = false;
      this.changeOnServer(c);
    }
    const now = fieldsOfFakeCard(c.card);
    // A stale revision, or a `base` that is not the stored card: nothing is written; the
    // answer carries the person's change put on the stored version.
    if (body.revision !== FakeContacts.etag(c) || !sameClean(base, now))
      return ok({
        outcome: "changed",
        contact: this.contactView(of, c),
        kept: false,
        merged: mergeFields(now, base, next),
      });
    // Only what changed from `base` is put on the card, entry by entry; the rest stays.
    c.card = cardOf(mergeFields(now, base, next), c.card);
    c.version = (c.version ?? 1) + 1;
    return this.savedAnswer(of, c, true);
  }

  /** Tests: someone changes the card on the server (as `changeOnServerNext` does). */
  private changeOnServer(c: FakeCard): void {
    const edit = this.serverEdit;
    c.card = edit
      ? cardOf(edit(fieldsOfFakeCard(c.card)), c.card)
      : { ...c.card, title: "Creative Director" };
    c.version = (c.version ?? 1) + 1;
  }

  /**
   * A `saved` answer. Not kept (the `notKeptNext` knob): saved on the mail server, but not
   * kept here until the next sync; the view is the card as written, not editable, and a
   * new card has no id yet.
   */
  private savedAnswer(of: ContactsOf, c: FakeCard, existing: boolean): Answer {
    if (!this.notKeptNext)
      return ok({ outcome: "saved", contact: this.contactView(of, c), kept: true, merged: null });
    this.notKeptNext = false;
    const view = this.contactView(of, c);
    if (!existing) {
      // Not stored here: the next sync brings it in.
      of.cards = of.cards.filter((x) => x.id !== c.id);
      of.pending.push(c);
      this.recount(of);
    }
    return ok({
      outcome: "saved",
      kept: false,
      merged: null,
      contact: {
        ...view,
        summary: { ...view.summary, id: existing ? c.id : "" },
        revision: null,
        editable: false,
        notEditable: "not_kept",
        fields: null,
        lockedFields: [],
      },
    });
  }

  private copy(of: ContactsOf, id: string, body: unknown): Answer {
    const c = of.cards.find((x) => x.id === id);
    if (!c) return err(404, "not_found", "Not found.");
    if (!isObject(body) || typeof body.bookId !== "string" || Object.keys(body).length !== 1)
      return err(400, "invalid_body", "The request body is not valid.");
    const book = of.books.find((b) => b.id === body.bookId);
    if (!book) return err(404, "not_found", "Not found.");
    if (isList(c) || book.readOnly) return refused();
    const down = this.unreachable();
    if (down) return down;
    const copyId = this.nextId(of);
    const copy: FakeCard = {
      id: copyId,
      bookId: book.id,
      card: { ...c.card },
      version: 1,
      uid: `uid-${copyId}`,
    };
    of.cards.push(copy);
    this.recount(of);
    return this.savedAnswer(of, copy, false);
  }

  /** A `ListSaveView` of a saved list (`undoId` for a change). */
  private listSaved(of: ContactsOf, c: FakeCard, undoId: string | null): Answer {
    return ok({ outcome: "saved", contact: this.contactView(of, c), kept: true, undoId });
  }

  /**
   * The members to add as the engine takes them, looked up in book `bookId`: field problems
   * for those that cannot be (another book's contact, a list, a bad address); a contact that
   * is not the person's is a 404.
   */
  private membersToAdd(
    of: ContactsOf,
    bookId: string,
    raw: unknown,
  ): { members: FakeMember[] } | Answer {
    if (raw === undefined) return { members: [] };
    if (!Array.isArray(raw)) return err(400, "invalid_body", "The request body is not valid.");
    if (raw.length > LIST_LIMITS.add)
      return fields("add", "too_many", `Add up to ${String(LIST_LIMITS.add)} members at once.`);
    const members: FakeMember[] = [];
    const problems: { field: string; code: string; message: string }[] = [];
    for (const [i, m] of raw.entries()) {
      const field = `add.${String(i)}`;
      if (!isObject(m) || Object.keys(m).some((k) => !["contactId", "address", "name"].includes(k)))
        return err(400, "invalid_body", "The request body is not valid.");
      if (typeof m.contactId === "string" && m.address === undefined && m.name === undefined) {
        const c = of.cards.find((x) => x.id === m.contactId);
        if (!c) return err(404, "not_found", "Not found.");
        if (c.bookId !== bookId)
          problems.push({
            field,
            code: "other_book",
            message: "Only contacts of the list's own address book can be members.",
          });
        else if (isList(c))
          problems.push({ field, code: "list", message: "A list cannot be put inside a list." });
        else if (c.uid === undefined)
          problems.push({
            field,
            code: "not_member",
            message: "This contact cannot be put in this list.",
          });
        else members.push({ uid: c.uid });
      } else if (
        typeof m.address === "string" &&
        m.contactId === undefined &&
        (m.name === undefined || typeof m.name === "string")
      ) {
        if (!isEmail(m.address.trim()))
          problems.push({
            field: `${field}.address`,
            code: "email",
            message: "Enter a whole email address, such as name@example.com.",
          });
        else members.push({ address: m.address.trim() });
      } else problems.push({ field, code: "invalid", message: "Give a contact or an address." });
    }
    if (problems.length > 0)
      return err(422, "validation_failed", "Some values need attention.", { fields: problems });
    return { members };
  }

  private static nameProblem(
    name: string,
  ): { field: string; code: string; message: string } | null {
    if (name.trim() === "")
      return { field: "name", code: "required", message: "Give the list a name." };
    // Characters as the engine counts them (Unicode scalar values).
    if (Array.from(name).length > LIST_LIMITS.nameChars)
      return { field: "name", code: "too_long", message: "Use at most 255 characters." };
    // eslint-disable-next-line no-control-regex
    if (/[\u0000-\u001f\u007f]/.test(name))
      return {
        field: "name",
        code: "control_characters",
        message: "Use letters, numbers and punctuation only.",
      };
    return null;
  }

  private createList(of: ContactsOf, bookId: string, body: unknown): Answer {
    const book = of.books.find((b) => b.id === bookId);
    if (!book) return err(404, "not_found", "Not found.");
    if (
      !isObject(body) ||
      Object.keys(body).some((k) => k !== "name" && k !== "members") ||
      typeof body.name !== "string"
    )
      return err(400, "invalid_body", "The request body is not valid.");
    const added = this.membersToAdd(of, bookId, body.members);
    if ("status" in added) return added;
    if (book.readOnly) return refused();
    const problem = FakeContacts.nameProblem(body.name);
    if (problem)
      return err(422, "validation_failed", "Some values need attention.", { fields: [problem] });
    const down = this.unreachable();
    if (down) return down;
    const id = `l${String(100 + of.cards.length + of.deleted.length)}`;
    const seen = new Set<string>();
    const c: FakeCard = {
      id,
      bookId,
      card: card({ formattedName: body.name.trim(), version: "4.0" }),
      version: 1,
      uid: `uid-${id}`,
      members: added.members.filter((m) => {
        const key = FakeContacts.memberKey(m) ?? "";
        if (seen.has(key)) return false;
        seen.add(key);
        return true;
      }),
    };
    of.cards.push(c);
    this.recount(of);
    return this.listSaved(of, c, null);
  }

  private updateList(of: ContactsOf, id: string, body: unknown): Answer {
    const c = of.cards.find((x) => x.id === id);
    if (!c || !isList(c)) return err(404, "not_found", "Not found.");
    if (
      !isObject(body) ||
      Object.keys(body).some((k) => !["revision", "name", "add", "remove"].includes(k)) ||
      (body.revision !== undefined &&
        body.revision !== null &&
        typeof body.revision !== "string") ||
      (body.name !== undefined && body.name !== null && typeof body.name !== "string") ||
      (body.remove !== undefined &&
        (!Array.isArray(body.remove) || !body.remove.every((k) => typeof k === "string")))
    )
      return err(400, "invalid_body", "The request body is not valid.");
    const remove: string[] = body.remove ?? [];
    if (remove.length > LIST_LIMITS.remove)
      return fields("remove", "too_many", "Remove up to 1000 members at once.");
    const added = this.membersToAdd(of, c.bookId, body.add);
    if ("status" in added) return added;
    const book = of.books.find((b) => b.id === c.bookId);
    if (book?.readOnly ?? true) return refused();
    const name = typeof body.name === "string" ? body.name : null;
    const revision = typeof body.revision === "string" ? body.revision : null;
    if (name !== null) {
      const problem = FakeContacts.nameProblem(name);
      if (problem)
        return err(422, "validation_failed", "Some values need attention.", { fields: [problem] });
      if (revision === null)
        return fields("revision", "required", "Open the list again, then save.");
    }
    const down = this.unreachable();
    if (down) return down;
    if (this.goneNext) {
      this.goneNext = false;
      of.cards = of.cards.filter((x) => x.id !== c.id);
      this.recount(of);
      return ok({ outcome: "gone", contact: null, kept: false, undoId: null });
    }
    if (this.changeOnServerNext) {
      this.changeOnServerNext = false;
      c.version = (c.version ?? 1) + 1;
      return ok({
        outcome: "changed",
        contact: this.contactView(of, c),
        kept: false,
        undoId: null,
      });
    }
    if (revision !== null && revision !== FakeContacts.etag(c))
      return ok({
        outcome: "changed",
        contact: this.contactView(of, c),
        kept: false,
        undoId: null,
      });
    const before = c.members ?? [];
    const removing = new Set(remove);
    const keys = new Set(before.map((m) => FakeContacts.memberKey(m)));
    const toAdd = added.members.filter((m) => {
      const key = FakeContacts.memberKey(m) ?? "";
      if (removing.delete(key)) return false;
      if (keys.has(key)) return false;
      keys.add(key);
      return true;
    });
    const kept = before.filter((m) => !removing.has(FakeContacts.memberKey(m) ?? ""));
    const renamed = name !== null && name.trim() !== c.card.formattedName;
    if (toAdd.length === 0 && kept.length === before.length && !renamed)
      return this.listSaved(of, c, null);
    if ((toAdd.length > 0 || kept.length !== before.length) && before.length > LIST_LIMITS.members)
      return fields("members", "too_many", "A list past 1,000 members can only be renamed.");
    if (toAdd.length > 0 && kept.length + toAdd.length > LIST_LIMITS.members)
      return fields("add", "too_many", "A list can hold up to 1000 members.");
    const undo: ListUndo = {
      id: `u${String(of.undos.length + 1)}-${String(this.clock())}`,
      cardId: c.id,
      name: c.card.formattedName,
      members: before,
      made: (c.version ?? 1) + 1,
      at: this.clock(),
    };
    c.members = [...kept, ...toAdd];
    if (renamed) c.card = { ...c.card, formattedName: name.trim() };
    c.version = undo.made;
    of.undos.push(undo);
    this.recount(of);
    return this.listSaved(of, c, undo.id);
  }

  private undoList(of: ContactsOf, undoId: string): Answer {
    const since = this.clock() - LIST_LIMITS.undoSeconds;
    of.undos = of.undos.filter((u) => u.at >= since);
    const u = of.undos.find((x) => x.id === undoId);
    if (!u) return err(404, "not_found", "Not found.");
    const down = this.unreachable();
    if (down) return down;
    of.undos = of.undos.filter((x) => x.id !== undoId);
    const c = of.cards.find((x) => x.id === u.cardId);
    if (!c) return ok({ outcome: "gone", contact: null, kept: false, undoId: null });
    if ((c.version ?? 1) !== u.made)
      return ok({
        outcome: "changed",
        contact: this.contactView(of, c),
        kept: false,
        undoId: null,
      });
    c.members = u.members;
    c.card = { ...c.card, formattedName: u.name };
    c.version = u.made + 1;
    this.recount(of);
    return this.listSaved(of, c, null);
  }

  private copyList(of: ContactsOf, id: string, body: unknown): Answer {
    const c = of.cards.find((x) => x.id === id);
    if (!c || !isList(c)) return err(404, "not_found", "Not found.");
    if (!isObject(body) || typeof body.bookId !== "string" || Object.keys(body).length !== 1)
      return err(400, "invalid_body", "The request body is not valid.");
    const book = of.books.find((b) => b.id === body.bookId);
    if (!book) return err(404, "not_found", "Not found.");
    if (book.readOnly) return refused();
    const down = this.unreachable();
    if (down) return down;
    const members: FakeMember[] = this.listOf(of, c)
      .list.members.filter((m) => m.address !== null)
      .map((m) => ({ address: m.address ?? "" }));
    const newId = `l${String(100 + of.cards.length + of.deleted.length)}`;
    const copy: FakeCard = {
      id: newId,
      bookId: book.id,
      card: card({ formattedName: c.card.formattedName || "List", version: "4.0" }),
      version: 1,
      uid: `uid-${newId}`,
      members,
    };
    of.cards.push(copy);
    this.recount(of);
    return this.listSaved(of, copy, null);
  }

  private listsOfContact(of: ContactsOf, id: string): Answer {
    const c = of.cards.find((x) => x.id === id);
    if (!c) return err(404, "not_found", "Not found.");
    if (isList(c)) return ok({ lists: [] });
    const lists = of.cards
      .filter((l) => isList(l) && l.bookId === c.bookId)
      .map((l) => ({ l, key: fold(l.card.formattedName) }))
      .sort((a, b) => a.key.localeCompare(b.key) || a.l.id.localeCompare(b.l.id))
      .map(({ l }) => {
        const member = this.listOf(of, l).list.members.find((m) => m.contactId === c.id);
        return { list: this.summary(of, l, "first_name"), memberKey: member?.key ?? null };
      });
    return ok({ lists });
  }

  // -------------------------------------------------------------------------
  // Round five: duplicates and merging (the engine's `contacts::merge`)
  // -------------------------------------------------------------------------

  /** `DuplicatesView` of the person's account: by address, phone number or name. */
  private duplicates(of: ContactsOf, withHidden: boolean): DuplicatesWire {
    const people = of.cards.filter((c) => !isList(c));
    const rank = { email: 0, phone: 1, name: 2 } as const;
    type Reason = keyof typeof rank;
    const byValue = new Map<string, number[]>();
    const add = (key: string, i: number) => {
      const list = byValue.get(key) ?? [];
      if (!list.includes(i)) list.push(i);
      byValue.set(key, list);
    };
    people.forEach((p, i) => {
      for (const e of p.card.emails) add(`email ${addressKey(e.address)}`, i);
      for (const t of p.card.phones) {
        const key = phoneKey(t.text);
        if (key !== null) add(`phone ${key}`, i);
      }
      const name = fold(p.card.formattedName).replace(/\s+/g, "");
      if (name !== "") add(`name ${name}`, i);
    });
    const edges = new Map<string, { reason: Reason; value: string }>();
    for (const [key, members] of byValue) {
      if (members.length < 2 || members.length > 50) continue;
      const reason = key.slice(0, key.indexOf(" ")) as Reason;
      for (const [x, a] of members.entries())
        for (const b of members.slice(x + 1)) {
          // The last nine digits only find numbers worth comparing; the same number joins
          // (the engine's `phone_match`; numbers only alike are not shown by this fake).
          if (
            reason === "phone" &&
            !(people[a]?.card.phones ?? []).some((p) =>
              (people[b]?.card.phones ?? []).some((q) => samePhone(p.text, q.text)),
            )
          )
            continue;
          const pairKey = `${String(Math.min(a, b))},${String(Math.max(a, b))}`;
          const was = edges.get(pairKey);
          const first = people[Math.min(a, b)];
          const value =
            reason === "email"
              ? (first?.card.emails.find((e) => `email ${addressKey(e.address)}` === key)
                  ?.address ?? "")
              : reason === "phone"
                ? (first?.card.phones.find((t) => `phone ${phoneKey(t.text) ?? ""}` === key)
                    ?.text ?? "")
                : (first?.card.formattedName ?? "");
          if (!was || rank[reason] < rank[was.reason]) edges.set(pairKey, { reason, value });
        }
    }
    const hiddenPair = (a: number, b: number) =>
      of.notSame.has(pairOf(people[a]?.id ?? "", people[b]?.id ?? ""));
    const groupsOf = (keep: (a: number, b: number) => boolean, hidden: boolean) => {
      const root = people.map((_, i) => i);
      const find = (i: number): number => {
        while (root[i] !== i) i = root[i] ?? i;
        return i;
      };
      for (const k of edges.keys()) {
        const [a = 0, b = 0] = k.split(",").map(Number);
        if (keep(a, b)) {
          const [ra, rb] = [find(a), find(b)];
          if (ra !== rb) root[Math.max(ra, rb)] = Math.min(ra, rb);
        }
      }
      const sets = new Map<number, number[]>();
      people.forEach((_, i) => sets.set(find(i), [...(sets.get(find(i)) ?? []), i]));
      const out: (DuplicateGroupWire & { first: number })[] = [];
      for (const members of sets.values()) {
        if (members.length < 2) continue;
        let best: { reason: Reason; value: string } | null = null;
        for (const [k, e] of edges) {
          const [a = 0, b = 0] = k.split(",").map(Number);
          if (keep(a, b) && members.includes(a) && (!best || rank[e.reason] < rank[best.reason]))
            best = e;
        }
        if (!best) continue;
        out.push({
          reason: best.reason,
          likely: best.reason !== "name",
          value: best.value,
          contacts: members.slice(0, 20).flatMap((i) => {
            const p = people[i];
            if (!p) return [];
            return [
              {
                contact: this.summary(of, p, "first_name"),
                bookName: of.books.find((b) => b.id === p.bookId)?.name ?? "",
                phone: p.card.phones[0]?.text ?? null,
                changed: null,
              },
            ];
          }),
          more: Math.max(0, members.length - 20),
          hidden,
          first: members[0] ?? 0,
        });
      }
      return { out, find };
    };
    const shown = groupsOf((a, b) => !hiddenPair(a, b), false);
    const apart = (a: number, b: number) => hiddenPair(a, b) && shown.find(a) !== shown.find(b);
    const hidden = groupsOf(apart, true).out;
    const sorted = (list: (DuplicateGroupWire & { first: number })[]) =>
      list.sort((x, y) => Number(!x.likely) - Number(!y.likely) || x.first - y.first);
    const all = [...sorted(shown.out), ...(withHidden ? sorted(hidden) : [])];
    const times = of.books.map((b) => b.lastSyncedAt ?? 0).filter((t) => t > 0);
    return {
      groups: all.map((g) => ({
        reason: g.reason,
        likely: g.likely,
        value: g.value,
        contacts: g.contacts,
        more: g.more,
        hidden: g.hidden,
      })),
      hidden: hidden.length,
      compared: people.length,
      notCompared: 0,
      books: of.books.length,
      syncedAt: times.length > 0 ? Math.max(...times) : null,
    };
  }

  /** Contact ids of a body (`min` to `max`, each once); a 404 when one is not the person's. */
  private contactIdsOf(
    of: ContactsOf,
    raw: unknown,
    field: string,
    min: number,
    max: number,
  ): FakeCard[] | Answer {
    if (!Array.isArray(raw) || !raw.every((i) => typeof i === "string"))
      return err(400, "invalid_body", "The request body is not valid.");
    if (raw.length < min || raw.length > max)
      return fields(
        field,
        raw.length < min ? "required" : "too_many",
        `Choose ${String(min)} to ${String(max)} contacts.`,
      );
    if (new Set(raw).size !== raw.length)
      return fields(field, "invalid", "Choose each contact once.");
    const found = raw.map((id) => of.cards.find((c) => c.id === id));
    if (found.some((c) => c === undefined)) return err(404, "not_found", "Not found.");
    return found as FakeCard[];
  }

  private readOnly(of: ContactsOf, c: FakeCard): boolean {
    return of.books.find((b) => b.id === c.bookId)?.readOnly ?? true;
  }

  private accountOf(of: ContactsOf, c: FakeCard): string {
    return of.books.find((b) => b.id === c.bookId)?.accountId ?? "a1";
  }

  private hideDuplicates(of: ContactsOf, body: unknown): Answer {
    if (
      !isObject(body) ||
      typeof body.hide !== "boolean" ||
      Object.keys(body).some((k) => k !== "contactIds" && k !== "hide")
    )
      return err(400, "invalid_body", "The request body is not valid.");
    const cards = this.contactIdsOf(of, body.contactIds, "contactIds", 2, 20);
    if (!Array.isArray(cards)) return cards;
    let changed = 0;
    for (const [i, a] of cards.entries())
      for (const b of cards.slice(i + 1)) {
        const key = pairOf(a.id, b.id);
        if (body.hide && !of.notSame.has(key)) {
          of.notSame.add(key);
          changed += 1;
        } else if (!body.hide && of.notSame.delete(key)) changed += 1;
      }
    return ok({ changed });
  }

  /** The lists of `c`'s own address book that name it. */
  private listsNaming(of: ContactsOf, c: FakeCard): FakeCard[] {
    return of.cards.filter(
      (l) =>
        isList(l) &&
        l.bookId === c.bookId &&
        c.uid !== undefined &&
        (l.members ?? []).some((m) => "uid" in m && m.uid === c.uid),
    );
  }

  private mergePreview(of: ContactsOf, body: unknown): Answer {
    if (!isObject(body) || Object.keys(body).some((k) => k !== "contactIds"))
      return err(400, "invalid_body", "The request body is not valid.");
    const cards = this.contactIdsOf(of, body.contactIds, "contactIds", 2, 5);
    if (!Array.isArray(cards)) return cards;
    if (cards.some(isList)) return refused();
    const accounts = new Set(cards.map((c) => this.accountOf(of, c)));
    const blocked =
      accounts.size > 1 ? "accounts" : cards.some((c) => this.readOnly(of, c)) ? "read_only" : null;
    const personal = (c: FakeCard) => of.books.find((b) => b.id === c.bookId)?.personal === true;
    const keep =
      [...cards].sort(
        (a, b) =>
          Number(this.readOnly(of, a)) - Number(this.readOnly(of, b)) ||
          Number(!personal(a)) - Number(!personal(b)),
      )[0] ?? cards[0];
    return ok({
      sides: cards.map((c) => ({
        contact: this.contactView(of, c),
        lists: this.listsNaming(of, c).map((l) => this.summary(of, l, "first_name")),
        personal: personal(c),
        changed: null,
      })),
      keepId: keep?.id ?? "",
      blocked,
    });
  }

  /** The kept card with the others' details joined in, the chosen fields taken. */
  private static mergedCard(
    kept: FakeCard,
    others: FakeCard[],
    choices: Record<string, unknown>,
  ): ContactCardWire {
    const all = [kept, ...others];
    const pick = (key: string) => all.find((c) => c.id === choices[key])?.card ?? null;
    const out: ContactCardWire = { ...kept.card };
    const name = pick("nameId");
    if (name) {
      out.formattedName = name.formattedName;
      out.name = name.name;
    }
    const nickname = pick("nicknameId");
    if (nickname) out.nickname = nickname.nickname;
    const company = pick("companyId");
    if (company) {
      out.company = company.company;
      out.title = company.title;
    }
    const birthday = pick("birthdayId");
    if (birthday) out.birthday = birthday.birthday ?? null;
    if (choices.bothNotes === true)
      out.note = all
        .map((c) => c.card.note)
        .filter((n) => n !== "")
        .join("\n\n");
    else {
      const note = pick("noteId");
      if (note) out.note = note.note;
    }
    const photo = pick("photoId");
    if (photo) {
      out.hasPhoto = photo.hasPhoto;
      out.photo = photo.photo ?? null;
    }
    const emails = [...out.emails];
    const phones = [...out.phones];
    const addresses = [...out.addresses];
    const websites = [...out.websites];
    let unknown = out.unknownCount;
    for (const o of others) {
      for (const e of o.card.emails)
        if (!emails.some((x) => addressKey(x.address) === addressKey(e.address))) emails.push(e);
      for (const t of o.card.phones)
        if (!phones.some((x) => samePhone(x.text, t.text))) phones.push(t);
      for (const a of o.card.addresses)
        if (!addresses.some((x) => x.street === a.street && x.locality === a.locality))
          addresses.push(a);
      for (const w of o.card.websites) if (!websites.includes(w)) websites.push(w);
      unknown += o.card.unknownCount;
    }
    return {
      ...out,
      emails,
      phones,
      addresses,
      websites,
      unknownCount: unknown,
      unknown: [...new Set([...out.unknown, ...others.flatMap((o) => o.card.unknown)])],
    };
  }

  private merge(of: ContactsOf, body: unknown): Answer {
    const known = ["keepId", "otherIds", "revisions", "choices", "copyOnly"];
    if (
      !isObject(body) ||
      Object.keys(body).some((k) => !known.includes(k)) ||
      typeof body.keepId !== "string" ||
      !Array.isArray(body.revisions) ||
      (body.choices !== undefined && !isObject(body.choices)) ||
      (body.copyOnly !== undefined && typeof body.copyOnly !== "boolean")
    )
      return err(400, "invalid_body", "The request body is not valid.");
    const others = this.contactIdsOf(of, body.otherIds, "otherIds", 1, 4);
    if (!Array.isArray(others)) return others;
    const kept = of.cards.find((c) => c.id === body.keepId);
    if (!kept) return err(404, "not_found", "Not found.");
    if (others.some((o) => o.id === kept.id))
      return fields("otherIds", "invalid", "Choose each contact once.");
    const copyOnly = body.copyOnly === true;
    const all = [kept, ...others];
    if (all.some(isList) || this.readOnly(of, kept)) return refused();
    if (
      !copyOnly &&
      others.some((o) => this.readOnly(of, o) || this.accountOf(of, o) !== this.accountOf(of, kept))
    )
      return refused();
    const choices: Record<string, unknown> = isObject(body.choices) ? body.choices : {};
    const chosen = ["nameId", "nicknameId", "companyId", "birthdayId", "noteId", "photoId"]
      .map((k) => choices[k])
      .filter((v) => v !== undefined && v !== null);
    if (chosen.some((v) => !all.some((c) => c.id === v)))
      return fields("choices", "invalid", "Choose among the contacts being merged.");
    const revisions = body.revisions as { contactId?: unknown; revision?: unknown }[];
    for (const c of all) {
      const given = revisions.find((r) => isObject(r) && r.contactId === c.id);
      if (!given || typeof given.revision !== "string")
        return fields("revisions", "required", "Open the contacts again, then merge.");
    }
    const down = this.unreachable();
    if (down) return down;
    if (this.changeOnServerNext) {
      this.changeOnServerNext = false;
      this.changeOnServer(kept);
    }
    if (
      all.some(
        (c) => revisions.find((r) => r.contactId === c.id)?.revision !== FakeContacts.etag(c),
      )
    )
      return ok({
        outcome: "changed",
        mergeId: null,
        contact: null,
        steps: [],
        finished: false,
        unknownAdded: 0,
        changed: all.map((c) => this.contactView(of, c)),
      });
    const merged = FakeContacts.mergedCard(kept, others, choices);
    const changed = JSON.stringify(merged) !== JSON.stringify(kept.card);
    if (copyOnly && !changed)
      return fields(
        "contacts",
        "unchanged",
        "This contact already has these details. Nothing was changed.",
      );
    const now = this.clock();
    const merge: FakeMerge = {
      id: `m${String(of.merges.length + 1)}-${String(now)}`,
      keptId: kept.id,
      keptBefore: { ...kept, card: { ...kept.card } },
      keptMade: null,
      lists: [],
      away: [],
    };
    const steps: MergeStepWire[] = [{ kind: "copies", name: "", state: "done", reason: null }];
    of.deleted.unshift({
      id: `d${kept.id}-${String(now)}-m`,
      card: merge.keptBefore,
      deletedAt: now,
      mergeId: merge.id,
      mergeKept: true,
    });
    if (changed) {
      kept.card = merged;
      kept.version = (kept.version ?? 1) + 1;
      merge.keptMade = kept.version;
    }
    steps.push({ kind: "save", name: kept.card.formattedName, state: "done", reason: null });
    if (!copyOnly) {
      const awayUids = new Set(others.map((o) => o.uid).filter((u) => u !== undefined));
      for (const l of of.cards.filter(
        (x) => isList(x) && (x.members ?? []).some((m) => "uid" in m && awayUids.has(m.uid)),
      )) {
        if (this.readOnly(of, l)) {
          // A list shared read only still names the merged-away contact (decision 15).
          steps.push({
            kind: "list",
            name: l.card.formattedName,
            state: "skipped",
            reason: "read_only",
          });
          continue;
        }
        const before = l.members ?? [];
        const replacement: FakeMember | null =
          l.bookId === kept.bookId && kept.uid !== undefined
            ? { uid: kept.uid }
            : kept.card.emails[0]
              ? { address: kept.card.emails[0].address }
              : null;
        const next = before.filter((m) => !("uid" in m && awayUids.has(m.uid)));
        if (
          replacement &&
          !next.some((m) => FakeContacts.memberKey(m) === FakeContacts.memberKey(replacement))
        )
          next.push(replacement);
        l.members = next;
        l.version = (l.version ?? 1) + 1;
        merge.lists.push({
          cardId: l.id,
          name: l.card.formattedName,
          before,
          made: l.version,
        });
        steps.push({ kind: "list", name: l.card.formattedName, state: "done", reason: null });
      }
      const stop = this.mergeStopNext;
      this.mergeStopNext = false;
      for (const o of others) {
        const copy: DeletedCopy = {
          id: `d${o.id}-${String(now)}`,
          card: o,
          deletedAt: now,
          mergeId: merge.id,
          mergeKept: false,
          mergePending: stop,
        };
        of.deleted.unshift(copy);
        merge.away.push(copy.id);
        if (!stop) of.cards = of.cards.filter((x) => x.id !== o.id);
        steps.push({
          kind: "delete",
          name: o.card.formattedName,
          state: stop ? "unavailable" : "done",
          reason: null,
        });
      }
    }
    of.merges.push(merge);
    this.recount(of);
    return ok(this.mergeRun(of, merge, steps, merged.unknownCount - kept.card.unknownCount));
  }

  private mergeRun(
    of: ContactsOf,
    merge: FakeMerge,
    steps: MergeStepWire[],
    unknownAdded: number,
  ): unknown {
    const kept = of.cards.find((c) => c.id === merge.keptId);
    return {
      outcome: "merged",
      mergeId: merge.id,
      contact: kept ? this.contactView(of, kept) : null,
      steps,
      finished: steps.every((s) => s.state === "done" || s.state === "skipped"),
      // A skipped list does not stop the merge; it is said, never ticked.
      unknownAdded: Math.max(0, unknownAdded),
      changed: [],
    };
  }

  private finishMerge(of: ContactsOf, id: string): Answer {
    const merge = of.merges.find((m) => m.id === id);
    if (!merge) return err(404, "not_found", "Not found.");
    const down = this.unreachable();
    if (down) return down;
    const kept = of.cards.find((c) => c.id === merge.keptId);
    const steps: MergeStepWire[] = [
      { kind: "copies", name: "", state: "done", reason: null },
      { kind: "save", name: kept?.card.formattedName ?? "", state: "done", reason: null },
      ...merge.lists.map((l) => ({
        kind: "list" as const,
        name: l.name,
        state: "done" as const,
        reason: null,
      })),
    ];
    for (const copyId of merge.away) {
      const copy = of.deleted.find((d) => d.id === copyId);
      if (!copy) continue;
      if (copy.mergePending) {
        of.cards = of.cards.filter((c) => c.id !== copy.card.id);
        copy.mergePending = false;
      }
      steps.push({
        kind: "delete",
        name: copy.card.card.formattedName,
        state: "done",
        reason: null,
      });
    }
    this.recount(of);
    return ok(this.mergeRun(of, merge, steps, 0));
  }

  private undoMerge(of: ContactsOf, id: string): Answer {
    const merge = of.merges.find((m) => m.id === id);
    if (!merge) return err(404, "not_found", "Not found.");
    const down = this.unreachable();
    if (down) return down;
    const parts: MergeUndoPartWire[] = [];
    const release = (copy: DeletedCopy | undefined) => {
      if (!copy) return;
      delete copy.mergeId;
      delete copy.mergeKept;
      delete copy.mergePending;
    };
    const drop = (copyId: string | undefined) => {
      of.deleted = of.deleted.filter((d) => d.id !== copyId);
    };
    for (const copyId of merge.away) {
      const copy = of.deleted.find((d) => d.id === copyId);
      if (!copy) continue;
      const name = copy.card.card.formattedName;
      if (copy.mergePending) {
        drop(copyId);
        parts.push({ kind: "delete", name, state: "untouched" });
      } else if (of.cards.some((c) => c.id === copy.card.id)) {
        release(copy);
        parts.push({ kind: "delete", name, state: "exists" });
      } else {
        of.cards.push({ ...copy.card, version: (copy.card.version ?? 1) + 1 });
        drop(copyId);
        parts.push({ kind: "delete", name, state: "restored" });
      }
    }
    for (const l of merge.lists) {
      const list = of.cards.find((c) => c.id === l.cardId);
      if (list && (list.version ?? 1) === l.made) {
        list.members = l.before;
        list.version = l.made + 1;
        parts.push({ kind: "list", name: l.name, state: "restored" });
      } else parts.push({ kind: "list", name: l.name, state: list ? "changed" : "gone" });
    }
    const keptCopy = of.deleted.find((d) => d.mergeId === merge.id && d.mergeKept === true);
    const kept = of.cards.find((c) => c.id === merge.keptId);
    const keptName = merge.keptBefore.card.formattedName;
    if (merge.keptMade === null) {
      drop(keptCopy?.id);
      parts.push({ kind: "save", name: keptName, state: "untouched" });
    } else if (kept && (kept.version ?? 1) === merge.keptMade) {
      kept.card = merge.keptBefore.card;
      kept.version = merge.keptMade + 1;
      drop(keptCopy?.id);
      parts.push({ kind: "save", name: keptName, state: "restored" });
    } else {
      release(keptCopy);
      parts.push({ kind: "save", name: keptName, state: kept ? "changed" : "gone" });
    }
    of.merges = of.merges.filter((m) => m.id !== merge.id);
    this.recount(of);
    return ok({ parts });
  }

  private ids(body: unknown, max: number): string[] | Answer {
    if (
      !isObject(body) ||
      !Array.isArray(body.ids) ||
      Object.keys(body).length !== 1 ||
      !body.ids.every((i) => typeof i === "string")
    )
      return err(400, "invalid_body", "The request body is not valid.");
    const ids = body.ids;
    if (ids.length === 0 || ids.length > max)
      return fields("ids", "too_many", `Give 1 to ${String(max)} contacts.`);
    return ids;
  }

  private remove(of: ContactsOf, body: unknown): Answer {
    const ids = this.ids(body, 100);
    if (!Array.isArray(ids)) return ids;
    const found = ids.map((id) => of.cards.find((c) => c.id === id));
    if (found.some((c) => c === undefined)) return err(404, "not_found", "Not found.");
    const cards = found as FakeCard[];
    if (cards.some((c) => of.books.find((b) => b.id === c.bookId)?.readOnly ?? true))
      return refused();
    const down = this.unreachable();
    if (down) return down;
    const results = cards.map((c) => {
      if (this.changedOnServer.has(c.id)) return { id: c.id, outcome: "changed", deletedId: null };
      // The copy is kept before the card is deleted; no room for it: not deleted.
      if (this.copyNotKept.has(c.id))
        return { id: c.id, outcome: "copy_not_kept", deletedId: null };
      if (this.noAnswerOnDelete.has(c.id)) {
        const kept: DeletedCopy = {
          id: `d${c.id}-${String(this.clock())}`,
          card: c,
          deletedAt: this.clock(),
        };
        of.deleted.unshift(kept);
        return { id: c.id, outcome: "unavailable", deletedId: kept.id };
      }
      of.cards = of.cards.filter((x) => x.id !== c.id);
      const copy: DeletedCopy = {
        id: `d${c.id}-${String(this.clock())}`,
        card: c,
        deletedAt: this.clock(),
      };
      of.deleted.unshift(copy);
      return { id: c.id, outcome: "deleted", deletedId: copy.id };
    });
    this.recount(of);
    return ok({ results });
  }

  private kept(of: ContactsOf): DeletedCopy[] {
    const since = this.clock() - DELETED_KEPT_S;
    of.deleted = of.deleted.filter((d) => d.deletedAt >= since);
    return of.deleted;
  }

  private deletedList(of: ContactsOf): Answer {
    // A merge with a merged-away contact not deleted yet did not finish (review L1).
    const unfinished = new Set(
      this.kept(of)
        .filter((d) => d.mergePending === true && d.mergeId !== undefined)
        .map((d) => d.mergeId),
    );
    return ok({
      items: this.kept(of)
        .filter((d) => d.mergePending !== true)
        .map((d) => {
          const book = of.books.find((b) => b.id === d.card.bookId);
          return {
            id: d.id,
            name: d.card.card.formattedName,
            email: d.card.card.emails[0]?.address ?? null,
            bookId: d.card.bookId,
            bookName: book?.name ?? "",
            account: book?.accountId ?? "",
            deletedAt: d.deletedAt,
            list: isList(d.card),
            mergeId: d.mergeId ?? null,
            mergeKept: d.mergeKept === true,
            mergeUnfinished: d.mergeId !== undefined && unfinished.has(d.mergeId),
          };
        }),
    });
  }

  private restore(of: ContactsOf, body: unknown): Answer {
    const ids = this.ids(body, 100);
    if (!Array.isArray(ids)) return ids;
    // The kept contact's earlier version of a merge, and a merged-away contact not deleted
    // yet, are put back with Undo Merge only.
    const copies = ids.map((id) =>
      this.kept(of).find((d) => d.id === id && d.mergeKept !== true && d.mergePending !== true),
    );
    if (copies.some((d) => d === undefined)) return err(404, "not_found", "Not found.");
    const down = this.unreachable();
    if (down) return down;
    const results = (copies as DeletedCopy[]).map((d) => {
      if (!of.books.some((b) => b.id === d.card.bookId))
        return { id: d.id, outcome: "book_gone", contactId: null };
      if (of.cards.some((c) => c.id === d.card.id))
        return { id: d.id, outcome: "exists", contactId: null };
      of.cards.push({ ...d.card, version: (d.card.version ?? 1) + 1 });
      of.deleted = of.deleted.filter((x) => x.id !== d.id);
      return { id: d.id, outcome: "restored", contactId: d.card.id };
    });
    this.recount(of);
    return ok({ results });
  }

  private exportCards(of: ContactsOf, body: unknown): Answer {
    let cards: FakeCard[];
    let fileName = "contacts";
    if (isObject(body) && typeof body.bookId === "string" && Object.keys(body).length === 1) {
      const book = of.books.find((b) => b.id === body.bookId);
      if (!book) return err(404, "not_found", "Not found.");
      cards = of.cards.filter((c) => c.bookId === book.id);
      fileName = book.name;
    } else {
      const ids = this.ids(body, 500);
      if (!Array.isArray(ids)) return ids;
      const found = ids.map((id) => of.cards.find((c) => c.id === id));
      if (found.some((c) => c === undefined)) return err(404, "not_found", "Not found.");
      cards = found as FakeCard[];
      if (cards.length === 1 && cards[0]) fileName = cards[0].card.formattedName;
    }
    // The server's one rule for the name (`export_file_stem`), without `.vcf`.
    return ok({
      fileName: exportFileStem(fileName),
      vcard: cards.map((c) => vcardOf(c.card)).join(""),
      count: cards.length,
      skipped: 0,
    });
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
      readOnly: book?.readOnly ?? true,
      list: isList(c),
      members: c.members?.length ?? 0,
    };
  }

  private query(of: ContactsOf, body: unknown): Answer {
    const known = ["show", "q", "accountId", "bookId", "sort", "offset", "limit"];
    if (!isObject(body) || Object.keys(body).some((k) => !known.includes(k)))
      return err(400, "invalid_body", "The request body is not valid.");
    const q = body.q ?? "";
    const show = body.show ?? "all";
    const sort = body.sort ?? "first_name";
    const offset = body.offset ?? 0;
    const limit = body.limit ?? CONTACTS_LIMITS.defaultPage;
    if (
      typeof q !== "string" ||
      (show !== "all" && show !== "people" && show !== "lists") ||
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
      .filter((c) => show === "all" || (show === "lists") === isList(c))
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
    if (fold(q) === "") return ok({ contacts: [], lists: [], recent: [] });
    const sentAt = (address: string) =>
      of.recent.find((r) => addressKey(r.address) === addressKey(address))?.lastSentAt ?? null;
    const seen = new Set<string>();
    const contacts: CompletionContactWire[] = [];
    for (const c of of.cards) {
      if (isList(c)) continue;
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
    const lists: CompletionListWire[] = of.cards
      .filter((c) => isList(c) && wordsStart(c.card.formattedName, q))
      .sort((a, b) => fold(a.card.formattedName).localeCompare(fold(b.card.formattedName)))
      .slice(0, limit)
      .map((c) => ({
        contactId: c.id,
        name: c.card.formattedName,
        members: c.members?.length ?? 0,
        bookName: of.books.find((b) => b.id === c.bookId)?.name ?? "",
      }));
    return ok({ contacts: contacts.slice(0, limit), lists, recent });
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
      const saved = of.cards.find(
        (c) => !isList(c) && c.card.emails.some((e) => addressKey(e.address) === key),
      );
      const bookName = (c: FakeCard) => of.books.find((b) => b.id === c.bookId)?.name ?? "";
      let nameClash: SenderMatchWire["nameClash"] = null;
      if (!saved && name !== null && nameKey(name) !== "") {
        const clash = of.cards.find(
          (c) => !isList(c) && nameKey(c.card.formattedName) === nameKey(name),
        );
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

  /**
   * `POST /mail/contacts/recipients`, checked in the server's order: the body's shape
   * (400), 1 to 500 ids (422), every id the person's (404 for the whole request), then each
   * person's first address and every list member, each address once. As the engine: each
   * list gives at most its first 1,000 members (the rest counted in `more`), and the request
   * stops (`truncated`) only at 1,000 addresses or 5,000 list members looked at in all.
   */
  private recipients(of: ContactsOf, body: unknown): Answer {
    if (
      !isObject(body) ||
      !Array.isArray(body.ids) ||
      Object.keys(body).length !== 1 ||
      !body.ids.every((i) => typeof i === "string")
    )
      return err(400, "invalid_body", "The request body is not valid.");
    const ids = body.ids;
    if (ids.length === 0) return fields("ids", "required", "Choose 1 to 500 contacts.");
    if (ids.length > CONTACTS_LIMITS.recipientIds)
      return fields("ids", "too_many", "Choose 1 to 500 contacts.");
    const found = [...new Set(ids)].map((id) => of.cards.find((c) => c.id === id));
    if (found.some((c) => c === undefined)) return err(404, "not_found", "Not found.");
    const out: RecipientsWire = {
      recipients: [],
      withoutAddress: 0,
      notFound: 0,
      nested: 0,
      more: 0,
      truncated: false,
    };
    const seen = new Set<string>();
    /** Adds an address (once); false when 1,000 are reached (stop). */
    const add = (name: string, address: string): boolean => {
      if (seen.has(addressKey(address))) return true;
      if (out.recipients.length >= CONTACTS_LIMITS.recipients) {
        out.truncated = true;
        return false;
      }
      seen.add(addressKey(address));
      out.recipients.push({ name, address });
      return true;
    };
    let budget: number = CONTACTS_LIMITS.recipientMemberRows;
    ids: for (const c of found as FakeCard[]) {
      if (!isList(c)) {
        const address = c.card.emails[0]?.address;
        if (address === undefined) out.withoutAddress += 1;
        else if (!add(c.card.formattedName, address)) break;
        continue;
      }
      const stored = Math.min((c.members ?? []).length, CONTACTS_LIMITS.listMembers);
      if (budget === 0 && stored > 0) {
        out.truncated = true;
        break;
      }
      const { list, read } = this.listOf(of, c, budget);
      budget -= read;
      out.notFound += list.notFound;
      out.nested += list.nested;
      out.more += list.more;
      for (const m of list.members) {
        if (m.address === null) out.withoutAddress += 1;
        else if (!add(m.name, m.address)) break ids;
      }
      if (read < stored) {
        out.truncated = true;
        break;
      }
    }
    return ok(out);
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

const refused = (): Answer =>
  err(422, "mail_action_refused", "This address book or card cannot be changed.");

/** A Not The Same Person pair, either way round. */
const pairOf = (a: string, b: string): string => (a < b ? `${a}|${b}` : `${b}|${a}`);

/**
 * The engine's `phone_key`: the ASCII digits, leading zeros dropped, the last nine; null under
 * six digits. Only a first sieve: numbers sharing it are then compared in full (`samePhone`).
 */
export function phoneKey(text: string): string | null {
  const digits = text.replace(/[^0-9]/g, "").replace(/^0+/, "");
  return digits.length < 6 ? null : digits.slice(-9);
}

const LABEL_KINDS = ["work", "home", "mobile", "fax", "other", "custom"];

function readLabel(v: unknown): ContactLabelWire | null {
  if (!isObject(v) || typeof v.kind !== "string" || !LABEL_KINDS.includes(v.kind)) return null;
  if (v.kind === "custom") return typeof v.custom === "string" ? label("custom", v.custom) : null;
  return label(v.kind);
}

/** `ContactFields` checked on its shape (400 otherwise), as the server reads it. */
function readFields(v: unknown): ContactFieldsWire | null {
  if (!isObject(v)) return null;
  const texts = [
    "given",
    "family",
    "additional",
    "nickname",
    "company",
    "title",
    "website",
    "note",
  ];
  if (!texts.every((k) => typeof v[k] === "string")) return null;
  const rows = (list: unknown, keys: string[]) =>
    Array.isArray(list) &&
    list.every(
      (r) =>
        isObject(r) && readLabel(r.label) !== null && keys.every((k) => typeof r[k] === "string"),
    );
  if (
    !rows(v.emails, ["value"]) ||
    !rows(v.phones, ["value"]) ||
    !rows(v.addresses, ["street", "locality", "region", "code", "country"])
  )
    return null;
  const b = v.birthday;
  if (
    b !== null &&
    !(
      isObject(b) &&
      Number.isInteger(b.month) &&
      Number.isInteger(b.day) &&
      (b.year === null || Number.isInteger(b.year))
    )
  )
    return null;
  return v as unknown as ContactFieldsWire;
}

/**
 * The server's checks (a subset), with its field paths and codes. `stored`: the stored
 * card's fields ("already on the card" is decided from them, never from the client's
 * `base`); `locked`: fields that must come back unchanged.
 */
function checkFields(
  f: ContactFieldsWire,
  stored: ContactFieldsWire | null,
  locked: readonly string[] = [],
) {
  const base = stored;
  const out: { field: string; code: string; message: string }[] = [];
  const add = (field: string, code: string) => {
    out.push({ field, code, message: "This value cannot be saved." });
  };
  const had = (list: { value: string }[] | undefined, v: string) =>
    (list ?? []).some((x) => x.value === v);
  // eslint-disable-next-line no-control-regex
  const control = /[\u0000-\u0008\u000b-\u001f\u007f]/;
  for (const k of ["given", "family", "additional", "nickname", "company", "title"] as const) {
    if (/[\r\n]/.test(f[k]) || control.test(f[k])) add(k, "control_characters");
    else if (f[k].length > 1000) add(k, "too_long");
  }
  if (!f.given && !f.family && !f.company && f.emails.length === 0) add("name", "required");
  for (const [list, name] of [
    [f.emails, "emails"],
    [f.phones, "phones"],
    [f.addresses, "addresses"],
  ] as const)
    if (list.length > 50) add(name, "too_many");
  const labelOk = (l: ContactLabelWire, list: { label: ContactLabelWire }[] | undefined) =>
    l.kind !== "custom" ||
    (list ?? []).some((x) => x.label.kind === "custom" && x.label.custom === l.custom);
  f.emails.forEach((e, i) => {
    if (!labelOk(e.label, base?.emails)) add(`emails.${String(i)}.label`, "custom_label");
    else if (!isEmail(e.value) && !had(base?.emails, e.value))
      add(`emails.${String(i)}.value`, "email");
  });
  f.phones.forEach((p, i) => {
    if (!labelOk(p.label, base?.phones)) add(`phones.${String(i)}.label`, "custom_label");
    else if (!isPhone(p.value) && !had(base?.phones, p.value))
      add(`phones.${String(i)}.value`, "phone");
  });
  if (f.birthday) {
    const y = f.birthday.year;
    const problem = birthdayProblem({
      d: String(f.birthday.day),
      m: String(f.birthday.month),
      y: y === null ? "" : String(y),
    });
    if (problem) add("birthday", birthdayCode(problem));
  }
  if (f.website && !isWebsite(f.website) && f.website !== base?.website) add("website", "website");
  if (f.note.length > 10000) add("note", "too_long");
  for (const k of locked) {
    const key = k as keyof ContactFieldsWire;
    if (stored && JSON.stringify(f[key]) !== JSON.stringify(stored[key])) add(k, "not_editable");
  }
  return out;
}

/** The server's code for a birthday problem the editor's check names. */
function birthdayCode(problem: string): string {
  if (problem.startsWith("Choose both")) return "day_month";
  if (problem.startsWith("Choose the day")) return "year_alone";
  if (problem.startsWith("Enter the year")) return "year";
  if (problem.endsWith("has no 29 February.")) return "leap_day";
  return "days_in_month";
}

function dialOf(text: string): string | null {
  if (!/^\+?[0-9 ()\-./]+$/.test(text)) return null;
  const digits = text.replace(/[^0-9+]/g, "");
  return digits.replace(/\D/g, "").length >= 3 ? digits : null;
}

/** The fields of a stored card (the server's `fieldsOfCard`). */
function fieldsOfFakeCard(c: ContactCardWire): ContactFieldsWire {
  return {
    given: c.name.given,
    family: c.name.family,
    additional: c.name.additional,
    nickname: c.nickname,
    company: c.company,
    title: c.title,
    emails: c.emails.map((e) => ({ label: cleanLabel(e.label), value: e.address })),
    phones: c.phones.map((p) => ({ label: cleanLabel(p.label), value: p.text })),
    addresses: c.addresses.map((a) => ({ ...a, label: cleanLabel(a.label) })),
    birthday: c.birthday
      ? { year: c.birthday.year ?? null, month: c.birthday.month, day: c.birthday.day }
      : null,
    website: c.websites[0] ?? "",
    note: c.note,
  };
}

/** The card after writing `f` onto `was` (what WeMailIt cannot show is kept). */
function cardOf(f: ContactFieldsWire, was: ContactCardWire): ContactCardWire {
  const full = [f.given, f.additional, f.family].filter(Boolean).join(" ");
  return {
    ...was,
    formattedName: full || f.company || (f.emails[0]?.value ?? ""),
    name: { ...was.name, given: f.given, family: f.family, additional: f.additional },
    nickname: f.nickname,
    company: f.company,
    title: f.title,
    emails: f.emails.map((e) => ({ label: e.label, address: e.value })),
    phones: f.phones.map((p) => ({ label: p.label, text: p.value, dial: dialOf(p.value) })),
    addresses: f.addresses.map((a) => ({ ...a })),
    birthday: f.birthday
      ? { year: f.birthday.year, month: f.birthday.month, day: f.birthday.day }
      : null,
    websites: f.website ? [f.website, ...was.websites.slice(1)] : was.websites.slice(1),
    note: f.note,
  };
}

/** A card's text for Export (the fake keeps no card text, so one is written). */
function vcardOf(c: ContactCardWire): string {
  const esc = (s: string) =>
    s.replace(/\\/g, "\\\\").replace(/\n/g, "\\n").replace(/,/g, "\\,").replace(/;/g, "\\;");
  const lines = [
    "BEGIN:VCARD",
    `VERSION:${c.version === "4.0" ? "4.0" : "3.0"}`,
    `FN:${esc(c.formattedName)}`,
    `N:${esc(c.name.family)};${esc(c.name.given)};${esc(c.name.additional)};;`,
    ...c.emails.map((e) => `EMAIL:${esc(e.address)}`),
    ...c.phones.map((p) => `TEL:${esc(p.text)}`),
    "END:VCARD",
  ];
  return `${lines.join("\r\n")}\r\n`;
}

/**
 * The export file's name without `.vcf`, by the server's one rule (core
 * `contacts::export_file_stem`): the app's file-name rule (`safeFileName`, as for
 * attachments) on `<name>.vcf`, then `.vcf` taken off; `contacts` when nothing usable is
 * left.
 */
export function exportFileStem(name: string): string {
  const file = safeFileName(`${name.trim()}.vcf`);
  const stem = file.endsWith(".vcf") ? file.slice(0, -4) : "";
  return stem.replace(/^[_.]+|[_.]+$/g, "").trim() === "" ? "contacts" : stem;
}
/** The fields the editor shows read-only (the server's `lockedFields`). */
function lockedOf(c: ContactCardWire): string[] {
  const out: string[] = [];
  // eslint-disable-next-line no-control-regex
  if (c.note.length > 10000 || /[\u0000-\u0009\u000b-\u001f\u2028\u2029]/.test(c.note))
    out.push("note");
  for (const [key, value] of [
    ["given", c.name.given],
    ["family", c.name.family],
    ["additional", c.name.additional],
    ["nickname", c.nickname],
    ["company", c.company],
    ["title", c.title],
  ] as const)
    if (value.length > 1000) out.push(key);
  return out;
}

const cleanLabel = (l: ContactLabelWire): ContactLabelWire =>
  l.kind === "custom" ? { kind: "custom", custom: l.custom ?? "" } : { kind: l.kind };

/** Fields after the server's clean-up: one-line texts trimmed, empty rows dropped. */
function cleanFields(f: ContactFieldsWire): ContactFieldsWire {
  const nl = (s: string) => s.replace(/\r\n?/g, "\n").trim();
  return {
    given: f.given.trim(),
    family: f.family.trim(),
    additional: f.additional.trim(),
    nickname: f.nickname.trim(),
    company: f.company.trim(),
    title: f.title.trim(),
    emails: f.emails
      .map((e) => ({ label: cleanLabel(e.label), value: e.value.trim() }))
      .filter((e) => e.value !== ""),
    phones: f.phones
      .map((p) => ({ label: cleanLabel(p.label), value: p.value.trim() }))
      .filter((p) => p.value !== ""),
    addresses: f.addresses
      .map((a) => ({
        label: cleanLabel(a.label),
        street: nl(a.street),
        locality: a.locality.trim(),
        region: a.region.trim(),
        code: a.code.trim(),
        country: a.country.trim(),
      }))
      .filter((a) => `${a.street}${a.locality}${a.region}${a.code}${a.country}` !== ""),
    birthday: f.birthday
      ? { year: f.birthday.year ?? null, month: f.birthday.month, day: f.birthday.day }
      : null,
    website: f.website.trim(),
    note: nl(f.note),
  };
}

/** `base` is the stored card (after the same clean-up). */
function sameClean(a: ContactFieldsWire, b: ContactFieldsWire): boolean {
  return JSON.stringify(cleanFields(a)) === JSON.stringify(cleanFields(b));
}

/**
 * The person's change (`base` to `next`) put on `now`, as the server writes it: a scalar
 * is the person's value when they changed it, else `now`'s; a list entry the person
 * changed or removed is found by value in `now` (one entry, never every equal one); a
 * changed entry not found there is added, a removed one not found is left out; added
 * entries are added.
 */
export function mergeFields(
  nowIn: ContactFieldsWire,
  baseIn: ContactFieldsWire,
  nextIn: ContactFieldsWire,
): ContactFieldsWire {
  const now = cleanFields(nowIn);
  const base = cleanFields(baseIn);
  const next = cleanFields(nextIn);
  const pick = <K extends keyof ContactFieldsWire>(k: K): ContactFieldsWire[K] =>
    JSON.stringify(base[k]) !== JSON.stringify(next[k]) ? next[k] : now[k];
  const list = <T>(
    k: "emails" | "phones" | "addresses",
    same: (a: T, b: T) => boolean,
    sameValue: (a: T, b: T) => boolean,
  ): T[] => {
    const b = base[k] as T[];
    const n = next[k] as T[];
    const out: (T | null)[] = [...(now[k] as T[])];
    const touched = out.map(() => false);
    const find = (x: T) => out.findIndex((y, i) => y !== null && !touched[i] && same(y, x));
    const added: T[] = [];
    for (const p of pairEntries(b, n, same, sameValue)) {
      if (p.same) continue;
      const from = p.b === null ? null : (b[p.b] ?? null);
      const to = p.n === null ? null : (n[p.n] ?? null);
      const at = from === null ? -1 : find(from);
      if (at >= 0) {
        touched[at] = true;
        out[at] = to;
      } else if (to !== null) added.push(to);
    }
    return [...out.filter((x): x is T => x !== null), ...added];
  };
  return {
    given: pick("given"),
    family: pick("family"),
    additional: pick("additional"),
    nickname: pick("nickname"),
    company: pick("company"),
    title: pick("title"),
    emails: list("emails", sameEmail, (a, b) => a.value === b.value),
    phones: list("phones", sameEmail, (a, b) => a.value === b.value),
    addresses: list("addresses", sameAddress, samePlace),
    birthday: pick("birthday"),
    website: pick("website"),
    note: pick("note"),
  };
}

function overLimits(text: string): boolean {
  return (
    Array.from(text).length > CONTACTS_LIMITS.queryChars ||
    text.split(/\s+/u).filter(Boolean).length > CONTACTS_LIMITS.queryWords
  );
}
