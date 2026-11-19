/**
 * Built-in sample data: a fictional mailbox, taken from the approved main window
 * mockup (design/mockups/main-window.html). No real people, addresses or servers.
 *
 * Shown until WeMailIt can sync real mail. The UI labels it as sample data.
 */
import type {
  Account,
  AgendaItem,
  Attachment,
  Contact,
  Message,
  Person,
  SourceStatus,
  Tag,
} from "./model.ts";

/** The sample mailbox's "now": Wednesday 19 November 2025, 10:21 local time. */
export const SAMPLE_NOW = new Date(2025, 10, 19, 10, 21);

/** A local time `daysAgo` days before the sample day. */
function at(daysAgo: number, hour: number, minute: number): Date {
  return new Date(2025, 10, 19 - daysAgo, hour, minute);
}

// ---------------------------------------------------------------------------
// People

export const owner: Person = {
  name: "Dana Reyes",
  address: "dana.reyes@example.com",
  avatarColor: 1,
};
const danaPersonal: Person = { ...owner, address: "dana@example.org" };

const tomas: Person = {
  name: "Tomas Lindqvist",
  address: "tomas.lindqvist@example.com",
  avatarColor: 1,
};
const hiro: Person = { name: "Hiro Tanaka", address: "hiro.tanaka@example.com", avatarColor: 3 };
const ada: Person = { name: "Ada Okafor", address: "ada.okafor@example.net", avatarColor: 2 };
const marguerite: Person = {
  name: "Marguerite Vance",
  address: "marguerite.vance@example.org",
  avatarColor: 5,
};
const buildBot: Person = { name: "Build Bot", address: "ci@example.com", avatarColor: 6 };
const lena: Person = { name: "Lena Brandt", address: "lena.brandt@example.com", avatarColor: 4 };
const library: Person = {
  name: "Fernhill Public Library",
  address: "notices@fernhill-library.example",
  avatarColor: 6,
};
const priya: Person = {
  name: "Priya Natarajan",
  address: "priya.natarajan@example.com",
  avatarColor: 1,
};
const juno: Person = { name: "Juno Park", address: "juno.park@example.net", avatarColor: 2 };
const sam: Person = { name: "Sam Whitfield", address: "sam.whitfield@example.com", avatarColor: 3 };
const runningClub: Person = {
  name: "Riverside Running Club",
  address: "news@riverside-running.example",
  avatarColor: 4,
};
const creditUnion: Person = {
  name: "Northgate Credit Union",
  address: "statements@northgate-cu.example",
  avatarColor: 6,
};
const hardware: Person = {
  name: "Okafor & Bell Hardware",
  address: "orders@okafor-bell.example",
  avatarColor: 5,
};
const allStaff: Person = { name: "All Staff", address: "staff@example.com", avatarColor: 6 };

// ---------------------------------------------------------------------------
// Accounts, folders, tags

export const accounts: Account[] = [
  {
    id: "work",
    name: owner.name,
    address: owner.address,
    serverKind: "mailcow",
    color: 1,
  },
  {
    id: "personal",
    name: owner.name,
    address: danaPersonal.address,
    serverKind: "imap",
    color: 2,
  },
];

/** Folders without counts; the sample source derives counts from the conversations. */
export const folderDefs = [
  { id: "work-inbox", accountId: "work", name: "Inbox", role: "inbox" },
  { id: "work-drafts", accountId: "work", name: "Drafts", role: "drafts" },
  { id: "work-sent", accountId: "work", name: "Sent", role: "sent" },
  { id: "work-archive", accountId: "work", name: "Archive", role: "archive" },
  { id: "work-junk", accountId: "work", name: "Junk", role: "junk" },
  { id: "work-trash", accountId: "work", name: "Trash", role: "trash" },
  { id: "work-projects", accountId: "work", name: "Projects", role: "custom" },
  {
    id: "work-harbor",
    accountId: "work",
    name: "Harbor Migration",
    role: "custom",
    parentId: "work-projects",
  },
  {
    id: "work-vendor",
    accountId: "work",
    name: "Vendor Contracts",
    role: "custom",
    parentId: "work-projects",
  },
  { id: "work-receipts", accountId: "work", name: "Receipts", role: "custom" },
  { id: "personal-inbox", accountId: "personal", name: "Inbox", role: "inbox" },
  { id: "personal-drafts", accountId: "personal", name: "Drafts", role: "drafts" },
  { id: "personal-sent", accountId: "personal", name: "Sent", role: "sent" },
  { id: "personal-junk", accountId: "personal", name: "Junk", role: "junk" },
  { id: "personal-trash", accountId: "personal", name: "Trash", role: "trash" },
  { id: "personal-club", accountId: "personal", name: "Running Club", role: "custom" },
] as const;

