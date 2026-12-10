/**
 * Send Later and Snooze (design/mockups/send-later-snooze.html, D1 to D33): the wire
 * shapes of the server's routes (`crates/wemailit-server/src/api/later.rs`) and the
 * desktop's commands (`apps/desktop/src-tauri/src/commands/later.rs`), and one client
 * for both.
 */
import { ApiError, FieldsError, type FieldProblem } from "./types.ts";
import type { MailAddressWire, SaveDraftRequestWire, DraftSavedWire } from "./types.ts";

export type ScheduleStateWire =
  "waiting" | "paused" | "sending" | "sent" | "not_sent" | "kept" | "maybe_sent" | "held";

export type ScheduleProblemWire =
  | "unavailable"
  | "password_refused"
  | "no_password"
  | "changed_elsewhere"
  | "draft_gone"
  | "limits"
  | "recipients_refused"
  | "some_refused"
  | "held"
  | "paused_by_administrator"
  | "late"
  | "time_passed_while_editing"
  | "credentials_changed";

/** `ScheduledView`. */
export interface ScheduledWire {
  id: string;
  accountId: string;
  messageId: string;
  messageStored: boolean;
  draftId: string;
  sendAt: number;
  timeZone: string;
  state: ScheduleStateWire;
  problem: ScheduleProblemWire | null;
  attempts: number;
  nextTryAt: number;
  sentAt: number | null;
  refused: string[];
  subject: string;
  to: MailAddressWire[];
}

/** `ScheduledListView`. */
export interface ScheduledListWire {
  items: ScheduledWire[];
  accounts: {
    accountId: string;
    canSchedule: boolean;
    canSnooze: boolean;
    reason: string | null;
  }[];
  pausedByAdministrator: boolean;
}

/** `SnoozedView`. */
export interface SnoozedWire {
  id: string;
  accountId: string;
  wakeAt: number;
  timeZone: string;
  state: "snoozed" | "waking" | "woken" | "ended";
  originName: string;
  wokeBecause: "time" | "by_hand" | "new_reply" | null;
  wokeAt: number | null;
  backInFolderId: string | null;
  messageIds: string[];
  conversationId: string | null;
  subject: string;
  from: MailAddressWire | null;
  count: number;
  /** The Snoozed folder it waits in is not there any more (renamed or removed). */
  folderMissing: boolean;
}

export interface SnoozedListWire {
  items: SnoozedWire[];
  pausedByAdministrator: boolean;
}

export interface SnoozedFolderWire {
  folderId: string | null;
  suggestedFolderId: string | null;
}

/** One operation: the exchange turns it into a route or a desktop command. */
export type LaterOp =
  | { op: "scheduled" }
  | {
      op: "schedule";
      accountId: string;
      request: { draft: SaveDraftRequestWire; sendAt: number; timeZone: string };
    }
  | { op: "pause"; id: string }
  | { op: "time"; id: string; sendAt: number; timeZone: string; maySendTwice?: boolean }
  | { op: "sendNow"; id: string; maySendTwice?: boolean }
  | { op: "keep"; id: string }
  | { op: "resumeHeld" }
  | { op: "snoozed" }
  | {
      op: "snooze";
      folderId: string;
      request: {
        messageIds: string[];
        conversationIds: string[];
        wakeAt: number;
        timeZone: string;
      };
    }
  | { op: "snoozeTime"; id: string; wakeAt: number; timeZone: string }
  | { op: "wake"; id: string }
  | { op: "snoozedFolder"; accountId: string }
  | { op: "setSnoozedFolder"; accountId: string; create: boolean; folderId: string | null };

export interface LaterReply {
  status: number;
  body: unknown;
}