export const tagDefs: Omit<Tag, "conversationCount">[] = [
  { id: "harbor", name: "Project Harbor", color: "cyan" },
  { id: "finance", name: "Finance", color: "green" },
  { id: "design", name: "Design", color: "blue" },
  { id: "legal", name: "Legal", color: "amber" },
  { id: "family", name: "Family", color: "pink" },
];

export const quarantine = [{ accountId: "work", heldCount: 3 }];

export const status: SourceStatus = {
  state: "sample",
  server: "mail.example.com",
  serverKind: "mailcow",
  protocolDetail: "IMAP IDLE",
  tls: "TLS 1.3",
  lastSync: at(0, 10, 20),
  storageUsedBytes: 3_200_000_000,
  storageQuotaBytes: 10_000_000_000,
};

// ---------------------------------------------------------------------------
// Conversations with their messages

/** A message as written in the fixture; ids and empty lists are filled in. */
export type MessageDef = Omit<Message, "id" | "conversationId" | "cc" | "attachments" | "unread"> &
  Partial<Pick<Message, "cc" | "attachments" | "unread">>;

/** A conversation as written in the fixture; summary fields are derived from messages. */
export interface ThreadDef {
  id: string;
  accountId: string;
  folderId: string;
  subject: string;
  participants: Person[];
  snippet: string;
  flagged?: boolean;
  tagIds?: string[];
  messages: MessageDef[];
}

function file(id: string, fileName: string, mimeType: string, kb: number): Attachment {
  return { id, fileName, mimeType, sizeBytes: kb * 1024 };
}

export const threads: ThreadDef[] = [
  {
    id: "cutover",
    accountId: "work",
    folderId: "work-inbox",
    subject: "Re: Mailcow Cutover Weekend — Final Checklist",
    participants: [tomas, hiro],
    snippet: "Attached the updated checklist and the DNS export. Rollback plan is in the doc…",
    flagged: true,
    tagIds: ["harbor"],
    messages: [
      {
        from: tomas,
        to: [owner, hiro],
        date: at(2, 16, 5),
        bodyText:
          "Kicking off the thread for the cutover. Draft checklist below — please add anything I missed before Wednesday.\n\n- Freeze mailbox changes Friday 18:00\n- Final rsync of maildirs to the new host\n- Switch MX and autodiscover records",
        signature: "— Tomas",
      },
      {
        from: hiro,
        to: [tomas, owner],
        date: at(1, 18, 47),
        bodyText:
          "Two additions from the DNS side: we should drop the TTL on the MX records to 300 by Thursday, and I'd like the new DKIM selector wm2026 published before the switch rather than after.\n\nI can be on call Saturday night until 02:00.",
        signature: "Hiro",
      },
      {
        from: tomas,
        to: [owner],
        cc: [hiro],
        date: at(0, 9, 42),
        bodyText:
          "Hi Dana,\n\nAttached the updated checklist with Hiro's DNS changes folded in, plus the current record export so we have a clean baseline. The rollback plan is in its own document — short version: if delivery tests fail by 23:30 we flip MX back and replay the queue.\n\nCould you confirm the maintenance notice goes out to all users on Thursday morning? Once that's done I think we're ready.",
        signature: "Thanks,\nTomas",
        attachments: [
          file("cutover-pdf", "cutover-checklist-v4.pdf", "application/pdf", 612),
          file("cutover-csv", "dns-records-export.csv", "text/csv", 18),
          file(
            "cutover-doc",
            "rollback-plan.docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            804,
          ),
        ],
      },
    ],
  },
  {
    id: "invoice",
    accountId: "work",
    folderId: "work-inbox",
    subject: "Invoice #4471 for October Hosting",
    participants: [ada],
    snippet: "Hi Dana, please find the October invoice attached. Payment terms are net 30…",
    tagIds: ["finance"],
    messages: [
      {
        from: ada,
        to: [owner],
        date: at(0, 9, 15),
        unread: true,
        bodyText:
          "Hi Dana,\n\nPlease find the October invoice attached. Payment terms are net 30, and the usual bank details are on the second page.\n\nLet me know if anything looks off.",
        signature: "Ada Okafor\nBilling",
        attachments: [file("invoice-pdf", "invoice-4471.pdf", "application/pdf", 96)],
      },
    ],
  },
  {
    id: "lunch",
    accountId: "personal",
    folderId: "personal-inbox",
    subject: "Lunch Thursday?",
    participants: [marguerite],
    snippet: "The new noodle place on Alder Street finally opened. Thursday at 12:30 work for you?",
    messages: [
      {
        from: marguerite,
        to: [danaPersonal],
        date: at(0, 8, 51),
        unread: true,
        bodyText:
          "The new noodle place on Alder Street finally opened. Thursday at 12:30 work for you? I can book a table.",
        signature: "M.",
      },
    ],
  },
  {
    id: "build",
    accountId: "work",
    folderId: "work-inbox",
    subject: "Nightly Build Passed: wemail-core #812",
    participants: [buildBot],
    snippet: "All 1,284 tests passed in 6m 12s. Artifacts are available for 14 days.",
    messages: [
      {
        from: buildBot,
        to: [owner],
        date: at(0, 8, 3),
        bodyText:
          "Nightly build #812 of wemail-core passed.\n\nAll 1,284 tests passed in 6m 12s. Artifacts are available for 14 days.",
      },
    ],
  },
  {
    id: "dkim",
    accountId: "work",
    folderId: "work-inbox",
    subject: "Re: DKIM Key Rotation Schedule",
    participants: [hiro],
    snippet: "New 2048-bit selector is published. Old key stays live until the 30th.",
    flagged: true,
    tagIds: ["harbor"],
    messages: [
      {
        from: hiro,
        to: [owner],
        date: at(2, 10, 2),
        bodyText:
          "Our current DKIM key is 1024-bit and three years old. I'd like to rotate to a 2048-bit key before the cutover. Proposed schedule:\n\n- Publish the new selector wm2026 on Tuesday\n- Switch signing on Wednesday\n- Remove the old key on the 30th",
        signature: "Hiro",
      },
      {
        from: owner,
        to: [hiro],
        date: at(2, 11, 20),
        bodyText:
          "Works for me. Can we check that the new selector resolves from outside before we switch signing?",
        signature: "Dana",
      },
      {
        from: hiro,
        to: [owner],
        date: at(2, 15, 45),
        bodyText: "Good idea. I'll test from two external resolvers and post the results here.",
        signature: "Hiro",
      },
      {
        from: hiro,
        to: [owner],
        date: at(1, 9, 30),
        bodyText: "Both resolvers return the new record. The signing switch is booked for today.",
        signature: "Hiro",
      },
      {
        from: hiro,
        to: [owner],
        date: at(1, 17, 20),
        unread: true,
        bodyText:
          "New 2048-bit selector is published. Old key stays live until the 30th, so mail signed before the switch still verifies.",
        signature: "Hiro",
      },
    ],
  },
  {
    id: "design-review",
    accountId: "work",
    folderId: "work-inbox",
    subject: "Design Review Notes — Composer Toolbar",
    participants: [lena],
    snippet: "Summary from today: keep formatting collapsed by default, move templates…",
    tagIds: ["design"],
    messages: [
      {
        from: lena,
        to: [owner],
        date: at(1, 15, 4),
        unread: true,
        bodyText:
          "Summary from today:\n\n- Keep formatting collapsed by default\n- Move templates into the overflow menu\n- Send stays the only primary button\n\nMarked-up screenshots attached.",
        signature: "Lena",
        attachments: [file("design-pdf", "composer-toolbar-review.pdf", "application/pdf", 2310)],
      },
    ],
  },
  {
    id: "library",
    accountId: "personal",
    folderId: "personal-inbox",
    subject: "Your Reserved Items Are Ready",
    participants: [library],
    snippet: "2 items are waiting at the Fernhill branch. Pick up by Saturday, 23 November.",
    messages: [
      {
        from: library,
        to: [danaPersonal],
        date: at(1, 11, 32),
        bodyText:
          "2 items are waiting at the Fernhill branch. Pick up by Saturday, 23 November.\n\nOpening hours: Monday to Saturday, 9:00 to 18:00.",
      },
    ],
  },
  {
    id: "sprint",
    accountId: "work",
    folderId: "work-inbox",
    subject: "Invitation: Sprint Planning — Thu 10:00",
    participants: [priya],
    snippet: "Accepted · Room Juniper · Agenda in the shared notes.",
    messages: [
      {
        from: priya,
        to: [owner, tomas],
        date: at(1, 9, 10),
        bodyText:
          "Sprint planning for the cutover sprint.\n\nThursday 10:00 – 11:00, Room Juniper. The agenda is in the shared notes.",
        signature: "Priya",
      },
    ],
  },
  {
    id: "contract",
    accountId: "work",
    folderId: "work-inbox",
    subject: "Contract Draft v3 — Support Renewal",
    participants: [juno],
    snippet: "Redlines from legal are in section 4. Could you confirm the SLA numbers?",
    flagged: true,
    tagIds: ["legal"],
    messages: [
      {
        from: juno,
        to: [owner],
        date: at(2, 14, 12),
        unread: true,
        bodyText:
          "Redlines from legal are in section 4. Could you confirm the SLA numbers? The response times changed between v2 and v3.",
        signature: "Juno Park\nLegal",
        attachments: [
          file(
            "contract-doc",
            "support-renewal-v3.docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            148,
          ),
        ],
      },
    ],
  },
  {
    id: "spam-thresholds",
    accountId: "work",
    folderId: "work-inbox",
    subject: "Re: Spam Filter Thresholds",
    participants: [sam],
    snippet: "Dropping the reject score to 12 cut quarantine volume by about a third.",
    messages: [
      {
        from: owner,
        to: [sam],
        date: at(2, 9, 5),
        bodyText:
          "Did the new reject score make a difference to the quarantine volume over the weekend?",
        signature: "Dana",
      },
      {
        from: sam,
        to: [owner],
        date: at(2, 11, 40),
        bodyText:
          "Dropping the reject score to 12 cut quarantine volume by about a third. No false positives reported so far.",
        signature: "Sam",
      },
    ],
  },
  {
    id: "route",
    accountId: "personal",
    folderId: "personal-inbox",
    subject: "Saturday Route Change",
    participants: [runningClub],
    snippet: "The bridge path is closed for repairs, so we will start from the boathouse.",
    tagIds: ["family"],
    messages: [
      {
        from: runningClub,
        to: [danaPersonal],
        date: at(3, 18, 30),
        unread: true,
        bodyText:
          "The bridge path is closed for repairs, so we will start from the boathouse this Saturday. Same time, 8:00.",
        signature: "Riverside Running Club",
      },
    ],
  },
  {
    id: "statement",
    accountId: "personal",
    folderId: "personal-inbox",
    subject: "Your November Statement Is Available",
    participants: [creditUnion],
    snippet:
      "Sign in to online banking to view your statement. We never ask for passwords by email.",
    tagIds: ["finance"],
    messages: [
      {
        from: creditUnion,
        to: [danaPersonal],
        date: at(3, 7, 0),
        bodyText:
          "Sign in to online banking to view your statement. We never ask for passwords by email.",
      },
    ],
  },
  {
    id: "order",
    accountId: "work",
    folderId: "work-inbox",
    subject: "Your Order Has Shipped",
    participants: [hardware],
    snippet: "Rack shelf kit (2) is on its way. Estimated delivery Friday.",
    messages: [
      {
        from: hardware,
        to: [owner],
        date: at(6, 14, 25),
        bodyText: "Rack shelf kit (2) is on its way. Estimated delivery Friday.",
      },
    ],
  },
  {
    id: "welcome",
    accountId: "work",
    folderId: "work-inbox",
    subject: "Welcome to the Infrastructure Team",
    participants: [priya],
    snippet: "Glad to have you on board. Here are the docs and the on-call rota.",
    messages: [
      {
        from: priya,
        to: [owner],
        date: at(8, 9, 0),
        bodyText:
          "Glad to have you on board. Here are the docs and the on-call rota.\n\nYour first on-call week starts in December.",
        signature: "Priya",
      },
    ],
  },

  // Drafts
  {
    id: "draft-notice",
    accountId: "work",
    folderId: "work-drafts",
    subject: "Maintenance Notice — Mail Migration Saturday",
    participants: [allStaff],
    snippet: "On Saturday from 22:00 mail will be unavailable for up to four hours…",
    messages: [
      {
        from: owner,
        to: [allStaff],
        date: at(0, 10, 5),
        bodyText:
          "On Saturday from 22:00 mail will be unavailable for up to four hours while we move to the new server. Nothing changes for you: your address, folders and settings stay the same.",
        signature: "Dana Reyes\nInfrastructure",
      },
    ],
  },
  {
    id: "draft-contract",
    accountId: "work",
    folderId: "work-drafts",
    subject: "Re: Contract Draft v3 — Support Renewal",
    participants: [juno],
    snippet: "The SLA numbers in section 4 match what we agreed, except…",
    messages: [
      {
        from: owner,
        to: [juno],
        date: at(1, 16, 50),
        bodyText: "The SLA numbers in section 4 match what we agreed, except",
      },
    ],
  },

  // Projects / Harbor Migration
  {
    id: "harbor-ttl",
    accountId: "work",
    folderId: "work-harbor",
    subject: "MX TTL Lowered to 300",
    participants: [hiro],
    snippet: "Done for both domains. The old 3600 TTL will have expired by Thursday noon.",
    tagIds: ["harbor"],
    messages: [
      {
        from: hiro,
        to: [owner, tomas],
        date: at(1, 19, 30),
        unread: true,
        bodyText: "Done for both domains. The old 3600 TTL will have expired by Thursday noon.",
        signature: "Hiro",
      },
    ],
  },
  {
    id: "harbor-autodiscover",
    accountId: "work",
    folderId: "work-harbor",
    subject: "Autodiscover Test Results",
    participants: [sam],
    snippet:
      "Outlook and Thunderbird both pick up the new host. Two phones still cache the old one.",
    tagIds: ["harbor"],
    messages: [
      {
        from: sam,
        to: [owner],
        date: at(1, 16, 10),
        unread: true,
        bodyText:
          "Outlook and Thunderbird both pick up the new host. Two phones still cache the old one; I'll recheck them after the cutover.",
        signature: "Sam",
      },
    ],
  },

  // Archive: older conversations with Tomas
  {
    id: "backup-retention",
    accountId: "work",
    folderId: "work-archive",
    subject: "Backup Retention Policy",
    participants: [tomas],
    snippet: "Proposal: keep daily snapshots for 14 days and weekly ones for 12 weeks.",
    messages: [
      {
        from: tomas,
        to: [owner],
        date: at(7, 13, 15),
        bodyText: "Proposal: keep daily snapshots for 14 days and weekly ones for 12 weeks.",
        signature: "Tomas",
      },
    ],
  },
  {
    id: "sogo-sharing",
    accountId: "work",
    folderId: "work-archive",
    subject: "Re: SOGo Calendar Sharing",
    participants: [tomas],
    snippet: "Shared calendars now show up for the whole team.",
    messages: [
      {
        from: tomas,
        to: [owner],
        date: at(13, 10, 40),
        bodyText: "Shared calendars now show up for the whole team.",
        signature: "Tomas",
      },
    ],
  },
  {
    id: "rack-inventory",
    accountId: "work",
    folderId: "work-archive",
    subject: "Rack Inventory Update",
    participants: [tomas],
    snippet: "Updated the inventory sheet after the hardware swap.",
    messages: [
      {
        from: tomas,
        to: [owner],
        date: at(21, 15, 0),
        bodyText: "Updated the inventory sheet after the hardware swap.",
        signature: "Tomas",
      },
    ],
  },
];