/** The HTTP route of an operation: method and path below `/api/v1`. */
export function laterRoute(op: LaterOp): {
  method: "GET" | "POST" | "PUT";
  path: string;
  body?: unknown;
} {
  const e = encodeURIComponent;
  switch (op.op) {
    case "scheduled":
      return { method: "GET", path: "/mail/scheduled" };
    case "schedule":
      return {
        method: "POST",
        path: `/mail/accounts/${e(op.accountId)}/scheduled`,
        body: op.request,
      };
    case "pause":
      return { method: "POST", path: `/mail/scheduled/${e(op.id)}/pause` };
    case "time":
      return {
        method: "PUT",
        path: `/mail/scheduled/${e(op.id)}/time`,
        body: {
          sendAt: op.sendAt,
          timeZone: op.timeZone,
          ...(op.maySendTwice ? { maySendTwice: true } : {}),
        },
      };
    case "sendNow":
      return {
        method: "POST",
        path: `/mail/scheduled/${e(op.id)}/send-now${op.maySendTwice ? "?maySendTwice=true" : ""}`,
      };
    case "keep":
      return { method: "POST", path: `/mail/scheduled/${e(op.id)}/keep-as-draft` };
    case "resumeHeld":
      return { method: "POST", path: "/mail/scheduled/resume-held" };
    case "snoozed":
      return { method: "GET", path: "/mail/snoozed" };
    case "snooze":
      return { method: "POST", path: `/mail/folders/${e(op.folderId)}/snooze`, body: op.request };
    case "snoozeTime":
      return {
        method: "PUT",
        path: `/mail/snoozed/${e(op.id)}/time`,
        body: { wakeAt: op.wakeAt, timeZone: op.timeZone },
      };
    case "wake":
      return { method: "POST", path: `/mail/snoozed/${e(op.id)}/wake` };
    case "snoozedFolder":
      return { method: "GET", path: `/mail/accounts/${e(op.accountId)}/snoozed-folder` };
    case "setSnoozedFolder":
      return {
        method: "PUT",
        path: `/mail/accounts/${e(op.accountId)}/snoozed-folder`,
        body: op.create ? { create: true } : { folderId: op.folderId },
      };
  }
}

/** A desktop id: a positive whole number, else 0 (answered `404` like an unknown one). */
function num(id: string): number {
  return /^[1-9][0-9]{0,15}$/.test(id) ? Number(id) : 0;
}

/** The desktop command of an operation and its arguments (ids as numbers). */
export function laterCommand(op: LaterOp): { name: string; args: Record<string, unknown> } {
  switch (op.op) {
    case "scheduled":
      return { name: "mail_scheduled", args: {} };
    case "schedule": {
      const draft = op.request.draft;
      return {
        name: "mail_schedule_send",
        args: {
          accountId: num(op.accountId),
          request: {
            ...op.request,
            draft: {
              ...draft,
              ...(draft.savedCopyId === undefined ? {} : { savedCopyId: num(draft.savedCopyId) }),
              ...(draft.link
                ? { link: { ...draft.link, messageId: num(draft.link.messageId) } }
                : {}),
            },
          },
        },
      };
    }
    case "pause":
      return { name: "mail_scheduled_pause", args: { scheduledId: num(op.id) } };
    case "time":
      return {
        name: "mail_scheduled_time",
        args: {
          scheduledId: num(op.id),
          request: {
            sendAt: op.sendAt,
            timeZone: op.timeZone,
            ...(op.maySendTwice ? { maySendTwice: true } : {}),
          },
        },
      };
    case "sendNow":
      return {
        name: "mail_scheduled_send_now",
        args: { scheduledId: num(op.id), ...(op.maySendTwice ? { maySendTwice: true } : {}) },
      };
    case "keep":
      return { name: "mail_scheduled_keep", args: { scheduledId: num(op.id) } };
    case "resumeHeld":
      // Never held in the desktop app (no administrator, no WeMailIt password): an
      // empty answer, without a command.
      return { name: "", args: {} };
    case "snoozed":
      return { name: "mail_snoozed", args: {} };
    case "snooze":
      return {
        name: "mail_snooze",
        args: {
          folderId: num(op.folderId),
          request: {
            ...op.request,
            messageIds: op.request.messageIds.map(num),
            conversationIds: op.request.conversationIds.map(num),
          },
        },
      };
    case "snoozeTime":
      return {
        name: "mail_snooze_time",
        args: { snoozeId: num(op.id), request: { wakeAt: op.wakeAt, timeZone: op.timeZone } },
      };
    case "wake":
      return { name: "mail_snooze_wake", args: { snoozeId: num(op.id) } };
    case "snoozedFolder":
      return { name: "mail_snoozed_folder", args: { accountId: num(op.accountId) } };
    case "setSnoozedFolder":
      return {
        name: "mail_set_snoozed_folder",
        args: {
          accountId: num(op.accountId),
          request: op.create
            ? { create: true }
            : { folderId: op.folderId === null ? 0 : num(op.folderId) },
        },
      };
  }
}

const isObject = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

function fieldsOf(body: unknown): FieldProblem[] {
  if (!isObject(body) || !Array.isArray(body.fields)) return [];
  return body.fields.flatMap((f: unknown) =>
    isObject(f) &&
    typeof f.field === "string" &&
    typeof f.code === "string" &&
    typeof f.message === "string"
      ? [{ field: f.field, code: f.code, message: f.message }]
      : [],
  );
}

const messageOf = (body: unknown): string =>
  isObject(body) && typeof body.message === "string" ? body.message : "";

const codeOf = (body: unknown): string | undefined =>
  isObject(body) && typeof body.code === "string" ? body.code : undefined;

/** The time zone this browser is in, an IANA name (only shown, D3). */
export function browserZone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}

/**
 * The client of the composer, the Scheduled and Snoozed views and the message menu: one
 * method per operation, each answering the body or throwing an `ApiError` whose message
 * can be shown as it is (a `FieldsError` for `422`).
 */
export class LaterStore {
  constructor(private readonly exchange: (op: LaterOp) => Promise<LaterReply>) {}

  private async run<T>(op: LaterOp, what: string, check: (b: unknown) => boolean): Promise<T> {
    let reply: LaterReply;
    try {
      reply = await this.exchange(op);
    } catch (e) {
      if (e instanceof ApiError) throw e;
      throw new ApiError(`${what} failed: WeMailIt could not be reached. Try again.`, 0);
    }
    if (reply.status === 200) {
      if (!check(reply.body)) throw new ApiError("Unexpected answer from the server", 200);
      return reply.body as T;
    }
    const message = messageOf(reply.body);
    if (reply.status === 422) {
      const fields = fieldsOf(reply.body);
      throw new FieldsError(
        fields[0]?.message ?? (message || `${what} failed: some values need attention.`),
        422,
        codeOf(reply.body) ?? "validation_failed",
        fields,
      );
    }
    if (reply.status === 404)
      throw new ApiError(
        "This is no longer on your list. Reload to see the list as it is now.",
        404,
        codeOf(reply.body),
      );
    throw new ApiError(message || `${what} failed. Try again.`, reply.status, codeOf(reply.body));
  }

  async scheduled(): Promise<ScheduledListWire> {
    const list = await this.run<ScheduledListWire>(
      { op: "scheduled" },
      "Loading scheduled messages",
      (b) => isObject(b) && Array.isArray(b.items),
    );
    this.offered = { at: Date.now(), on: !list.pausedByAdministrator };
    return list;
  }

  private offered: { at: number; on: boolean } | null = null;

  /**
   * Whether Send Later and Snooze are offered: not while the administrator has switched
   * them off (D31). Asked at most once a minute; when it cannot be asked, they are offered
   * (the server still refuses them when switched off).
   */
  async isOffered(): Promise<boolean> {
    if (this.offered && Date.now() - this.offered.at < 60_000) return this.offered.on;
    try {
      await this.scheduled();
    } catch {
      return true;
    }
    return this.offered?.on ?? true;
  }

  schedule(
    accountId: string,
    draft: SaveDraftRequestWire,
    sendAt: number,
    timeZone = browserZone(),
  ): Promise<{ saved: DraftSavedWire; item: ScheduledWire }> {
    return this.run(
      { op: "schedule", accountId, request: { draft, sendAt, timeZone } },
      "Scheduling the message",
      (b) => isObject(b) && isObject(b.item) && isObject(b.saved),
    );
  }

  pause(id: string): Promise<ScheduledWire> {
    return this.run({ op: "pause", id }, "Pausing the message", isObject);
  }

  /** Change Time; `maySendTwice`: the person confirmed it may go out twice (May Have Been Sent). */
  changeTime(
    id: string,
    sendAt: number,
    timeZone = browserZone(),
    maySendTwice = false,
  ): Promise<ScheduledWire> {
    return this.run(
      { op: "time", id, sendAt, timeZone, maySendTwice },
      "Changing the time",
      isObject,
    );
  }

  /** Send Now; `maySendTwice`: the person confirmed it may go out twice (May Have Been Sent). */
  sendNow(
    id: string,
    maySendTwice = false,
  ): Promise<{ outcome: "sent" | "not_sent"; item: ScheduledWire }> {
    return this.run(
      { op: "sendNow", id, maySendTwice },
      "Sending the message",
      (b) => isObject(b) && isObject(b.item),
    );
  }

  /** Resume All: every message Held For Your Check goes back on the schedule. */
  resumeHeld(): Promise<{ items: ScheduledWire[] }> {
    return this.run(
      { op: "resumeHeld" },
      "Resuming the held messages",
      (b) => isObject(b) && Array.isArray(b.items),
    );
  }