// ---------------------------------------------------------------------------
// Contacts and agenda

/** The local time zone, so the sample contact reads "Same as You" wherever it runs. */
const localTimeZone = Intl.DateTimeFormat().resolvedOptions().timeZone;

export const contacts: Contact[] = [
  {
    ...tomas,
    role: "Systems Engineer · Infrastructure",
    phone: "+1 555 0142",
    timeZone: localTimeZone,
    groups: ["Infrastructure", "On-Call"],
  },
  {
    ...hiro,
    role: "Network Engineer · Infrastructure",
    phone: "+1 555 0178",
    timeZone: localTimeZone,
    groups: ["Infrastructure", "On-Call"],
  },
  { ...ada, role: "Billing · Harborline Hosting", groups: ["Vendors"] },
  { ...lena, role: "Product Designer", groups: ["Design"] },
  { ...priya, role: "Engineering Manager · Infrastructure", groups: ["Infrastructure"] },
  { ...juno, role: "Legal Counsel", groups: ["Legal"] },
  { ...sam, role: "Postmaster · Infrastructure", groups: ["Infrastructure"] },
  { ...marguerite, groups: ["Friends"] },
];

/** Agenda items with the addresses of the people attending. */
export const agenda: (AgendaItem & { attendees: string[] })[] = [
  {
    id: "ev-sprint",
    title: "Sprint Planning",
    start: at(-1, 10, 0),
    end: at(-1, 11, 0),
    location: "Room Juniper",
    accountId: "work",
    attendees: [tomas.address, priya.address, hiro.address],
  },
  {
    id: "ev-dry-run",
    title: "Cutover Dry Run",
    start: at(-2, 14, 0),
    end: at(-2, 15, 30),
    location: "Video Call",
    accountId: "work",
    attendees: [tomas.address, hiro.address],
  },
  {
    id: "ev-cutover",
    title: "Mailcow Cutover Window",
    start: at(-3, 22, 0),
    end: at(-4, 2, 0),
    location: "On Call",
    accountId: "work",
    attendees: [tomas.address, hiro.address, sam.address],
  },
  {
    id: "ev-lunch",
    title: "Lunch With Marguerite",
    start: at(-1, 12, 30),
    end: at(-1, 13, 30),
    location: "Alder Street",
    accountId: "personal",
    attendees: [marguerite.address],
  },
];