  keepAsDraft(id: string): Promise<ScheduledWire> {
    return this.run({ op: "keep", id }, "Keeping it as a draft", isObject);
  }

  snoozed(): Promise<SnoozedListWire> {
    return this.run(
      { op: "snoozed" },
      "Loading snoozed mail",
      (b) => isObject(b) && Array.isArray(b.items),
    );
  }

  snooze(
    folderId: string,
    selection: { messageIds: string[]; conversationIds: string[] },
    wakeAt: number,
    timeZone = browserZone(),
  ): Promise<{ snoozed: SnoozedWire[]; failed: string[] }> {
    return this.run(
      { op: "snooze", folderId, request: { ...selection, wakeAt, timeZone } },
      "Snoozing",
      (b) => isObject(b) && Array.isArray(b.snoozed),
    );
  }

  changeWake(id: string, wakeAt: number, timeZone = browserZone()): Promise<SnoozedWire> {
    return this.run({ op: "snoozeTime", id, wakeAt, timeZone }, "Changing the time", isObject);
  }

  wake(id: string): Promise<{ item: SnoozedWire; toInboxInstead: boolean }> {
    return this.run({ op: "wake", id }, "Bringing it back", (b) => isObject(b) && isObject(b.item));
  }

  snoozedFolder(accountId: string): Promise<SnoozedFolderWire> {
    return this.run({ op: "snoozedFolder", accountId }, "Loading the Snoozed folder", isObject);
  }

  createSnoozedFolder(accountId: string): Promise<SnoozedFolderWire> {
    return this.run(
      { op: "setSnoozedFolder", accountId, create: true, folderId: null },
      "Making the Snoozed folder",
      isObject,
    );
  }

  chooseSnoozedFolder(accountId: string, folderId: string): Promise<SnoozedFolderWire> {
    return this.run(
      { op: "setSnoozedFolder", accountId, create: false, folderId },
      "Choosing the folder",
      isObject,
    );
  }
}

// ------------------------------------------------------------------ times

/** Unix seconds of `d`. */
export const unix = (d: Date): number => Math.floor(d.getTime() / 1000);

/** The quick choices (D2): Later Today (in 3 hours, before 18:00), Tomorrow Morning
 * (08:00), Tomorrow Afternoon (13:00), Monday Morning (08:00). */
export function quickTimes(now: Date): { label: string; at: Date }[] {
  const at = (days: number, hour: number) => {
    const d = new Date(now);
    d.setDate(d.getDate() + days);
    d.setHours(hour, 0, 0, 0);
    return d;
  };
  const out: { label: string; at: Date }[] = [];
  const later = new Date(now.getTime() + 3 * 3600_000);
  later.setMinutes(0, 0, 0);
  if (later.getHours() < 18 && later.getDate() === now.getDate())
    out.push({ label: "Later Today", at: later });
  out.push({ label: "Tomorrow Morning", at: at(1, 8) });
  out.push({ label: "Tomorrow Afternoon", at: at(1, 13) });
  const toMonday = (8 - now.getDay()) % 7 || 7;
  out.push({ label: "Monday Morning", at: at(toMonday, 8) });
  return out;
}

/** "Thu 11 Dec, 08:00" in the browser's own language. */
export function whenText(unixSeconds: number): string {
  const d = new Date(unixSeconds * 1000);
  return d.toLocaleString(undefined, {
    weekday: "short",
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
  });
}

/** What a problem means, in one sentence. */
export function problemText(p: ScheduleProblemWire | null): string {
  switch (p) {
    case "unavailable":
      return "The mail server could not be reached.";
    case "password_refused":
      return "The mail server did not accept the saved password.";
    case "no_password":
      return "No mailbox password is saved for this account.";
    case "changed_elsewhere":
      return "The draft was changed in another mail program, so it was not sent.";
    case "draft_gone":
      return "The draft is no longer in Drafts.";
    case "limits":
      return "It is over your sending limits right now.";
    case "recipients_refused":
      return "The mail server refused every recipient.";
    case "some_refused":
      return "The mail server refused some recipients.";
    case "held":
      return "It was held: this account cannot send while you are away.";
    case "paused_by_administrator":
      return "Paused By Your Administrator.";
    case "late":
      return "It is more than an hour late. Choose what to do.";
    case "time_passed_while_editing":
      return "The time passed while it was being edited.";
    case "credentials_changed":
      return "Your sign-in or saved mailbox password changed after it was scheduled, so it waits for you to check it. Nothing was sent.";
    case null:
      return "";
  }
}
