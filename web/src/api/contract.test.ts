/**
 * Contract check: the web client and the fake server against `api/openapi.json`, the
 * contract the real server generates and tests (crates/wemailit-server/tests/openapi.rs).
 *
 * The test drives the real HTTP client (`http.ts`) against the fake server through every
 * flow the UI uses, records each request and answer, and checks that
 *
 * - every request uses a path and method the contract has,
 * - every request body matches the operation's schema (unknown fields fail, as on the
 *   server, which rejects them),
 * - every answer's status is listed for the operation and its body matches that
 *   response's schema (strictly: no fields the server would not send).
 *
 * So when the server's API changes and `api/openapi.json` is regenerated, this fails until
 * `http.ts`, `types.ts` and `fake.ts` are updated to match. A small JSON Schema subset is
 * implemented here (the keywords utoipa emits), to avoid a dependency.
 */

import { describe, expect, it } from "vitest";

import specText from "../../../api/openapi.json?raw";
import {
  buildCompleteRequest,
  initialWebState,
  newProvider,
  type WebSetupState,
} from "../setup/web/model.ts";
import {
  FAKE_ADMIN,
  FAKE_SSO_PROVIDER_ID,
  FAKE_LIMITS,
  FAKE_MAILBOX,
  FAKE_UNKNOWN_OUTCOME,
  FAKE_SETUP_CODE,
  FAKE_USER,
  FakeServer,
  type Exchange,
} from "./fake.ts";
import { mondayOf } from "./fakeCalendar.ts";
import { FAKE_LINK_PASSWORD } from "./fakeLinks.ts";
import { createPasskey, getPasskey } from "../passkeys/webauthn.ts";
import { FakeAuthenticator, seedKey } from "../test/fakeAuthenticator.ts";
import { FieldsError, type FilterRuleWire, type MailServerInput } from "./types.ts";

type Schema = Record<string, unknown>;

interface Spec {
  paths: Record<string, Record<string, Operation>>;
  components: { schemas: Record<string, Schema> };
}

interface Operation {
  requestBody?: { content: Record<string, { schema: Schema }> };
  responses: Record<string, { content?: Record<string, { schema: Schema }> }>;
}

const spec = JSON.parse(specText) as Spec;

function resolve(schema: Schema): Schema {
  const ref = schema.$ref;
  if (typeof ref !== "string") return schema;
  const name = ref.replace("#/components/schemas/", "");
  const target = spec.components.schemas[name];
  if (!target) throw new Error(`Unknown schema ${ref}`);
  return resolve(target);
}

function typeOf(value: unknown): string {
  if (value === null) return "null";
  if (Array.isArray(value)) return "array";
  if (typeof value === "number") return Number.isInteger(value) ? "integer" : "number";
  return typeof value;
}

/** Problems with `value` against `schema`; empty when it matches. */
function check(value: unknown, schemaIn: Schema, path: string, strict: boolean): string[] {
  const schema = resolve(schemaIn);
  if (Array.isArray(schema.oneOf)) {
    const matching = (schema.oneOf as Schema[]).filter(
      (s) => check(value, s, path, strict).length === 0,
    );
    return matching.length === 1
      ? []
      : [`${path}: matches ${String(matching.length)} of the oneOf alternatives`];
  }
  const problems: string[] = [];
  if (schema.type !== undefined) {
    const allowed = Array.isArray(schema.type)
      ? (schema.type as string[])
      : [schema.type as string];
    const actual = typeOf(value);
    if (!allowed.includes(actual) && !(actual === "integer" && allowed.includes("number")))
      return [`${path}: expected ${allowed.join("|")}, got ${actual}`];
  }
  if (Array.isArray(schema.enum) && !schema.enum.includes(value))
    problems.push(`${path}: ${JSON.stringify(value)} is not one of ${JSON.stringify(schema.enum)}`);
  if (typeof value === "number") {
    if (typeof schema.minimum === "number" && value < schema.minimum)
      problems.push(`${path}: below minimum`);
    if (typeof schema.maximum === "number" && value > schema.maximum)
      problems.push(`${path}: above maximum`);
  }
  if (Array.isArray(value) && schema.items)
    value.forEach((item, i) => {
      problems.push(...check(item, schema.items as Schema, `${path}[${String(i)}]`, strict));
    });
  if (typeOf(value) === "object") {
    const object = value as Record<string, unknown>;
    const properties = (schema.properties ?? {}) as Record<string, Schema>;
    for (const name of (schema.required ?? []) as string[])
      if (!(name in object)) problems.push(`${path}.${name}: required`);
    for (const [name, v] of Object.entries(object)) {
      const property = properties[name];
      if (property) problems.push(...check(v, property, `${path}.${name}`, strict));
      else if (schema.properties && (strict || schema.additionalProperties === false))
        problems.push(`${path}.${name}: not in the contract`);
    }
  }
  return problems;
}

/** The contract's path for a concrete one: `/mail/folders/f1/conversations?limit=1` →
 * `/mail/folders/{folderId}/conversations`. */
function templateOf(concrete: string): string {
  const path = concrete.split("?")[0] ?? concrete;
  if (spec.paths[path]) return path;
  const segments = path.split("/");
  const match = Object.keys(spec.paths).find((template) => {
    const parts = template.split("/");
    return (
      parts.length === segments.length &&
      parts.every((p, i) => (p.startsWith("{") && p.endsWith("}")) || p === segments[i])
    );
  });
  return match ?? path;
}

function operation(exchange: Exchange): Operation {
  const op = spec.paths[templateOf(exchange.path)]?.[exchange.method.toLowerCase()];
  if (!op) throw new Error(`${exchange.method} ${exchange.path} is not in api/openapi.json`);
  return op;
}

/** Every problem with one recorded exchange. */
function problemsWith(exchange: Exchange): string[] {
  const op = operation(exchange);
  const where = `${exchange.method} ${exchange.path}`;
  const problems: string[] = [];
  const requestSchema = op.requestBody?.content["application/json"]?.schema;
  // A calendar file travels as itself (`text/calendar`); the fake records it as
  // `{ calendarFile }`.
  const calendarFile = op.requestBody?.content["text/calendar"] !== undefined;
  if (requestSchema)
    problems.push(...check(exchange.request, requestSchema, `${where} request`, true));
  else if (calendarFile) {
    const sent = exchange.request as { calendarFile?: unknown } | undefined;
    if (typeof sent?.calendarFile !== "string")
      problems.push(`${where}: does not send the file as text/calendar`);
  } else if (exchange.request !== undefined)
    problems.push(`${where}: sends a body it does not take`);
  const response = op.responses[String(exchange.status)];
  if (!response) return [...problems, `${where}: status ${String(exchange.status)} not listed`];
  const responseSchema = response.content?.["application/json"]?.schema;
  if (responseSchema)
    problems.push(
      ...check(exchange.response, responseSchema, `${where} ${String(exchange.status)}`, true),
    );
  else if (exchange.response !== undefined)
    problems.push(`${where} ${String(exchange.status)}: has a body the contract does not list`);
  return problems;
}

function expectContract(fake: FakeServer) {
  expect(fake.exchanges.length).toBeGreaterThan(0);
  expect(fake.exchanges.flatMap(problemsWith)).toEqual([]);
}

/** A wizard state with every section filled in. */
function fullState(): WebSetupState {
  const s = initialWebState();
  return {
    ...s,
    setupCode: FAKE_SETUP_CODE,
    codeVerified: true,
    admin: {
      name: "Ada Admin",
      email: "ada@example.test",
      password: "correct horse battery",
      confirm: "correct horse battery",
      twoStep: true,
    },
    mail: { ...s.mail, mailcowHost: "mail.example.test", apiKey: "key-1" },
    local: { ...s.local, selfRegistration: true, selfRegDomains: "example.test" },
    mailbox: { ...s.mailbox, domains: ["example.test"] },
    sso: {
      ...s.sso,
      providers: [
        {
          ...newProvider(1, "authentik"),
          name: "Example SSO",
          issuer: "https://sso.example.test/application/o/wemailit/",
          clientId: "wemailit",
          clientSecret: "secret-1",
          adminGroup: "admins",
        },
        { ...newProvider(2, "google"), name: "Google", clientId: "g", clientSecret: "s" },
        {
          ...newProvider(3, "entra_id"),
          name: "Entra",
          issuer: "https://login.example.test/tenant/v2.0",
          clientId: "e",
          clientSecret: "s",
          newPeople: "administrator_added_only",
        },
      ],
    },
  };
}

describe("contract with api/openapi.json", () => {
  it("has every path the client and the fake use", () => {
    for (const path of [
      "/setup/status",
      "/setup/session",
      "/setup/mail-server/detect",
      "/setup/sso/test",
      "/setup/complete",
      "/auth/methods",
      "/auth/login",
      "/auth/recovery",
      "/auth/session",
      "/auth/logout",
      "/mail/accounts",
      "/mail/accounts/{accountId}/folders",
      "/mail/accounts/{accountId}/sync",
      "/mail/folders/{folderId}/conversations",
      "/mail/conversations/{conversationId}",
      "/mail/messages/{messageId}/body",
      "/mail/messages/{messageId}/attachments/{index}",
      "/mail/messages/{messageId}/images",
      "/mail/messages/{messageId}/html/with-images",
      "/mail/limits",
      "/mail/search",
      "/mail/accounts/{accountId}/send",
      "/mail/accounts/{accountId}/sent-copies/{idempotencyKey}",
      "/mail/accounts/{accountId}/drafts",
      "/mail/accounts/{accountId}/drafts-folder",
      "/mail/messages/{messageId}/draft",
      "/mail/folders/{folderId}/flags",
      "/mail/folders/{folderId}/move",
      "/mail/folders/{folderId}/tags",
      "/mail/folders/{folderId}/tag-rules",
      "/mail/tags",
      "/mail/tags/adopt",
      "/mail/tags/common",
      "/mail/tags/{tagId}",
      "/mail/tags/{tagId}/remove",
      "/mail/tags/{tagId}/restore",
      "/mail/tags/{tagId}/conversations",
      "/mail/tags/{tagId}/places",
      "/mail/signatures",
      "/mail/signatures/{signatureId}",
      "/mail/signatures/{signatureId}/remove",
      "/mail/signatures/{signatureId}/restore",
      "/mail/signature-defaults",
      "/mail/signature-settings",
      "/mail/templates",
      "/mail/templates/{templateId}",
      "/mail/templates/{templateId}/files/{fileId}",
      "/mail/templates/{templateId}/remove",
      "/mail/templates/{templateId}/restore",
      "/mail/sync-settings",
      "/mail/sync-status",
      "/mail/accounts/{accountId}/filters",
      "/mail/accounts/{accountId}/filters/apply",
      "/mail/accounts/{accountId}/vacation",
      "/mail/address-books",
      "/mail/accounts/{accountId}/contacts/sync",
      "/mail/contacts/query",
      "/mail/contacts/{contactId}",
      "/mail/contacts/complete",
      "/mail/contacts/senders",
      "/mail/contacts/recent/forget",
      "/mail/contacts/recipients",
      "/mail/calendars",
      "/mail/accounts/{accountId}/calendars/sync",
      "/mail/calendars/{calendarId}/shown",
      "/mail/calendars/events",
      "/mail/calendars/events/{eventId}",
      "/mail/calendars/events/{eventId}/editor",
      "/mail/calendars/events/{eventId}/delete",
      "/mail/calendars/events/{eventId}/answer",
      "/mail/calendars/search",
      "/mail/messages/{messageId}/invitation",
      "/mail/messages/{messageId}/invitation/answer",
      "/mail/messages/{messageId}/invitation/update",
      "/mail/messages/{messageId}/invitation/remove",
      "/mail/messages/{messageId}/invitation/add",
      "/mail/calendars/{calendarId}/events",
      "/mail/calendars/deleted",
      "/mail/calendars/deleted/restore",
      "/mail/calendars/reminders",
      "/mail/calendars/reminders/state",
      "/mail/calendar-settings",
      "/mail/accounts/{accountId}/calendars/subscriptions",
      "/mail/calendars/{calendarId}/subscription",
      "/mail/calendars/{calendarId}/subscription/refresh",
      "/mail/calendars/{calendarId}/subscription/restore",
      "/mail/calendars/subscriptions/removed",
      "/mail/calendars/{calendarId}/import",
      "/mail/calendars/imports/{token}",
      "/mail/calendars/imports/{token}/preview",
      "/mail/calendars/imports/{token}/events",
      "/auth/password",
      "/auth/two-step",
      "/auth/two-step/code",
      "/auth/two-step/recovery-code",
      "/auth/two-step/setup",
      "/auth/two-step/setup/confirm",
      "/auth/two-step/recovery-codes",
      "/auth/two-step/finish",
      "/auth/two-step/cancel",
      "/account/security",
      "/account/confirm",
      "/account/two-step/setup",
      "/account/two-step/setup/confirm",
      "/account/two-step/recovery-codes",
      "/account/two-step/disable",
      "/account/trusted-browsers",
      "/account/trusted-browsers/{browserId}",
      "/account/sessions",
      "/account/sessions/{sessionId}",
      "/admin/two-step",
      "/admin/two-step/people/{userId}/reset",
      "/admin/single-sign-on",
      "/admin/single-sign-on/providers/{providerId}/people/{userId}/allow-relink",
      "/admin/single-sign-on/providers/{providerId}/people/{userId}/cancel-relink",
      "/admin/single-sign-on/providers/{providerId}/allow-relink-all",
      "/admin/single-sign-on/providers/{providerId}",
      "/admin/single-sign-on/providers/{providerId}/check",
      "/admin/single-sign-on/providers/{providerId}/remove",
      "/admin/single-sign-on/providers/{providerId}/people/{userId}/remove-link",
      "/admin/single-sign-on/providers/{providerId}/invitations",
      "/admin/single-sign-on/providers/{providerId}/invitations/{invitationId}/cancel",
      "/admin/people",
      "/admin/people/{userId}",
      "/admin/people/{userId}/block",
      "/admin/people/{userId}/unblock",
      "/admin/people/{userId}/password-link",
      "/admin/people/{userId}/password-link/withdraw",
      "/set-password/check",
      "/set-password/set",
      "/account/password-link-notice",
      "/account/password-link-notice/dismiss",
      "/admin/people/{userId}/mailcow/block",
      "/admin/people/{userId}/mailcow/allow",
      "/admin/devices",
      "/admin/devices/{deviceId}/lock",
      "/admin/devices/{deviceId}/unlock",
      "/admin/devices/{deviceId}/unlink",
      "/account/devices",
      "/account/mailbox",
      "/account/mailbox/{accountId}/password",
      "/account/mailbox/{accountId}/unlink",
      "/account/single-sign-on-mailbox",
      "/account/single-sign-on-mailbox/check",
      "/account/single-sign-on-mailbox/connect",
      "/account/single-sign-on-mailbox/disconnect",
      "/account/sign-in-methods",
      "/account/sso/{providerId}/link",
      "/account/sso/{providerId}/unlink",
      "/device-links",
      "/device-links/{requestId}",
      "/device-links/{requestId}/poll",
      "/device-links/{requestId}/approve",
      "/device-links/{requestId}/deny",
      "/device/check-in",
      "/device/sign-in-requests",
      "/auth/passkey/begin",
      "/auth/passkey/finish",
      "/auth/two-step/security-key/begin",
      "/auth/two-step/security-key/finish",
      "/auth/two-step/setup/security-key/begin",
      "/auth/two-step/setup/security-key/finish",
      "/account/passkeys",
      "/account/passkeys/register/begin",
      "/account/passkeys/register/finish",
      "/account/passkeys/{keyId}",
      "/account/passkeys/{keyId}/remove",
      "/account/passkeys/password-change-review",
      "/account/confirm/passkey/begin",
      "/account/confirm/passkey/finish",
      "/admin/passkeys",
      "/admin/people/{userId}/passkeys",
      "/admin/people/{userId}/passkeys/{keyId}/remove",
    ])
      expect(spec.paths[path], path).toBeDefined();
  });

  it("a desktop link request says how long it lasts, not only until when (clocks differ)", () => {
    const schemas = (spec as unknown as { components: { schemas: Record<string, unknown> } })
      .components.schemas;
    const created = schemas.LinkRequestCreated as {
      required?: string[];
      properties?: Record<string, unknown>;
    };
    expect(created.required).toContain("expiresInSeconds");
    expect(created.required).toContain("expiresAt");
  });

  it("the only mail routes that change anything are sync, send, flags, move, the sync choice, the filters and contacts", () => {
    const mail = Object.entries(spec.paths)
      .filter(([path]) => path.startsWith("/mail/"))
      .flatMap(([path, ops]) => Object.keys(ops).map((m) => `${m.toUpperCase()} ${path}`))
      .filter((route) => !route.startsWith("GET "));
    // Search is a POST only so its words travel in the body, not the URL; it
    // changes nothing. Nothing deletes mail permanently: Delete is a move to Trash. The
    // sync choice changes only how often the person's own mail syncs by itself.
    // Load Images changes no mail: the server fetches one stored message's pictures.
    // Contacts: query, complete and senders are POSTs only so their words travel in the
    // body; the contacts sync changes only WeMailIt's own copy, and forgetting changes
    // only the person's own Recently Written To. Contacts round two writes address books:
    // create, change, delete (with a copy kept first), copy and restore; export is a POST
    // only so its ids travel in the body. Contacts round three: recipients is a POST only so
    // its ids travel in the body; it changes nothing. Contacts round four writes lists:
    // create, change (line by line), undo a change, and copy; a list is deleted with the
    // contacts' delete (a copy kept first).
    // Calendar (round one): the calendar sync changes only WeMailIt's own copy, and
    // show/hide is WeMailIt's own choice. Calendar round two writes events: create,
    // change, delete (with a copy kept first) and restore; the settings and a reminder's
    // Snooze or Dismiss are WeMailIt's own. Calendar round three answers invitations (in the
    // calendar and from a message), brings an updated one into the calendar and removes a
    // cancelled one; each only on a button press, never when a message is opened. Moving an
    // event to another calendar keeps a copy under Recently Deleted first; copying makes a new
    // event without people. Searching events is a POST only so its words travel in the body;
    // it changes nothing. The Scheduling Assistant's busy times are a POST only so the
    // addresses travel in the body; it changes nothing and keeps nothing.
    // Drafts (round one): saving writes only the person's own draft into their Drafts
    // folder (replacing the copy it saved before); the Drafts-folder choice creates or
    // remembers one folder, only when the person asks. The vacation reply is written into
    // the same filter script as the filters; turning it off keeps its text. Drafts round
    // two: choosing a copy moves the copy not kept to Trash (never removed for good), and
    // Save To Sent removes the draft only once its copy is in Sent.
    // Pictures in mail: Always Load From This Sender adds the sender to the person's own
    // trusted senders, and Settings removes one; neither touches any mail.
    // Contact merging: Not The Same Person is kept by WeMailIt only; a merge keeps a copy
    // of every contact (and changed list) before it writes, finish and undo first read
    // what is really on the server when an answer was lost (a copy is removed only once
    // the same contact is verified on the server), and the preview reads only.
    // Subscribed calendars (view 5) are kept by WeMailIt only, never on the mail server:
    // subscribing, refreshing, changing and removing one (kept 30 days, to put back) change
    // only WeMailIt's own copy. Importing a file reads it first (nothing written), then adds
    // the events chosen as the person's own, without people, so nobody is sent anything;
    // forgetting a file read only drops WeMailIt's copy of it. Exporting a calendar is a POST
    // like the contacts' export: it reads the stored copy and changes nothing.
    // Tags: the tag list is WeMailIt's own (removing one marks it, to put back for 30 days;
    // then only its list entry is deleted); tagging sets or clears one IMAP keyword on the
    // messages chosen, never anything else on them.
    // Search (search.html): Search On The Mail Server is a POST only so its words travel
    // in the body; it changes nothing and keeps nothing. Saved searches are WeMailIt's own
    // list (a name and the words and filters, never mail); removing one only marks it, to
    // put back, and it is never deleted.
    // Send Later and Snooze (send-later-snooze.html): scheduling writes the person's own
    // draft and a row WeMailIt keeps; pause, Send Now, Change Time, Keep As Draft and
    // Resume All act only on the person's own scheduled mail (Keep As Draft leaves the
    // draft in Drafts). Snoozing moves messages to the Snoozed folder and Wake or the time
    // moves them back; nothing is deleted. The Snoozed-folder choice remembers one folder.
    expect(mail.sort()).toEqual([
      "DELETE /mail/calendars/imports/{token}",
      "DELETE /mail/calendars/{calendarId}/subscription",
      "DELETE /mail/trusted-senders/{senderId}",
      "POST /mail/accounts/{accountId}/calendars/subscriptions",
      "POST /mail/accounts/{accountId}/calendars/sync",
      "POST /mail/accounts/{accountId}/contacts/sync",
      "POST /mail/accounts/{accountId}/drafts",
      "POST /mail/accounts/{accountId}/drafts-folder",
      "POST /mail/accounts/{accountId}/filters/apply",
      "POST /mail/accounts/{accountId}/scheduled",
      "POST /mail/accounts/{accountId}/send",
      "POST /mail/accounts/{accountId}/sync",
      "POST /mail/address-books/{bookId}/contacts",
      "POST /mail/address-books/{bookId}/lists",
      "POST /mail/calendars/deleted/restore",
      "POST /mail/calendars/events/{eventId}/answer",
      "POST /mail/calendars/events/{eventId}/delete",
      "POST /mail/calendars/events/{eventId}/split",
      "POST /mail/calendars/events/{eventId}/transfer",
      "POST /mail/calendars/imports/{token}/events",
      "POST /mail/calendars/imports/{token}/preview",
      "POST /mail/calendars/reminders/state",
      "POST /mail/calendars/search",
      "POST /mail/calendars/transfers/{transferId}",
      "POST /mail/calendars/{calendarId}/events",
      "POST /mail/calendars/{calendarId}/export",
      "POST /mail/calendars/{calendarId}/free-busy",
      "POST /mail/calendars/{calendarId}/import",
      "POST /mail/calendars/{calendarId}/shown",
      "POST /mail/calendars/{calendarId}/subscription/refresh",
      "POST /mail/calendars/{calendarId}/subscription/restore",
      "POST /mail/contact-duplicates/hidden",
      "POST /mail/contact-merges",
      "POST /mail/contact-merges/preview",
      "POST /mail/contact-merges/{mergeId}/finish",
      "POST /mail/contact-merges/{mergeId}/undo",
      "POST /mail/contacts/complete",
      "POST /mail/contacts/delete",
      "POST /mail/contacts/deleted/restore",
      "POST /mail/contacts/export",
      "POST /mail/contacts/query",
      "POST /mail/contacts/recent/forget",
      "POST /mail/contacts/recipients",
      "POST /mail/contacts/senders",
      "POST /mail/contacts/{contactId}/copy",
      "POST /mail/folders/{folderId}/flags",
      "POST /mail/folders/{folderId}/move",
      "POST /mail/folders/{folderId}/snooze",
      "POST /mail/folders/{folderId}/sync",
      "POST /mail/folders/{folderId}/tags",
      "POST /mail/list-changes/{changeId}/undo",
      "POST /mail/lists/{listId}/copy",
      "POST /mail/messages/{messageId}/draft/choose",
      "POST /mail/messages/{messageId}/draft/save-to-sent",
      "POST /mail/messages/{messageId}/images",
      "POST /mail/messages/{messageId}/invitation/add",
      "POST /mail/messages/{messageId}/invitation/answer",
      "POST /mail/messages/{messageId}/invitation/remove",
      "POST /mail/messages/{messageId}/invitation/update",
      "POST /mail/messages/{messageId}/trusted-sender",
      "POST /mail/saved-searches",
      "POST /mail/saved-searches/{savedSearchId}/remove",
      "POST /mail/saved-searches/{savedSearchId}/restore",
      "POST /mail/scheduled/resume-held",
      "POST /mail/scheduled/{scheduledId}/keep-as-draft",
      "POST /mail/scheduled/{scheduledId}/pause",
      "POST /mail/scheduled/{scheduledId}/send-now",
      "POST /mail/search",
      "POST /mail/search/server",
      "POST /mail/search/server/open",
      "POST /mail/signatures",
      "POST /mail/signatures/{signatureId}/remove",
      "POST /mail/signatures/{signatureId}/restore",
      "POST /mail/snoozed/{snoozeId}/wake",
      "POST /mail/tags",
      "POST /mail/tags/adopt",
      "POST /mail/tags/common",
      "POST /mail/tags/{tagId}/remove",
      "POST /mail/tags/{tagId}/restore",
      "POST /mail/templates",
      "POST /mail/templates/{templateId}/remove",
      "POST /mail/templates/{templateId}/restore",
      "PUT /mail/accounts/{accountId}/filters",
      "PUT /mail/accounts/{accountId}/snoozed-folder",
      "PUT /mail/accounts/{accountId}/vacation",
      "PUT /mail/calendar-settings",
      "PUT /mail/calendars/events/{eventId}",
      "PUT /mail/calendars/{calendarId}/subscription",
      "PUT /mail/contacts/{contactId}",
      "PUT /mail/lists/{listId}",
      "PUT /mail/saved-searches/{savedSearchId}",
      "PUT /mail/scheduled/{scheduledId}/time",
      "PUT /mail/signature-defaults",
      "PUT /mail/signature-settings",
      "PUT /mail/signatures/{signatureId}",
      "PUT /mail/snoozed/{snoozeId}/time",
      "PUT /mail/sync-settings",
      "PUT /mail/tags/{tagId}",
      "PUT /mail/templates/{templateId}",
    ]);
  });

  it("tags: the list, tagging, the tag's own list and every refusal match the contract", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const accountId = (await mail.accounts())[0]?.id ?? "";
    await mail.syncAccount(accountId);
    if (
      !mail.tags ||
      !mail.createTag ||
      !mail.changeTag ||
      !mail.removeTag ||
      !mail.restoreTag ||
      !mail.adoptTag ||
      !mail.addCommonTags ||
      !mail.tagMail ||
      !mail.folderTagRules ||
      !mail.tagConversations ||
      !mail.tagPlaces
    )
      throw new Error("the HTTP client has the tag routes");
    expect((await mail.tags()).tags).toEqual([]);
    const common = await mail.addCommonTags();
    expect(common.added).toBe(5);
    expect(common.list.tags.map((t) => t.name).sort()).toEqual([
      "Important",
      "Later",
      "Personal",
      "To Do",
      "Work",
    ]);
    const made = await mail.createTag("Finance", "blue");
    const tagId = made.tagId ?? "";
    const finance = made.list.tags.find((t) => t.id === tagId);
    expect(finance?.color).toBe("blue");
    // The keyword is made from the name; a name already used is a FieldsError.
    expect(finance?.keyword).toBe("finance");
    await expect(mail.createTag("finance")).rejects.toBeInstanceOf(FieldsError);
    await expect(mail.createTag("  ")).rejects.toBeInstanceOf(FieldsError);
    // Renaming keeps the keyword.
    const renamed = await mail.changeTag(tagId, { name: "Money" });
    expect(renamed.list.tags.find((t) => t.id === tagId)?.keyword).toBe("finance");
    await mail.changeTag(tagId, { color: "green" });

    const inbox = (await mail.folders(accountId)).find((f) => f.role === "inbox")?.id ?? "";
    expect(await mail.folderTagRules(inbox)).toEqual({
      known: false,
      readOnly: false,
      anyNew: true,
      notAcceptedTagIds: [],
    });
    const first = (await mail.conversations(inbox, { offset: 0, limit: 50 })).items[0];
    const conversationId = first?.id ?? "";
    const tagged = await mail.tagMail(inbox, {
      conversationIds: [conversationId],
      tagId,
      add: true,
    });
    expect(tagged.done).toBeGreaterThan(0);
    expect(tagged.results.every((r) => r.wasTagged === false)).toBe(true);
    const row = (await mail.conversations(inbox, { offset: 0, limit: 50 })).items.find(
      (c) => c.id === conversationId,
    );
    expect(row?.keywords).toContain("finance");
    const own = await mail.tagConversations(tagId, { offset: 0, limit: 50 });
    expect(own.items.map((c) => c.id)).toEqual([conversationId]);
    const places = await mail.tagPlaces(tagId);
    expect(places.folders.map((f) => f.folderId)).toEqual([inbox]);
    expect((await mail.tags()).tags.find((t) => t.id === tagId)?.conversationCount).toBe(1);
    // Taken off again; Undo would put it back from wasTagged.
    const off = await mail.tagMail(inbox, { conversationIds: [conversationId], tagId, add: false });
    expect(off.results.every((r) => r.wasTagged === true)).toBe(true);

    // A folder that keeps no new keywords refuses, and says so.
    fake.fullKeywordFolders.add(inbox);
    await expect(
      mail.tagMail(inbox, { conversationIds: [conversationId], tagId, add: true }),
    ).rejects.toThrow(/does not accept new tags/);
    expect((await mail.folderTagRules(inbox)).known).toBe(true);
    fake.fullKeywordFolders.delete(inbox);

    // A folder the mail server opens read-only (the Read-Only Folder state): the rules say
    // so, and a tag change there is `folder_read_only` with the approved wording.
    fake.readOnlyFolders.add(inbox);
    expect(await mail.folderTagRules(inbox)).toEqual({
      known: true,
      readOnly: true,
      anyNew: true,
      notAcceptedTagIds: [],
    });
    for (const add of [true, false])
      await expect(
        mail.tagMail(inbox, { conversationIds: [conversationId], tagId, add }),
      ).rejects.toMatchObject({
        status: 422,
        code: "folder_read_only",
        message: "This folder is read-only, so tags cannot be changed here.",
      });
    fake.readOnlyFolders.delete(inbox);

    // Removed (kept 30 days) and put back.
    const removed = await mail.removeTag(tagId);
    expect(removed.list.recentlyRemoved.map((t) => t.id)).toEqual([tagId]);
    const back = await mail.restoreTag(tagId);
    expect(back.list.tags.some((t) => t.id === tagId)).toBe(true);
    // Unknown tags are not found.
    await expect(mail.removeTag("tag-unknown")).rejects.toMatchObject({ status: 404 });

    // A keyword from another program is found and can be added.
    const messageId = places.folders[0]?.messageIds[0] ?? "";
    fake.setKeywords(FAKE_MAILBOX.email, messageId, ["$label3", "Project_Board"]);
    const found = (await mail.tags()).found;
    expect(found.map((f) => f.name)).toContain("Project Board");
    const adopted = await mail.adoptTag("Project_Board");
    expect(adopted.list.tags.find((t) => t.id === adopted.tagId)?.keyword).toBe("Project_Board");
    expectContract(fake);
  });

  it("signatures and templates: every route and refusal match the contract", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const accountId = (await mail.accounts())[0]?.id ?? "";
    const store = mail.signatureStore;
    if (!store) throw new Error("the HTTP client has signatures");
    expect(store.keptOn).toBe("server");
    const empty = await store.list();
    expect(empty.signatures).toEqual([]);
    expect(empty.defaults).toEqual([{ accountId, newMessages: null, replies: null }]);
    const png = btoa("\x89PNG\r\n\x1a\n0000IHDR");
    const cid = "0123456789abcdef0123456789abcdef@wemailit";
    const made = await store.create({
      name: "Work Full",
      format: "rich",
      body: `<p style="color:red"><b>Dana</b></p><img src="https://t.example/p.gif"><div><img src="cid:${cid}" alt="Logo"></div>`,
      pictures: [{ contentId: cid, filename: "logo.png", contentBase64: png }],
    });
    expect(made.cleaned).toEqual({ remotePictures: 1, other: true });
    const id = made.signature.id;
    expect((await store.get(id)).pictures[0]?.contentType).toBe("image/png");
    await expect(
      store.create({ name: "work full", format: "plain", body: "" }),
    ).rejects.toBeInstanceOf(FieldsError);
    const saved = await store.save(id, { name: "Work Full", format: "plain", body: "Dana" });
    expect(saved.signature.pictures).toEqual([]);
    const set = await store.setDefaults(accountId, id, null);
    expect(set.defaults[0]?.newMessages).toBe(id);
    expect((await store.setDashLine(false)).dashLine).toBe(false);
    const removed = await store.remove(id);
    expect(removed.signature.restoreUntil).toBe((removed.signature.removedAt ?? 0) + 30 * 86_400);
    expect((await store.list()).defaults[0]?.newMessages).toBeNull();
    await store.restore(id);
    expect((await store.list()).defaults[0]?.newMessages).toBe(id);
    await expect(store.get("987654321")).rejects.toMatchObject({ status: 404 });

    const tpl = await store.createTemplate({
      name: "Invoice Reminder",
      accountId,
      subject: "Invoice",
      html: "<p>Hi [First Name],</p>",
      files: [{ filename: "terms.pdf", contentType: "application/pdf", contentBase64: "JVBERg==" }],
    });
    const fileId = tpl.template.files[0]?.id ?? "";
    expect((await store.templateFile(tpl.template.id, fileId)).contentBase64).toBe("JVBERg==");
    expect((await store.template(tpl.template.id)).accountId).toBe(accountId);
    const kept = await store.saveTemplate(tpl.template.id, {
      name: "Invoice Reminder",
      html: "<p>x</p>",
      keptFiles: [fileId],
    });
    expect(kept.template.files.map((f) => f.id)).toEqual([fileId]);
    expect((await store.templates()).fileBytes).toBe(4);
    await store.removeTemplate(tpl.template.id);
    await store.restoreTemplate(tpl.template.id);
    await expect(
      store.createTemplate({ name: "Y", html: "", accountId: "987654321" }),
    ).rejects.toBeInstanceOf(FieldsError);
    expectContract(fake);
  });

  it("pictures in mail: the list and the trusted senders match the contract", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    fake.pictureLists.set("m2", {
      pictures: [
        {
          index: 0,
          filename: "logo.png",
          kind: "webp",
          size: 1200,
          width: 60,
          height: 20,
          description: "Logo",
          state: "shown",
        },
        {
          index: 1,
          filename: "big.jpg",
          kind: "jpeg",
          size: 9_000_000,
          width: 4000,
          height: 3000,
          description: null,
          state: "large",
        },
      ],
      sender: { address: "News@Example.test", verified: true },
    });
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const accountId = (await mail.accounts())[0]?.id ?? "";
    await mail.syncAccount(accountId);
    if (!mail.pictures || !mail.trustSender || !mail.trustedSenders || !mail.removeTrustedSender)
      throw new Error("the HTTP client has the pictures routes");
    const list = await mail.pictures("m2");
    // The labels are the server's ("WebP", not "WEBP").
    expect(list.pictures.map((p) => p.label)).toEqual(["WebP", "JPEG"]);
    const added = await mail.trustSender("m2");
    // Kept as it was shown; only the lookup ignores case.
    expect(added.address).toBe("News@Example.test");
    expect(await mail.trustedSenders()).toEqual([added]);
    await mail.removeTrustedSender(added.id);
    expectContract(fake);
  });

  it("sending: every request and answer matches, and HTML is never echoed", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const accountId = (await mail.accounts())[0]?.id ?? "";
    await mail.syncAccount(accountId);
    expect(await mail.limits()).toEqual(FAKE_LIMITS);
    const base = {
      to: [{ name: "Test Sender", address: "sender@example.test" }],
      cc: [],
      bcc: [],
      subject: "Hello",
      text: "Plain text",
      html: "<p>Html-Marker-7Q</p>",
      attachments: [{ filename: "a.txt", contentType: "text/plain", contentBase64: "aGk=" }],
    };
    const sent = await mail.send(accountId, {
      ...base,
      idempotencyKey: "k1",
      from: { name: "Me", address: FAKE_MAILBOX.email },
      link: { kind: "reply", messageId: "m1" },
    });
    expect(sent).toMatchObject({ kind: "sent", replayed: false, sentCopy: { status: "saved" } });
    expect(await mail.send(accountId, { ...base, idempotencyKey: "k1" })).toMatchObject({
      kind: "sent",
      replayed: true,
    });
    expect(fake.transmitted).toHaveLength(1);
    expect(await mail.sentCopy(accountId, "k1")).toMatchObject({ status: "saved" });
    expect(await mail.sentCopy(accountId, "never-used")).toBeNull();
    // Partly and wholly refused, unknown outcome and its repeat.
    expect(
      await mail.send(accountId, {
        ...base,
        idempotencyKey: "k2",
        cc: [{ address: "refuse-1@example.test" }],
      }),
    ).toMatchObject({ kind: "sent", rejected: [{ address: "refuse-1@example.test", code: 550 }] });
    expect(
      await mail.send(accountId, {
        ...base,
        idempotencyKey: "k3",
        to: [{ address: "refuse@x.test" }],
      }),
    ).toEqual({
      kind: "refused",
      recipients: [{ field: "to[0]", code: "550", reason: "No such user here" }],
    });
    const unknown = { ...base, idempotencyKey: "k4", to: [{ address: FAKE_UNKNOWN_OUTCOME }] };
    expect(await mail.send(accountId, unknown)).toEqual({ kind: "unknown" });
    expect(await mail.send(accountId, unknown)).toEqual({ kind: "unknown" });
    expect(fake.transmitted).toHaveLength(3);
    // Field errors, limits, and every kind of trouble.
    expect(
      await mail.send(accountId, {
        ...base,
        idempotencyKey: "k5",
        to: [{ address: "not an address" }],
        from: { address: "someone@else.test" },
        link: { kind: "forward", messageId: "not-mine" },
      }),
    ).toMatchObject({
      kind: "invalid",
      fields: [{ field: "from.address" }, { field: "to[0].address" }, { field: "link.messageId" }],
    });
    fake.nextSends.push(
      "busy",
      "throttled",
      "unavailable",
      "signInRejected",
      "tooLarge",
      "noStoredPassword",
    );
    const kinds = [];
    for (let i = 0; i < 6; i++)
      kinds.push((await mail.send(accountId, { ...base, idempotencyKey: `t${String(i)}` })).kind);
    expect(kinds).toEqual([
      "busy",
      "throttled",
      "unavailable",
      "signInRejected",
      "tooLarge",
      "failed",
    ]);
    fake.sentCopyMode = "pending";
    expect(await mail.send(accountId, { ...base, idempotencyKey: "k6" })).toMatchObject({
      sentCopy: { status: "pending" },
    });
    expect(await mail.sentCopy(accountId, "k6")).toMatchObject({ status: "pending" });
    expect(await mail.sentCopy(accountId, "k6")).toMatchObject({ status: "saved" });
    expect(await mail.send("not-mine", { ...base, idempotencyKey: "k7" })).toMatchObject({
      kind: "failed",
    });
    expectContract(fake);
    for (const e of fake.exchanges)
      expect(JSON.stringify(e.response ?? null)).not.toContain("Html-Marker-7Q");
  });

  it("sending round two: the original is marked, and its files go along by reference", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const accountId = (await mail.accounts())[0]?.id ?? "";
    await mail.syncAccount(accountId);
    const base = {
      to: [{ address: "sender@example.test" }],
      cc: [],
      bcc: [],
      subject: "Fwd: Quarterly Numbers",
      text: "See below.",
      attachments: [],
    };
    const page = { offset: 0, limit: 50 };
    const send = (key: string, extra: object) =>
      mail.send(accountId, { ...base, idempotencyKey: key, ...extra });
    const flagsOf = async (conversationId: string, messageId: string) =>
      (await mail.conversation(conversationId)).messages.find((m) => m.id === messageId)?.flags;
    const conversationId =
      (await mail.conversations("f1", page)).items.find((c) => c.subject === "Quarterly Numbers")
        ?.id ?? "";
    expect(await flagsOf(conversationId, "m3")).toMatchObject({
      answered: false,
      forwarded: false,
    });

    // Hostile and wrong references: nothing is sent.
    const forward = { kind: "forward", messageId: "m3" } as const;
    const refused: [object, unknown][] = [
      [{ link: { kind: "reply", messageId: "m3" }, forwardAttachments: [0] }, "forwardAttachments"],
      [{ forwardAttachments: [0] }, "forwardAttachments"],
      [{ link: forward, forwardAttachments: [7] }, "forwardAttachments[0]"],
      [{ link: forward, forwardAttachments: [0, 0] }, "forwardAttachments[1]"],
      [
        { link: { kind: "forward", messageId: "not-mine" }, forwardAttachments: [0] },
        "link.messageId",
      ],
      [
        { link: forward, forwardAttachments: Array.from({ length: 100_000 }, (_, i) => i) },
        "attachments",
      ],
    ];
    for (const [i, [extra, field]] of refused.entries())
      expect(await send(`bad${String(i)}`, extra)).toMatchObject({
        kind: "invalid",
        fields: expect.arrayContaining([expect.objectContaining({ field })]) as unknown,
      });
    // all-quarters.zip is over the attachment limit: 413, as the server.
    expect(await send("big", { link: forward, forwardAttachments: [1] })).toEqual({
      kind: "tooLarge",
    });
    // A repeated bad index: only the repeat is named, before the original is looked at.
    expect(await send("twice", { link: forward, forwardAttachments: [7, 7] })).toMatchObject({
      kind: "invalid",
      fields: [expect.objectContaining({ field: "forwardAttachments[1]", code: "duplicate" })],
    });
    // The engine's rule since decision 17: every part can be forwarded as a file, a picture
    // in the original's text (an inline part with a Content-ID) too.
    const email = FAKE_MAILBOX.email;
    const file = { contentType: "image/png", size: 4, inline: true };
    const cid = fake.addAttachment(email, "m3", { ...file, filename: "logo.png" }, true);
    const photo = fake.addAttachment(email, "m3", { ...file, filename: "photo.png" });
    const listed = (await mail.body("m3")).attachments;
    expect(listed.map((a) => a.forwardable)).toEqual([true, true, true, true, true]);
    // The picture's Content-ID is read (to show it in the text), the other inline part has none.
    expect(listed.map((a) => a.contentId ?? null)).toEqual([
      null,
      null,
      null,
      `part${String(cid)}@example.org`,
      null,
    ]);
    expect(await send("cid", { link: forward, forwardAttachments: [cid, photo] })).toMatchObject({
      kind: "sent",
    });
    expect(fake.transmitted[0]?.files).toEqual(["logo.png", "photo.png"]);
    fake.transmitted.length = 0;

    // A forward with numbers.csv: sent along, and the original is marked forwarded.
    expect(await send("fwd", { link: forward, forwardAttachments: [0] })).toMatchObject({
      kind: "sent",
    });
    expect(fake.transmitted[0]?.files).toEqual(["numbers.csv"]);
    // The answer was lost and the original lost its files meanwhile: the retry with the same
    // key answers what happened the first time, and nothing is sent again.
    fake.dropAttachments(FAKE_MAILBOX.email, "m3");
    expect(await send("fwd", { link: forward, forwardAttachments: [0] })).toMatchObject({
      kind: "sent",
    });
    expect(fake.transmitted).toHaveLength(1);
    expect(await flagsOf(conversationId, "m3")).toMatchObject({
      answered: false,
      forwarded: true,
    });
    expect(
      (await mail.conversations("f1", page)).items.find((c) => c.id === conversationId),
    ).toMatchObject({ answered: false, forwarded: true });
    // A reply marks it answered; a refused mark never fails the send.
    expect(await send("re", { link: { kind: "reply", messageId: "m3" } })).toMatchObject({
      kind: "sent",
    });
    expect(await flagsOf(conversationId, "m3")).toMatchObject({ answered: true });
    fake.refuseMarks = true;
    expect(await send("re2", { link: { kind: "reply", messageId: "m1" } })).toMatchObject({
      kind: "sent",
    });
    expect((await mail.conversations("f1", page)).items.every((c) => "answered" in c)).toBe(true);
    const threads = await Promise.all(
      (await mail.conversations("f1", page)).items.map((c) => mail.conversation(c.id)),
    );
    const m1 = threads.flatMap((c) => c.messages).find((m) => m.id === "m1");
    expect(m1?.flags).toMatchObject({ answered: false, forwarded: false });
    expectContract(fake);
    // Not the wire's shape at all (so outside the contract check): 400, nothing sent.
    const before = fake.transmitted.length;
    for (const bad of [[-1], ["0"], [2 ** 32], [0.5], null])
      expect(
        await send(`json${JSON.stringify(bad)}`, { link: forward, forwardAttachments: bad }),
      ).toMatchObject({
        kind: "invalid",
      });
    expect(fake.transmitted).toHaveLength(before);
  });

  it("drafts round two: choosing a copy and Save To Sent match", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const accountId = (await mail.accounts())[0]?.id ?? "";
    await mail.syncAccount(accountId);
    if (!mail.saveDraft || !mail.chooseDraftCopy || !mail.saveDraftToSent || !mail.openDraft)
      throw new Error("the HTTP client chooses copies and saves to Sent");
    const request = {
      keptAttachments: [],
      to: [{ address: "bea@example.test" }],
      cc: [],
      bcc: [],
      subject: "Plans",
      text: "one",
      attachments: [],
    };
    const saveDraft = mail.saveDraft.bind(mail);
    const conflict = async () => {
      const first = await saveDraft(accountId, request);
      if (first.kind !== "saved") throw new Error(first.kind);
      fake.changeDraftElsewhere(FAKE_MAILBOX.email, first.saved.messageId);
      const mine = await saveDraft(accountId, {
        ...request,
        text: "two",
        draftId: first.saved.draftId,
        savedCopyId: first.saved.messageId,
      });
      if (mine.kind !== "saved") throw new Error(mine.kind);
      expect(mine.saved.note).toBe("newer_copy_elsewhere");
      return { mine: mine.saved, other: mine.saved.otherCopyId ?? "" };
    };
    // Keep My Copy: the other goes to Trash, with its id there for Undo.
    let c = await conflict();
    const kept = await mail.chooseDraftCopy(c.mine.messageId, {
      draftId: c.mine.draftId,
      otherCopyId: c.other,
      keep: "mine",
    });
    expect(kept).toMatchObject({ outcome: "done", keptId: c.mine.messageId });
    expect(kept.trashed[0]?.messageId).toBe(c.other);
    expect(fake.trashedDrafts(FAKE_MAILBOX.email).size).toBe(1);
    // Undo moves it back.
    await mail.moveMessages(kept.trashFolderId ?? "", {
      messageIds: [kept.trashed[0]?.trashMessageId ?? ""],
      targetFolderId: kept.draftsFolderId,
    });
    expect(fake.trashedDrafts(FAKE_MAILBOX.email).size).toBe(0);
    // Use The Other Copy; changed again first.
    c = await conflict();
    fake.changeDraftAgain(FAKE_MAILBOX.email, c.other);
    const again = await mail.chooseDraftCopy(c.mine.messageId, {
      draftId: c.mine.draftId,
      otherCopyId: c.other,
      keep: "other",
    });
    expect(again).toMatchObject({ outcome: "changed_again", trashed: [] });
    const used = await mail.chooseDraftCopy(c.mine.messageId, {
      draftId: c.mine.draftId,
      otherCopyId: c.other,
      keep: "other",
    });
    expect(used).toMatchObject({ outcome: "done", keptId: c.other });
    // Refusals.
    await expect(
      mail.chooseDraftCopy(c.other, {
        draftId: "nope",
        otherCopyId: c.mine.messageId,
        keep: "mine",
      }),
    ).rejects.toBeInstanceOf(Error);
    await expect(
      mail.chooseDraftCopy("m-missing", {
        draftId: c.mine.draftId,
        otherCopyId: c.other,
        keep: "mine",
      }),
    ).rejects.toMatchObject({ status: 404 });
    c = await conflict();
    fake.refuseNextChoice();
    await expect(
      mail.chooseDraftCopy(c.mine.messageId, {
        draftId: c.mine.draftId,
        otherCopyId: c.other,
        keep: "mine",
      }),
    ).rejects.toMatchObject({ status: 422 });
    fake.busyNextChoice();
    await expect(
      mail.chooseDraftCopy(c.mine.messageId, {
        draftId: c.mine.draftId,
        otherCopyId: c.other,
        keep: "mine",
      }),
    ).rejects.toMatchObject({ status: 429, code: "mail_busy" });
    // Another program's draft in Drafts (no record of it here) can be the other copy, as
    // in the engine: it goes to Trash like any copy.
    const foreign = fake.storeOtherDraft(FAKE_MAILBOX.email, { subject: "Plans", text: "there" });
    (fake as unknown as { mailboxes: Map<string, { drafts: Map<string, unknown> }> }).mailboxes
      .get(FAKE_MAILBOX.email)
      ?.drafts.delete(foreign);
    const theirs = await mail.chooseDraftCopy(c.mine.messageId, {
      draftId: c.mine.draftId,
      otherCopyId: foreign,
      keep: "mine",
    });
    expect(theirs).toMatchObject({ outcome: "done", keptId: c.mine.messageId });
    expect(theirs.trashed[0]?.messageId).toBe(foreign);

    // Save To Sent: a draft kept for a failed copy in Sent.
    const saved = await mail.saveDraft(accountId, { ...request, text: "ready" });
    if (saved.kind !== "saved") throw new Error(saved.kind);
    expect(await mail.saveDraftToSent(saved.saved.messageId, "sts-0")).toMatchObject({
      kind: "failed",
      status: 422,
    });
    fake.sentCopyMode = "failed";
    await mail.send(accountId, {
      idempotencyKey: "kept-for-sent",
      to: [{ address: "bea@example.test" }],
      cc: [],
      bcc: [],
      subject: "Plans",
      text: "ready",
      attachments: [],
      draft: {
        messageId: saved.saved.messageId,
        draftId: saved.saved.draftId,
        keptAttachments: [],
      },
    });
    const drafts = (await mail.folders(accountId)).find((f) => f.role === "drafts")?.id ?? "";
    const row = (await mail.conversations(drafts, { offset: 0, limit: 50 })).items.find(
      (r) => r.draft?.messageId === saved.saved.messageId,
    );
    expect(row?.draft).toMatchObject({ sent: "kept_here", sentCopyMissing: true });
    fake.failNextSavesToSent("busy", "rate_limited", "full", "refused");
    // 429 mail_busy (this draft is being saved) and 429 rate_limited (WeMailIt's own
    // limit) are told apart by `throttled`.
    expect(await mail.saveDraftToSent(saved.saved.messageId, "sts-1")).toMatchObject({
      kind: "busy",
      throttled: false,
    });
    expect(await mail.saveDraftToSent(saved.saved.messageId, "sts-1")).toMatchObject({
      kind: "busy",
      throttled: true,
    });
    expect(await mail.saveDraftToSent(saved.saved.messageId, "sts-1")).toEqual({
      kind: "mailboxFull",
    });
    expect(await mail.saveDraftToSent(saved.saved.messageId, "sts-1")).toMatchObject({
      kind: "failed",
    });
    const done = await mail.saveDraftToSent(saved.saved.messageId, "sts-1");
    expect(done).toMatchObject({ kind: "saved", saved: { draft: "removed", replayed: false } });
    expect(await mail.saveDraftToSent(saved.saved.messageId, "sts-1")).toMatchObject({
      kind: "saved",
      saved: { replayed: true },
    });
    expect(await mail.saveDraftToSent(saved.saved.messageId, "bad key")).toMatchObject({
      kind: "failed",
    });
    // As the server: with an unknown draft, a bad key is not found too.
    expect(await mail.saveDraftToSent("m-missing", "bad key")).toMatchObject({
      kind: "failed",
      status: 404,
    });

    // The copy goes to Sent but the draft stays (changed elsewhere): listed as in Sent,
    // never again as kept here with Save To Sent.
    const second = await mail.saveDraft(accountId, { ...request, text: "again" });
    if (second.kind !== "saved") throw new Error(second.kind);
    await mail.send(accountId, {
      idempotencyKey: "kept-for-sent-2",
      to: [{ address: "bea@example.test" }],
      cc: [],
      bcc: [],
      subject: "Plans",
      text: "again",
      attachments: [],
      draft: {
        messageId: second.saved.messageId,
        draftId: second.saved.draftId,
        keptAttachments: [],
      },
    });
    fake.failNextSavesToSent("not_removed");
    expect(await mail.saveDraftToSent(second.saved.messageId, "sts-2")).toMatchObject({
      kind: "saved",
      saved: { draft: "not_removed" },
    });
    const stays = (await mail.conversations(drafts, { offset: 0, limit: 50 })).items.find(
      (r) => r.draft?.messageId === second.saved.messageId,
    );
    expect(stays?.draft).toMatchObject({ sent: "in_sent", sentCopyMissing: false });
    expect(await mail.saveDraftToSent(second.saved.messageId, "sts-3")).toMatchObject({
      kind: "failed",
      status: 422,
    });
    expectContract(fake);
  });

  it("sending: a lost answer is retried with the same key and never sends twice", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const accountId = (await fake.mail.accounts())[0]?.id ?? "";
    const request = {
      idempotencyKey: "press-1",
      to: [{ address: "sender@example.test" }],
      cc: [],
      bcc: [],
      subject: "",
      text: "x",
      attachments: [],
    };
    fake.nextSends.push("lost");
    expect(await fake.mail.send(accountId, request)).toEqual({ kind: "ambiguous" });
    expect(await fake.mail.send(accountId, request)).toMatchObject({
      kind: "sent",
      replayed: true,
    });
    expect(fake.transmitted).toHaveLength(1);
    expectContract(fake);
  });

  it("drafts: the folder, saving, opening, listing and sending a draft match", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    fake.noDraftsFolder = true;
    fake.plainFolder = true;
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const accountId = (await mail.accounts())[0]?.id ?? "";
    await mail.syncAccount(accountId);
    if (!mail.draftsFolder || !mail.setDraftsFolder || !mail.saveDraft || !mail.openDraft)
      throw new Error("the HTTP client saves drafts");
    const request = {
      keptAttachments: [],
      from: { name: "Me", address: FAKE_MAILBOX.email },
      to: [{ name: "Bea", address: "bea@example.test" }],
      cc: [],
      bcc: [{ address: "me@example.test" }],
      subject: "Plans",
      text: "Draft text",
      html: "<p>Draft text</p>",
      attachments: [{ filename: "a.txt", contentType: "text/plain", contentBase64: "aGk=" }],
      link: { kind: "reply" as const, messageId: "m1" },
    };
    // No Drafts folder: 409, then created only when asked.
    expect((await mail.draftsFolder(accountId)).folder).toBeNull();
    expect(await mail.saveDraft(accountId, request)).toEqual({ kind: "folderMissing" });
    const trash = (await mail.folders(accountId)).find((f) => f.role === "trash")?.id ?? "";
    await expect(
      mail.setDraftsFolder(accountId, { action: "choose", folderId: trash }),
    ).rejects.toBeInstanceOf(FieldsError);
    const made = await mail.setDraftsFolder(accountId, { action: "create" });
    expect(made).toMatchObject({ accountId, folder: { name: "Drafts" } });
    // Save, then replace keeping the file by index.
    const first = await mail.saveDraft(accountId, request);
    if (first.kind !== "saved") throw new Error(first.kind);
    expect(first.saved.attachments).toHaveLength(1);
    const second = await mail.saveDraft(accountId, {
      ...request,
      draftId: first.saved.draftId,
      savedCopyId: first.saved.messageId,
      keptAttachments: [0],
      attachments: [],
    });
    if (second.kind !== "saved") throw new Error(second.kind);
    // Field problems and every kind of trouble.
    expect(
      await mail.saveDraft(accountId, {
        ...request,
        to: [{ address: "bea@example.test\r\nBcc: spy@example.test" }],
        savedCopyId: "not-mine",
      }),
    ).toMatchObject({ kind: "invalid" });
    fake.nextDraftSaves.push("full", "busy", "throttled", "unavailable", "refused");
    const kinds = [];
    for (let i = 0; i < 5; i++) kinds.push((await mail.saveDraft(accountId, request)).kind);
    // A 502 with a code is shown with the server's words; only no answer at all is "network".
    expect(kinds).toEqual(["mailboxFull", "busy", "busy", "failed", "failed"]);
    expect(await mail.saveDraft("not-mine", request)).toMatchObject({
      kind: "failed",
      status: 404,
    });
    // Listed in the Drafts folder with its recipients; opened for the composer.
    const drafts = made.folder?.id ?? "";
    const listed = (await mail.conversations(drafts, { offset: 0, limit: 50 })).items;
    const row = listed.find((c) => c.draft?.messageId === second.saved.messageId);
    expect(row?.draft?.to).toEqual([{ name: "Bea", address: "bea@example.test" }]);
    // Elsewhere a row has no draft.
    const inbox = (await mail.folders(accountId)).find((f) => f.role === "inbox")?.id ?? "";
    for (const c of (await mail.conversations(inbox, { offset: 0, limit: 50 })).items)
      expect(c.draft ?? null).toBeNull();
    const opened = await mail.openDraft(second.saved.messageId);
    expect(opened).toMatchObject({ subject: "Plans", editable: true, attachments: [{ index: 0 }] });
    await expect(mail.openDraft("m1")).rejects.toMatchObject({ status: 404 });
    // Sent from the draft: a draft that is not one is refused; then it leaves Drafts.
    const send = {
      idempotencyKey: "from-draft",
      to: [{ address: "bea@example.test" }],
      cc: [],
      bcc: [],
      subject: "Plans",
      text: "Final",
      attachments: [],
    };
    expect(
      await mail.send(accountId, {
        ...send,
        idempotencyKey: "bad-draft",
        draft: { messageId: "not-mine", draftId: null, keptAttachments: [] },
      }),
    ).toMatchObject({ kind: "invalid", fields: [{ field: "draft.messageId" }] });
    // The draft is named by its copy and its draft id: another id reads like a missing draft.
    expect(
      await mail.send(accountId, {
        ...send,
        idempotencyKey: "other-draft-id",
        draft: {
          messageId: second.saved.messageId,
          draftId: "0123456789abcdef0123456789abcdef",
          keptAttachments: [],
        },
      }),
    ).toMatchObject({
      kind: "invalid",
      fields: [{ field: "draft.messageId", code: "not_found" }],
    });
    expect(
      await mail.send(accountId, {
        ...send,
        draft: {
          messageId: second.saved.messageId,
          draftId: second.saved.draftId,
          keptAttachments: [0],
        },
      }),
    ).toMatchObject({ kind: "sent", sentCopy: { draftRemoval: "removed" } });
    expect(fake.transmitted.at(-1)?.files).toEqual(["a.txt"]);
    expect(fake.savedDrafts(FAKE_MAILBOX.email).size).toBe(0);

    // Round one fixes. A save the person asked for says so (`manual`).
    const third = await mail.saveDraft(accountId, { ...request, manual: true });
    if (third.kind !== "saved") throw new Error(third.kind);
    expect(fake.draftManualSaves.at(-1)).toBe(true);
    expect(typeof third.saved.messageId).toBe("string");
    // A kept file the saved copy no longer has: refused by its place, nothing saved.
    const before = fake.savedDrafts(FAKE_MAILBOX.email).size;
    const missing = await mail.saveDraft(accountId, {
      ...request,
      draftId: third.saved.draftId,
      savedCopyId: third.saved.messageId,
      keptAttachments: [0, 7],
      attachments: [],
    });
    expect(missing).toMatchObject({
      kind: "invalid",
      fields: [{ field: "keptAttachments[1]", code: "kept_file_missing" }],
    });
    expect(fake.savedDrafts(FAKE_MAILBOX.email).size).toBe(before);
    // A saved copy that is gone: saved all the same, nothing removed, with a note.
    fake.removeDraftElsewhere(FAKE_MAILBOX.email, third.saved.messageId);
    const again = await mail.saveDraft(accountId, {
      ...request,
      draftId: third.saved.draftId,
      savedCopyId: third.saved.messageId,
      attachments: [],
    });
    expect(again).toMatchObject({
      kind: "saved",
      saved: { note: "removed_elsewhere", oldCopy: "none" },
    });
    // With files kept from it: refused, the saved copy named.
    expect(
      await mail.saveDraft(accountId, {
        ...request,
        savedCopyId: third.saved.messageId,
        keptAttachments: [0],
        attachments: [],
      }),
    ).toMatchObject({
      kind: "invalid",
      fields: [
        { field: "savedCopyId", code: "not_found" },
        { field: "keptAttachments[0]", code: "kept_file_missing" },
      ],
    });
    // The copy in Sent failed: the draft stays, tagged in the Drafts list.
    if (again.kind !== "saved") throw new Error(again.kind);
    fake.sentCopyMode = "failed";
    expect(
      await mail.send(accountId, {
        ...send,
        idempotencyKey: "kept-here",
        draft: {
          messageId: again.saved.messageId,
          draftId: again.saved.draftId,
          keptAttachments: [],
        },
      }),
    ).toMatchObject({ kind: "sent", sentCopy: { status: "failed", draftRemoval: "kept_here" } });
    const tagged = (await mail.conversations(drafts, { offset: 0, limit: 50 })).items.find(
      (c) => c.draft?.messageId === again.saved.messageId,
    );
    expect(tagged?.draft?.sent).toBe("kept_here");
    // A folder with another special use is refused; a plain one can be chosen.
    const folders = await mail.folders(accountId);
    const sentFolder = folders.find((f) => f.role === "sent")?.id ?? "";
    await expect(
      mail.setDraftsFolder(accountId, { action: "choose", folderId: sentFolder }),
    ).rejects.toBeInstanceOf(FieldsError);
    const notes = folders.find((f) => (f.role ?? null) === null)?.id ?? "";
    expect(
      await mail.setDraftsFolder(accountId, { action: "choose", folderId: notes }),
    ).toMatchObject({ chosen: true, folder: { id: notes } });
    expectContract(fake);
  });

  it("pictures in the text: saved once, kept by index, sent, and refused by their place", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const accountId = (await mail.accounts())[0]?.id ?? "";
    await mail.syncAccount(accountId);
    if (!mail.saveDraft) throw new Error("the HTTP client saves drafts");
    const saveDraft = mail.saveDraft.bind(mail);
    const header = new Uint8Array(33);
    header.set([
      0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52,
    ]);
    header.set([0, 0, 1, 0, 0, 0, 0, 200], 16);
    const pngBase64 = btoa(String.fromCharCode(...header));
    const cid = "0123456789abcdef0123456789abcdef@wemailit";
    const html = `<p>The harbour:</p><div><img src="cid:${cid}" alt="Harbour" width="256" style="max-width:100%;height:auto"></div>`;
    const request = {
      keptAttachments: [],
      to: [{ address: "bea@example.test" }],
      cc: [],
      bcc: [],
      subject: "Harbour",
      text: "The harbour:\n\n[Picture: Harbour]",
      html,
      attachments: [],
    };
    const picture = { contentId: cid, filename: "harbour.png", contentBase64: pngBase64 };
    const first = await saveDraft(accountId, { ...request, pictures: [picture] });
    if (first.kind !== "saved") throw new Error(first.kind);
    // The saved copy lists the picture by its Content-ID.
    const part = first.saved.attachments.find((a) => a.contentId === cid);
    expect(part).toMatchObject({ inline: true, contentType: "image/png" });
    // The next save keeps it by index, nothing uploaded again.
    const second = await saveDraft(accountId, {
      ...request,
      draftId: first.saved.draftId,
      savedCopyId: first.saved.messageId,
      keptPictures: [{ index: part?.index ?? -1 }],
    });
    if (second.kind !== "saved") throw new Error(second.kind);
    // A moving WebP (VP8X, animation flag) is refused, as the engine refuses it.
    const webp = new Uint8Array(30);
    webp.set([0x52, 0x49, 0x46, 0x46, 22, 0, 0, 0, 0x57, 0x45, 0x42, 0x50]);
    webp.set([0x56, 0x50, 0x38, 0x58, 10, 0, 0, 0, 0x02], 12);
    const movingBase64 = btoa(String.fromCharCode(...webp));
    const kept = second.saved.attachments.find((a) => a.contentId === cid);
    expect(kept).toBeDefined();
    // Refusals name the picture by its place.
    const refused: [Record<string, unknown>, string, string][] = [
      [
        { pictures: [{ ...picture, contentId: "mine@example.org" }] },
        "pictures[0].contentId",
        "invalid",
      ],
      [{ pictures: [picture, picture] }, "pictures[1]", "duplicate"],
      [{ pictures: [{ ...picture, contentBase64: btoa("<svg/>") }] }, "pictures[0]", "not_allowed"],
      [{ pictures: [picture], html: "<p>No picture</p>" }, "pictures[0]", "not_in_text"],
      [{ keptPictures: [{ index: 99 }] }, "keptPictures[0]", "kept_file_missing"],
      [{ pictures: [{ ...picture, contentBase64: movingBase64 }] }, "pictures[0]", "not_allowed"],
      // The text shows the picture, and the request carries it neither way: never lost.
      [{}, "pictures", "not_found"],
    ];
    for (const [extra, field, code] of refused)
      expect(
        await saveDraft(accountId, {
          ...request,
          draftId: second.saved.draftId,
          savedCopyId: second.saved.messageId,
          ...extra,
        }),
      ).toMatchObject({
        kind: "invalid",
        fields: expect.arrayContaining([expect.objectContaining({ field, code })]) as unknown,
      });
    // More than 50 pictures in one message.
    const many = Array.from({ length: 51 }, (_, i) => ({
      ...picture,
      contentId: `${i.toString(16).padStart(32, "0")}@wemailit`,
    }));
    expect(
      await saveDraft(accountId, {
        ...request,
        html: many.map((p) => `<img src="cid:${p.contentId}" alt="">`).join(""),
        pictures: many,
      }),
    ).toMatchObject({ kind: "tooLarge" });
    // Sent from the saved copy: the picture is kept by index, in multipart/related.
    // A send has no top-level keptAttachments (they are in `draft`).
    const message = {
      to: request.to,
      cc: request.cc,
      bcc: request.bcc,
      subject: request.subject,
      text: request.text,
      html: request.html,
      attachments: request.attachments,
    };
    expect(
      await mail.send(accountId, {
        idempotencyKey: "pictures",
        ...message,
        draft: {
          messageId: second.saved.messageId,
          draftId: second.saved.draftId,
          keptAttachments: [],
          keptPictures: [{ index: kept?.index ?? -1 }],
        },
      }),
    ).toMatchObject({ kind: "sent" });
    expect(fake.transmitted.at(-1)?.pictures).toEqual([cid]);
    // A new message sends its picture with its bytes.
    expect(
      await mail.send(accountId, {
        idempotencyKey: "new-picture",
        ...message,
        pictures: [picture],
      }),
    ).toMatchObject({ kind: "sent" });
    expect(fake.transmitted.at(-1)?.pictures).toEqual([cid]);
    expectContract(fake);
  });

  it("mailbox sign-in and reading mail: every request and answer matches", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    expect(await auth.login("mailbox", FAKE_MAILBOX.email, "wrong password")).toEqual({
      kind: "invalid",
    });
    // A disallowed domain and an administrator get the same answer.
    expect(await auth.login("mailbox", "someone@elsewhere.test", FAKE_MAILBOX.password)).toEqual({
      kind: "invalid",
    });
    expect(await auth.login("mailbox", FAKE_ADMIN.email, FAKE_ADMIN.password)).toEqual({
      kind: "invalid",
    });
    const signedIn = await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    expect(signedIn).toMatchObject({ kind: "ok", user: { administrator: false } });
    expect(fake.sent("/auth/login").at(-1)).toEqual({
      email: FAKE_MAILBOX.email,
      password: FAKE_MAILBOX.password,
      method: "mailbox_login",
    });
    const accounts = await mail.accounts();
    expect(accounts).toHaveLength(1);
    const accountId = accounts[0]?.id ?? "";
    const before = await mail.folders(accountId);
    const inbox = before.find((f) => f.role === "inbox")?.id ?? "";
    expect((await mail.conversations(inbox, { offset: 0, limit: 50 })).items).toEqual([]);
    expect(await mail.syncAccount(accountId)).toMatchObject({ kind: "completed" });
    const page = await mail.conversations(inbox, { offset: 0, limit: 50 });
    const conversation = await mail.conversation(page.items[0]?.id ?? "");
    for (const m of conversation.messages) await mail.body(m.id);
    // Load Images names the message only (no body); its answers, refusals included.
    const html = conversation.messages.find((m) => m.id === "m2")?.id ?? "";
    expect(await mail.loadImages(html)).toEqual({
      total: 3,
      loaded: 3,
      failed: 0,
      leftOut: 0,
      reasons: [],
      asked: true,
    });
    fake.imagesAnswers.push(
      {
        total: 3,
        loaded: 1,
        failed: 2,
        leftOut: 0,
        reasons: ["not_found", "unreachable", "limited"],
        asked: true,
      },
      409,
      429,
      430,
    );
    expect(await mail.loadImages(html)).toMatchObject({ failed: 2 });
    await expect(mail.loadImages(html)).rejects.toMatchObject({ status: 409, code: "conflict" });
    await expect(mail.loadImages(html)).rejects.toMatchObject({
      status: 429,
      code: "mail_busy",
      message: "Images were not loaded: the server is busy.",
    });
    await expect(mail.loadImages(html)).rejects.toMatchObject({
      status: 429,
      code: "rate_limited",
    });
    await expect(mail.loadImages("not-mine")).rejects.toMatchObject({ status: 404 });
    for (const e of fake.exchanges.filter((x) => x.path.endsWith("/images")))
      expect(e.request).toBeUndefined();
    fake.imagesAnswers.length = 0;
    // The frame document is loaded by the sandboxed frame, not fetched: its address is
    // the contract's path, and only GET is offered.
    const framed = new FakeServer({ htmlFrames: true }).mail.htmlUrl("m/2");
    expect(framed).toBe("/api/v1/mail/messages/m%2F2/html");
    expect(new FakeServer({ htmlFrames: true }).mail.htmlUrl("m/2", true)).toBe(
      "/api/v1/mail/messages/m%2F2/html/with-images",
    );
    expect(Object.keys(spec.paths["/mail/messages/{messageId}/html/with-images"] ?? {})).toEqual([
      "get",
    ]);
    expect(Object.keys(spec.paths["/mail/messages/{messageId}/html"] ?? {})).toEqual(["get"]);
    expect(mail.htmlUrl("m2")).toBeNull();
    await expect(mail.conversations(inbox, { offset: 0, limit: 0 })).rejects.toThrow();
    await expect(mail.body("not-mine")).rejects.toMatchObject({ status: 404 });
    await expect(mail.folders("not-mine")).rejects.toMatchObject({ status: 404 });
    // Attachments: the bytes (not JSON), too large, busy, missing and foreign alike.
    const numbers = page.items.find((c) => c.hasAttachments)?.id ?? "";
    const withFiles = (await mail.conversation(numbers)).messages[0]?.id ?? "";
    const listed = (await mail.body(withFiles)).attachments;
    expect(listed.map((a) => a.index)).toEqual([0, 1, 2]);
    const file = await mail.attachment(withFiles, 0);
    expect(file.type).toBe("application/octet-stream");
    expect(file.size).toBe(listed[0]?.size);
    await expect(mail.attachment(withFiles, 1)).rejects.toMatchObject({ status: 413 });
    fake.nextDownloads.push("busy", "unavailable");
    await expect(mail.attachment(withFiles, 0)).rejects.toMatchObject({
      status: 429,
      code: "mail_busy",
    });
    await expect(mail.attachment(withFiles, 0)).rejects.toMatchObject({ status: 502 });
    await expect(mail.attachment(withFiles, 3)).rejects.toMatchObject({ status: 404 });
    await expect(mail.attachment("not-mine", 0)).rejects.toMatchObject({ status: 404 });
    await auth.logout();
    await expect(mail.accounts()).rejects.toMatchObject({ status: 401 });
    await expect(mail.attachment(withFiles, 0)).rejects.toMatchObject({ status: 401 });
    // The recovery sign-in cannot open mail.
    await auth.recover(FAKE_ADMIN.email, FAKE_ADMIN.password);
    await expect(mail.accounts()).rejects.toMatchObject({ status: 403 });
    await expect(mail.attachment(withFiles, 0)).rejects.toMatchObject({ status: 403 });
    expectContract(fake);
    // Bodies are text and the HTML status: nothing in any answer is HTML to render.
    for (const e of fake.exchanges.filter((x) => x.path.endsWith("/body") && x.status === 200))
      expect(Object.keys(e.response as object).sort()).toEqual([
        "attachments",
        "hasHtml",
        "html",
        "messageId",
        "text",
      ]);
  });

  it("a server with Mailbox Login off answers method_disabled", async () => {
    const fake = new FakeServer({
      signIn: { local: true, mailbox: false, mailboxDomains: [], sso: [] },
    });
    expect(await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password)).toEqual({
      kind: "notAvailable",
    });
    expectContract(fake);
  });

  it("first-time setup: every request and answer matches", async () => {
    const fake = new FakeServer({ start: "setupRequired" });
    const { setup, auth } = fake;
    await setup.getStatus();
    await auth.getMethods();
    await setup.complete(buildCompleteRequest(fullState(), "system")); // 401, no session
    await setup.startSession("WRONG-CODE-0000");
    await setup.startSession(FAKE_SETUP_CODE);
    await setup.detectMailServer("mail.example.test", false);
    await setup.detectMailServer("partial.example.test", false);
    await setup.detectMailServer("169.254.169.254", true);
    await setup.detectMailServer("10.0.0.5", false);
    await setup.detectMailServer("not a host", false);
    await setup.testSso({ type: "google" });
    await setup.testSso({ type: "keycloak", issuer: "https://sso.example.test/realms/x" });
    await setup.testSso({ type: "generic", issuer: "http://insecure.example.test" });
    const bad = fullState();
    await setup.complete(
      buildCompleteRequest({ ...bad, admin: { ...bad.admin, password: "short" } }, "light"),
    );
    // The administrator is required to set up two-step verification: 202, a pending sign-in.
    const result = await setup.complete(buildCompleteRequest(fullState(), "dark"));
    expect(result).toMatchObject({
      kind: "twoStep",
      pending: { stage: "set_up", requiredFor: "administrators", kind: "standard" },
    });
    await setup.startSession(FAKE_SETUP_CODE); // 409 after setup
    expect(await auth.getSession()).toBeNull(); // 401: no session before the second step
    expect(await fake.twoStep.getPending()).toMatchObject({ stage: "set_up" });
    await fake.twoStep.cancel();
    expect(await fake.twoStep.getPending()).toBeNull();
    expectContract(fake);
    expect(fake.exchanges.map((e) => e.status)).toEqual([
      200, 200, 401, 401, 200, 200, 200, 200, 200, 422, 200, 200, 422, 422, 202, 409, 401, 200, 204,
      401,
    ]);
  });

  it("Detect Settings: refusals, limits and the end of setup match", async () => {
    const fake = new FakeServer({ start: "setupRequired" });
    const { setup } = fake;
    expect(await setup.detectMailServer("mail.example.test", false)).toEqual({
      kind: "sessionExpired",
    });
    await setup.startSession(FAKE_SETUP_CODE);
    const outcomes: string[] = [];
    for (const host of ["127.0.0.1", "::1", "unknown.example.test", "nothing.example.test"]) {
      const r = await setup.detectMailServer(host, true);
      if (r.kind === "done") outcomes.push(r.detection.outcome);
    }
    expect(outcomes).toEqual([
      "address_not_allowed",
      "address_not_allowed",
      "name_not_found",
      "checked",
    ]);
    // Ten per window, then 429 with a retry hint.
    for (let i = 0; i < 6; i += 1) await setup.detectMailServer("mail.example.test", false);
    expect(await setup.detectMailServer("mail.example.test", false)).toMatchObject({
      kind: "throttled",
      retryAfterSeconds: 900,
    });
    const busy = new FakeServer({ start: "setupRequired", detectBusy: true });
    await busy.setup.startSession(FAKE_SETUP_CODE);
    expect(await busy.setup.detectMailServer("mail.example.test", false)).toMatchObject({
      kind: "throttled",
      retryAfterSeconds: 5,
    });
    await setup.complete(buildCompleteRequest(fullState(), "dark"));
    expect(await setup.detectMailServer("mail.example.test", false)).toEqual({
      kind: "alreadyComplete",
    });
    expectContract(fake);
    expectContract(busy);
    expect(fake.exchanges.map((e) => e.status)).toEqual([
      401, 200, 200, 200, 200, 200, 200, 200, 200, 200, 200, 200, 429, 202, 409,
    ]);
  });

  it("Look Up: found, nothing found, refusals, limits and the end of setup match", async () => {
    const fake = new FakeServer({ start: "setupRequired" });
    const { setup } = fake;
    expect(await setup.lookUpMailSettings("priya@example.test")).toEqual({
      kind: "sessionExpired",
    });
    await setup.startSession(FAKE_SETUP_CODE);
    const found = await setup.lookUpMailSettings("priya@example.test");
    expect(found).toMatchObject({
      kind: "done",
      lookup: {
        domain: "example.test",
        found: {
          source: "autoconfig_host",
          imap: { host: "mail.example.test", port: 993, place: "in_domain", addresses: "public" },
        },
      },
    });
    expect(await setup.lookUpMailSettings("priya@elsewhere.test")).toMatchObject({
      kind: "done",
      lookup: { found: { source: "well_known", imap: { place: "elsewhere" } } },
    });
    expect(await setup.lookUpMailSettings("priya@nothing.test")).toMatchObject({
      kind: "done",
      lookup: { found: null, tried: [{ problem: "not_published" }, { problem: "not_published" }] },
    });
    expect((await setup.lookUpMailSettings("not an address")).kind).toBe("invalid");
    for (let i = 0; i < 7; i += 1) await setup.lookUpMailSettings("priya@example.test");
    expect(await setup.lookUpMailSettings("priya@example.test")).toMatchObject({
      kind: "throttled",
      retryAfterSeconds: 900,
    });
    await setup.complete(buildCompleteRequest(fullState(), "dark"));
    expect(await setup.lookUpMailSettings("priya@example.test")).toEqual({
      kind: "alreadyComplete",
    });
    expectContract(fake);
    expect(fake.exchanges.map((e) => e.status)).toEqual([
      401, 200, 200, 200, 200, 422, 200, 200, 200, 200, 200, 200, 200, 429, 202, 409,
    ]);
  });

  it("Detect Settings: the newer outcomes and findings match", async () => {
    const fake = new FakeServer({ start: "setupRequired" });
    const { setup } = fake;
    await setup.startSession(FAKE_SETUP_CODE);
    const outcome = async (host: string) => {
      const r = await setup.detectMailServer(host, false);
      return r.kind === "done" ? r.detection : null;
    };
    expect((await outcome("many.example.test"))?.outcome).toBe("too_many_addresses");
    expect((await outcome("policy.example.test"))?.outcome).toBe("not_allowed_by_policy");
    expect(await outcome("plaintext.example.test")).toMatchObject({
      imap: { result: "not_encrypted" },
      smtp: { result: "tls_failed" },
      sieve: { result: "trust_store_unavailable" },
    });
    expectContract(fake);
  });

  it("Detect Settings: the fake reads hosts like the server's parse_host", async () => {
    const fake = new FakeServer({ start: "setupRequired" });
    const { setup } = fake;
    await setup.startSession(FAKE_SETUP_CODE);
    const host = async (typed: string) => {
      const r = await setup.detectMailServer(typed, true);
      return r.kind === "done" ? r.detection.host : r.kind;
    };
    // IP addresses in their canonical form.
    expect(await host("::FFFF:10.0.0.5")).toBe("10.0.0.5");
    expect(await host("2001:DB8:0:0:1:0:0:1")).toBe("2001:db8::1:0:0:1");
    expect(await host("2001:4860:0000::0:8888")).toBe("2001:4860::8888");
    expect(await host("Mail.Example.Test.")).toBe("mail.example.test");
    // Names resolvers would read as numbers, brackets, bad labels: refused.
    for (const typed of [
      "0x7f000001",
      "0x7f.1",
      "127.1",
      "10.0.0.010",
      "2130706433",
      "[::1]",
      "-mail.example.test",
      "mail-.example.test",
      "1:2:3:4:5:6:7:8:9",
    ])
      expect(await host(typed)).toBe("invalid");
    expectContract(fake);
  });

  it("Detect Settings: a refusal by one limit uses up none of the others", async () => {
    const fake = new FakeServer({ start: "setupRequired" });
    const { setup } = fake;
    await setup.startSession(FAKE_SETUP_CODE);
    for (let i = 0; i < 10; i += 1)
      expect((await setup.detectMailServer("mail.example.test", false)).kind).toBe("done");
    expect((await setup.detectMailServer("mail.example.test", false)).kind).toBe("throttled");
    // A new setup session is still held back by the client-address limit.
    await setup.startSession(FAKE_SETUP_CODE);
    expect((await setup.detectMailServer("mail.example.test", false)).kind).toBe("throttled");
    expectContract(fake);
  });

  it("first-time setup with two-step verification optional signs in at once", async () => {
    const fake = new FakeServer({ start: "setupRequired" });
    await fake.setup.startSession(FAKE_SETUP_CODE);
    const s = fullState();
    const request = buildCompleteRequest(
      { ...s, admin: { ...s.admin, twoStep: false }, local: { ...s.local, twoStep: "optional" } },
      "system",
    );
    expect(await fake.setup.complete(request)).toMatchObject({ kind: "ok" });
    expectContract(fake);
  });

  it("two-step verification at sign-in: set-up, code, trusted browser, every answer matches", async () => {
    const fake = new FakeServer({
      start: "signedOut",
      twoStep: { policy: "administrators_only" },
    });
    const { auth, twoStep } = fake;
    const email = FAKE_ADMIN.email;
    // Required set-up at the first sign-in.
    const first = await auth.login("local", email, FAKE_ADMIN.password);
    expect(first).toMatchObject({
      kind: "twoStep",
      pending: { stage: "set_up", requiredFor: "administrators" },
    });
    expect(await auth.getSession()).toBeNull();
    expect(await twoStep.getPending()).toMatchObject({ stage: "set_up" });
    expect(await twoStep.submitCode("123456", false)).toEqual({ kind: "wrongStep" });
    expect(await twoStep.newRecoveryCodes()).toEqual({ kind: "wrongStep" });
    const started = await twoStep.startSetup();
    expect(started).toMatchObject({ kind: "ok", setup: { digits: 6, period: 30 } });
    if (started.kind === "ok") {
      expect(started.setup.otpauthUri).toMatch(/^otpauth:\/\/totp\//);
      expect(started.setup.otpauthUri).toContain(started.setup.setupKey);
    }
    expect(await twoStep.confirmSetup("000000")).toEqual({ kind: "invalid" });
    const confirmed = await twoStep.confirmSetup(fake.codeFor(email, { setup: true }));
    expect(confirmed).toMatchObject({ kind: "ok" });
    if (confirmed.kind === "ok") expect(confirmed.recoveryCodes).toHaveLength(10);
    expect(await twoStep.getPending()).toMatchObject({ stage: "codes", codesReason: "set_up" });
    expect(await twoStep.newRecoveryCodes()).toMatchObject({ kind: "ok" }); // after a reload
    const finished = await twoStep.finish();
    expect(finished).toMatchObject({
      kind: "ok",
      user: { email, twoStepEnabled: true, secondStep: "code" },
    });
    await auth.logout();

    // The code prompt; a used code is refused; trusting the browser.
    fake.now += 30;
    expect(await auth.login("local", email, FAKE_ADMIN.password)).toMatchObject({
      kind: "twoStep",
      pending: { stage: "code", trustBrowserOffered: true, method: "local_accounts" },
    });
    expect(await twoStep.submitCode("000000", false)).toEqual({ kind: "invalid" });
    const code = fake.codeFor(email);
    expect(await twoStep.submitCode(code, true)).toMatchObject({ kind: "ok" });
    await auth.logout();
    expect(await auth.login("local", email, FAKE_ADMIN.password)).toMatchObject({
      kind: "ok",
      user: { secondStep: "trusted_browser" },
    });
    await auth.logout();
    expectContract(fake);
  });

  it("two-step verification at sign-in: recovery codes, lock, replay and expiry", async () => {
    const fake = new FakeServer({
      start: "signedOut",
      twoStep: {
        policy: "optional",
        enabledFor: [FAKE_ADMIN.email],
        recoveryCodesLeft: 1,
        allowTrustedBrowsers: false,
      },
    });
    const { auth, twoStep } = fake;
    const email = FAKE_ADMIN.email;
    const last = fake.recoveryCodesOf(email)[0] ?? "";
    expect(await auth.login("local", email, FAKE_ADMIN.password)).toMatchObject({
      kind: "twoStep",
      pending: { stage: "code", trustBrowserOffered: false },
    });
    // Five wrong codes, then a lock shared by codes and recovery codes.
    for (let i = 0; i < 5; i++)
      expect(await twoStep.submitRecoveryCode("AAAAA-AAAAA")).toEqual({ kind: "invalid" });
    expect(await twoStep.submitCode(fake.codeFor(email), false)).toMatchObject({
      kind: "throttled",
    });
    fake.now += 30;
    // Any case, dashes or spaces: the client sends the normalised form.
    const signedIn = await twoStep.submitRecoveryCode(last);
    expect(signedIn).toEqual({ kind: "ok", recoveryCodesLeft: 0, user: null });
    expect(await twoStep.getPending()).toMatchObject({ stage: "codes", codesReason: "none_left" });
    expect(await twoStep.newRecoveryCodes()).toMatchObject({ kind: "ok" });
    expect(await twoStep.finish()).toMatchObject({
      kind: "ok",
      user: { secondStep: "recovery_code" },
    });
    await auth.logout();

    // The same code twice in one time step: the second is "already used".
    fake.now += 30;
    await auth.login("local", email, FAKE_ADMIN.password);
    const code = fake.codeFor(email);
    expect(await twoStep.submitCode(code, false)).toMatchObject({ kind: "ok" });
    await auth.logout();
    await auth.login("local", email, FAKE_ADMIN.password);
    expect(await twoStep.submitCode(code, false)).toEqual({ kind: "alreadyUsed" });

    // A pending sign-in ends after 5 minutes.
    fake.now += 301;
    expect(await twoStep.getPending()).toBeNull();
    expect(await twoStep.submitCode(fake.codeFor(email), false)).toEqual({ kind: "expired" });
    expectContract(fake);
  });

  it("the recovery sign-in asks for the second step too", async () => {
    const fake = new FakeServer({
      start: "signedOut",
      twoStep: { policy: "administrators_only", enabledFor: [FAKE_ADMIN.email] },
    });
    expect(await fake.auth.recover(FAKE_ADMIN.email, FAKE_ADMIN.password)).toMatchObject({
      kind: "twoStep",
      pending: { kind: "recovery", stage: "code", trustBrowserOffered: false },
    });
    expect(await fake.twoStep.submitCode(fake.codeFor(FAKE_ADMIN.email), false)).toMatchObject({
      kind: "ok",
      user: { recovery: true },
    });
    expectContract(fake);
  });

  it("account security: proof, set-up, codes, browsers, sessions, password", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    const { account, auth } = fake;
    await auth.getSession(); // the session's CSRF token, as at start-up
    const email = FAKE_ADMIN.email;
    const before = await account.security();
    expect(before).toMatchObject({
      user: { email, role: "administrator" },
      twoStep: { enabled: false, required: false },
      password: { kind: "wemailit" },
      confirm: { kind: "password", confirmedUntil: null },
    });
    expect(before.sessions[0]).toMatchObject({ current: true });
    expect(before.sessions.length).toBeGreaterThan(2);
    // A WeMailIt session signs out others without a proof.
    const others = before.sessions.filter((s) => !s.current);
    expect(await account.signOutSession(others[0]?.id ?? "")).toEqual({ kind: "ok" });
    expect(await account.signOutOtherSessions()).toEqual({
      kind: "ok",
      signedOut: others.length - 1,
    });
    // Without a fresh proof: 403 confirm_required.
    expect(await account.startSetup()).toEqual({ kind: "confirmRequired" });
    expect(await account.confirm({ password: "wrong password" })).toEqual({ kind: "incorrect" });
    expect(await account.confirm({ password: FAKE_ADMIN.password })).toMatchObject({ kind: "ok" });
    expect(await account.startSetup()).toMatchObject({ kind: "ok" });
    expect(await account.confirmSetup("000000")).toEqual({ kind: "invalid" });
    const on = await account.confirmSetup(fake.codeFor(email, { setup: true }));
    expect(on).toMatchObject({ kind: "ok" });
    if (on.kind === "ok") expect(on.recoveryCodes).toHaveLength(10);
    // Replacing the app keeps the codes.
    expect(await account.startSetup()).toMatchObject({ kind: "ok" });
    fake.now += 30;
    expect(await account.confirmSetup(fake.codeFor(email, { setup: true }))).toEqual({
      kind: "ok",
      recoveryCodes: null,
    });
    expect(await account.newRecoveryCodes()).toMatchObject({ kind: "ok" });
    expect(await account.security()).toMatchObject({
      twoStep: { enabled: true, recoveryCodesLeft: 10 },
    });
    expect(await account.forgetTrustedBrowsers()).toBe(0);
    // With two-step verification on, only a code (or a recovery code) confirms.
    expect((await account.security()).confirm.kind).toBe("code");
    fake.now += 400;
    expect(await account.disable()).toEqual({ kind: "confirmRequired" });
    expect(await account.confirm({ password: FAKE_ADMIN.password })).toEqual({
      kind: "incorrect",
    });
    expect(await account.confirm({ code: fake.recoveryCodesOf(email)[0] ?? "" })).toMatchObject({
      kind: "ok",
    });
    expect(await account.disable()).toEqual({ kind: "ok" });
    expect(await auth.changePassword("wrong password", "a new long password")).toMatchObject({
      kind: "invalid",
      fields: [{ field: "currentPassword" }],
    });
    expect(await auth.changePassword(FAKE_ADMIN.password, "a new long password")).toMatchObject({
      kind: "ok",
      user: { email },
    });
    expectContract(fake);
  });

  it("account security: the policy keeps two-step verification on", async () => {
    const fake = new FakeServer({
      start: "signedIn",
      twoStep: { policy: "administrators_only", enabledFor: [FAKE_ADMIN.email] },
    });
    const { account } = fake;
    await fake.auth.getSession();
    expect(await account.security()).toMatchObject({
      twoStep: { enabled: true, required: true },
      confirm: { kind: "code" },
    });
    await account.confirm({ code: fake.codeFor(FAKE_ADMIN.email) });
    expect(await account.disable()).toEqual({ kind: "required" });
    expectContract(fake);
  });

  it("administration: settings need a proof; reset needs one and refuses yourself", async () => {
    const fake = new FakeServer({
      start: "signedIn",
      twoStep: { policy: "optional", enabledFor: [FAKE_ADMIN.email, FAKE_USER.email] },
    });
    const { admin, account } = fake;
    await fake.auth.getSession();
    const before = await admin.twoStep();
    expect(before).toMatchObject({ policy: "optional", allowTrustedBrowsers: true });
    const me = before.people.find((p) => p.you);
    const other = before.people.find((p) => p.email === FAKE_USER.email);
    expect(me?.email).toBe(FAKE_ADMIN.email);
    expect(other).toMatchObject({ enabled: true, role: "user" });
    const settings = {
      policy: "everyone" as const,
      askAfterMailboxLogin: true,
      askAfterSingleSignOn: false,
      allowTrustedBrowsers: false,
    };
    expect(await admin.saveTwoStep(settings)).toEqual({ kind: "confirmRequired" });
    expect(await admin.resetTwoStep(other?.id ?? "", null)).toEqual({ kind: "confirmRequired" });
    // Two-step verification is on for the administrator: a code confirms.
    expect(await account.confirm({ code: fake.codeFor(FAKE_ADMIN.email) })).toMatchObject({
      kind: "ok",
    });
    expect(await admin.saveTwoStep(settings)).toMatchObject({
      kind: "ok",
      admin: { policy: "everyone", allowTrustedBrowsers: false },
    });
    expect(await admin.resetTwoStep(me?.id ?? "", null)).toEqual({ kind: "self" });
    expect(await admin.resetTwoStep("no-such-person", null)).toEqual({ kind: "notFound" });
    expect(await admin.resetTwoStep(other?.id ?? "", "lost phone, confirmed by call")).toEqual({
      kind: "ok",
    });
    const after = await admin.twoStep();
    expect(after.people.find((p) => p.id === other?.id)).toMatchObject({
      enabled: false,
      required: true,
      resetBy: FAKE_ADMIN.name,
    });
    expectContract(fake);
  });

  it("reset wemailit password: links, the page, refusals, limits and the notice match", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    const { passwordLinks: links, account } = fake;
    await fake.auth.getSession();
    const status = await links.status("u2");
    expect(status).toMatchObject({
      kind: "ok",
      value: { id: "u2", refused: null, openLink: null, recovery: false },
    });
    expect(await links.status("u1")).toMatchObject({ value: { refused: "yourself" } });
    expect(await links.make("u2", true, null)).toEqual({ kind: "confirmRequired" });
    expect(await account.confirm({ password: FAKE_ADMIN.password })).toMatchObject({ kind: "ok" });
    expect(await links.make("u1", true, null)).toMatchObject({
      kind: "failed",
      failure: { status: 409, code: "conflict" },
    });
    expect(await links.make("u2", true, "x".repeat(201))).toMatchObject({
      kind: "failed",
      failure: { status: 422, fields: [{ field: "reason" }] },
    });
    expect(await links.withdraw("u2")).toMatchObject({ failure: { status: 409 } });
    const made = await links.make("u2", true, "forgot password");
    if (made.kind !== "ok") throw new Error("no link");
    expect(made.value).toMatchObject({ passwordStopped: true, linkBase: null });
    expect(await links.status("u2")).toMatchObject({
      value: { openLink: { madeBy: FAKE_ADMIN.name, stoppedPassword: true } },
    });
    expect(await links.withdraw("u2")).toEqual({ kind: "ok", value: null });
    expect(await links.checkLink(made.value.linkToken)).toMatchObject({
      failure: { status: 404, code: "not_found" },
    });
    const second = await links.make("u2", false, null);
    if (second.kind !== "ok") throw new Error("no link");
    const token = second.value.linkToken;
    expect(await links.checkLink(token)).toMatchObject({
      kind: "ok",
      value: { email: FAKE_USER.email },
    });
    expect(await links.setPassword(token, "short")).toMatchObject({
      failure: { status: 422, fields: [{ field: "password" }] },
    });
    // 3 per person per day (D15): the third is made, the fourth refused.
    const third = await links.make("u2", false, null);
    if (third.kind !== "ok") throw new Error("no link");
    expect(await links.make("u2", false, null)).toMatchObject({
      failure: { status: 429, code: "rate_limited" },
    });
    expect(await links.setPassword(third.value.linkToken, "a brand new fake password")).toEqual({
      kind: "ok",
      value: null,
    });
    await fake.auth.login("local", FAKE_USER.email, "a brand new fake password");
    expect(await links.notice()).toMatchObject({
      kind: "ok",
      value: { madeBy: FAKE_ADMIN.name, passkeys: 0 },
    });
    expect(await links.dismissNotice()).toEqual({ kind: "ok", value: null });
    expect(await links.notice()).toEqual({ kind: "ok", value: null });
    expectContract(fake);
  });

  it("administration: single sign-on people; allowing re-link needs a proof, cancelling does not", async () => {
    const fake = new FakeServer({ start: "signedIn", singleSignOn: { people: "mixed" } });
    const { admin, account } = fake;
    await fake.auth.getSession();
    const page = await admin.singleSignOn();
    const provider = page.providers[0];
    expect(provider).toMatchObject({ id: FAKE_SSO_PROVIDER_ID, clientSecretSet: true });
    expect(JSON.stringify(page)).not.toMatch(/subject/i);
    const pid = provider?.id ?? "";
    const jamie = provider?.people.find((p) => p.name === "Jamie Ross");
    const priya = provider?.people.find((p) => p.name === "Priya Nair");
    const casey = provider?.people.find((p) => p.name === "Casey Ford");
    expect(casey).toMatchObject({ status: "not_linked", relinkBlocked: "administrator" });
    expect(await admin.allowRelink(pid, jamie?.id ?? "")).toEqual({ kind: "confirmRequired" });
    expect(await admin.allowRelinkAll(pid)).toEqual({ kind: "confirmRequired" });
    // Cancelling needs no proof.
    expect(await admin.cancelRelink(pid, priya?.id ?? "")).toMatchObject({ kind: "ok" });
    expect(await admin.cancelRelink(pid, priya?.id ?? "")).toMatchObject({ kind: "refused" });
    expect(await account.confirm({ password: FAKE_ADMIN.password })).toMatchObject({ kind: "ok" });
    expect(await admin.allowRelink(pid, casey?.id ?? "")).toMatchObject({ kind: "refused" });
    expect(await admin.allowRelink("no-such-provider", jamie?.id ?? "")).toEqual({
      kind: "notFound",
    });
    const one = await admin.allowRelink(pid, jamie?.id ?? "");
    expect(
      one.kind === "ok" && one.page.providers[0]?.people.find((p) => p.id === jamie?.id),
    ).toMatchObject({ status: "relink_allowed", relinkAllowedBy: FAKE_ADMIN.email });
    expect(await admin.allowRelinkAll(pid)).toMatchObject({ kind: "ok", allowed: 2, leftOut: 1 });
    expectContract(fake);
  });

  it("administration: mailcow control, every route, request and answer matches", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    const { mailcow, account } = fake;
    await fake.auth.getSession();
    // Before setup: reads are refused, Test and Save work with the setup key.
    expect(await mailcow.status()).toMatchObject({ kind: "ok", value: { connection: null } });
    expect(await mailcow.overview()).toMatchObject({ kind: "failed" });
    const input = {
      address: "https://mail.example.test",
      keySource: "setup" as const,
      changesAllowed: true,
    };
    expect(await mailcow.test(input)).toMatchObject({ kind: "ok" });
    expect(await mailcow.test({ ...input, keySource: "new", apiKey: "bad-key" })).toMatchObject({
      kind: "failed",
      failure: { code: "mailcow_key_refused" },
    });
    expect(await mailcow.saveConnection(input)).toEqual({ kind: "confirmRequired" });
    expect(await account.confirm({ password: FAKE_ADMIN.password })).toMatchObject({ kind: "ok" });
    expect(await mailcow.saveConnection(input)).toMatchObject({ kind: "ok" });
    // Reads.
    for (const read of [
      mailcow.overview(),
      mailcow.mailboxes(),
      mailcow.aliases(),
      mailcow.domains(),
      mailcow.appPasswords("admin@example.test"),
      mailcow.quarantine(),
      mailcow.queue(),
      mailcow.log("postfix"),
      mailcow.log("spam_filter"),
    ])
      expect(await read).toMatchObject({ kind: "ok" });
    // Changes.
    const added = await mailcow.addMailbox({
      localPart: "sam",
      domain: "example.test",
      name: "Sam",
      quotaMib: 1024,
      addPerson: true,
    });
    expect(added).toMatchObject({ kind: "ok" });
    expect(
      await mailcow.addMailbox({
        localPart: "",
        domain: "example.test",
        name: "",
        quotaMib: 1024,
        addPerson: false,
      }),
    ).toMatchObject({ kind: "failed", failure: { code: "validation_failed" } });
    const lee = "lee.chen@example.test";
    expect(await mailcow.setMailboxState(lee, "sign_in_blocked")).toMatchObject({ kind: "ok" });
    expect(await mailcow.setMailboxState(lee, "allowed")).toMatchObject({ kind: "ok" });
    expect(await mailcow.editMailbox(lee, { name: "Lee C" })).toMatchObject({ kind: "ok" });
    expect(await mailcow.editMailbox(lee, { quotaMib: 2048 })).toMatchObject({ kind: "ok" });
    expect(
      await mailcow.setProtocols(lee, {
        imap: true,
        pop3: false,
        smtp: true,
        sieve: true,
        sogo: true,
        eas: false,
        dav: true,
      }),
    ).toMatchObject({ kind: "ok" });
    const link = await mailcow.passwordLink(lee, true);
    expect(link).toMatchObject({ kind: "ok" });
    const token = link.kind === "ok" ? link.value.linkToken : "";
    expect(await mailcow.addAlias("new@example.test", [lee], null)).toMatchObject({ kind: "ok" });
    expect(await mailcow.editAlias(1, [lee], null)).toMatchObject({ kind: "ok" });
    expect(await mailcow.setAliasState(1, false)).toMatchObject({ kind: "ok" });
    expect(
      await mailcow.createAppPassword("admin@example.test", "Laptop", ["imap", "smtp"]),
    ).toMatchObject({ kind: "ok" });
    expect(await mailcow.setAppPasswordState("admin@example.test", 2, true)).toMatchObject({
      kind: "ok",
    });
    // Link To Me: a shared mailbox, a person's (needs the tick) and Unlink.
    const shared = "info@example.test";
    expect(await mailcow.linkToMe(shared, false)).toMatchObject({
      kind: "ok",
      value: { result: "linked" },
    });
    // The confirmation is used up: the next link needs its own.
    expect(await mailcow.linkToMe("person@example.test", true)).toEqual({
      kind: "confirmRequired",
    });
    await account.confirm({ password: FAKE_ADMIN.password });
    expect(await mailcow.linkToMe("person@example.test", false)).toMatchObject({
      kind: "failed",
      failure: { code: "validation_failed", fields: [{ field: "allowed" }] },
    });
    expect(await mailcow.linkToMe("person@example.test", true)).toMatchObject({ kind: "ok" });
    expect(await mailcow.mailboxes()).toMatchObject({ kind: "ok" });
    expect((await fake.people.mailbox()).administratorMailboxes).toHaveLength(2);
    await account.confirm({ password: FAKE_ADMIN.password });
    expect(await mailcow.unlinkFromMe(shared)).toEqual({
      kind: "ok",
      value: { appPassword: "turned_off" },
    });
    expect(await mailcow.unlinkFromMe(shared)).toMatchObject({
      kind: "failed",
      failure: { code: "not_found" },
    });
    // Shared mailboxes: refusals, sharing, adding, unlinking, taking off, stopping.
    await account.confirm({ password: FAKE_ADMIN.password });
    expect(await mailcow.shareMailbox("person@example.test", [])).toMatchObject({
      kind: "failed",
      failure: { code: "conflict" },
    });
    expect(await mailcow.shareMailbox("nobody@example.test", [])).toMatchObject({
      kind: "failed",
      failure: { code: "validation_failed", fields: [{ field: "address" }] },
    });
    const before = await mailcow.sharedMailboxes();
    const ids = before.kind === "ok" ? before.value.choices.map((c) => c.id) : [];
    expect(await mailcow.shareMailbox(shared, ids)).toMatchObject({
      kind: "ok",
      value: { mailboxes: [{ address: shared, nowBelongsTo: null }] },
    });
    expect(await mailcow.addSharedMailbox("other@example.test")).toMatchObject({
      kind: "failed",
      failure: { code: "not_found" },
    });
    expect(await mailcow.ownSharedMailboxes()).toMatchObject({
      kind: "ok",
      value: { available: [{ address: shared }] },
    });
    expect(await mailcow.addSharedMailbox(shared)).toEqual({
      kind: "ok",
      value: { result: "linked" },
    });
    expect(await mailcow.ownSharedMailboxes()).toMatchObject({
      kind: "ok",
      value: { available: [], added: [{ address: shared, connected: true }] },
    });
    expect(await mailcow.unlinkSharedMailbox(shared)).toEqual({ kind: "ok", value: null });
    expect(await mailcow.changeSharedPeople(shared, [], ids)).toMatchObject({
      kind: "ok",
      value: { mailboxes: [{ people: [] }] },
    });
    expect(await mailcow.stopSharing(shared)).toMatchObject({
      kind: "ok",
      value: { mailboxes: [] },
    });
    expect(await mailcow.releaseQuarantine(1)).toMatchObject({ kind: "ok" });
    expect(await mailcow.retryQueue("4A7F21C9E3")).toMatchObject({ kind: "ok" });
    expect(await mailcow.retryQueue(null)).toMatchObject({ kind: "ok" });
    // A refused change and a lost answer.
    // The link blocked Lee's sign-in; Info's is allowed, so these send a change.
    const info = "info@example.test";
    fake.mailcowServer.nextTroubles.push("refused");
    expect(await mailcow.setMailboxState(info, "sign_in_blocked")).toMatchObject({
      kind: "failed",
      failure: { code: "mailcow_refused" },
    });
    fake.mailcowServer.nextTroubles.push("lost");
    expect(await mailcow.setMailboxState(info, "sign_in_blocked")).toMatchObject({
      kind: "failed",
      failure: { code: "mailcow_outcome_unknown" },
    });
    expect(await mailcow.changes()).toMatchObject({ kind: "ok" });
    // The public password page.
    expect(await mailcow.checkLink(token)).toMatchObject({ kind: "ok", value: { mailbox: lee } });
    expect(await mailcow.setPassword(token, "short")).toMatchObject({ kind: "failed" });
    expect(await mailcow.setPassword(token, "correct horse battery")).toMatchObject({ kind: "ok" });
    expect(await mailcow.checkLink(token)).toMatchObject({ kind: "failed" });
    // Withdraw Link stops an open link; a second time nothing is open.
    const second = await mailcow.passwordLink(lee, false);
    const secondToken = second.kind === "ok" ? second.value.linkToken : "";
    expect(await mailcow.withdrawPasswordLink(lee)).toEqual({
      kind: "ok",
      value: { result: "done", linksWithdrawn: 1 },
    });
    expect(await mailcow.withdrawPasswordLink(lee)).toEqual({
      kind: "ok",
      value: { result: "already", linksWithdrawn: 0 },
    });
    expect(await mailcow.checkLink(secondToken)).toMatchObject({ kind: "failed" });
    // Block Sign-In withdraws an open link too.
    await mailcow.passwordLink(lee, false);
    expect(await mailcow.setMailboxState(lee, "sign_in_blocked")).toEqual({
      kind: "ok",
      value: { result: "done", linksWithdrawn: 1 },
    });
    // Turning changes off and removing the connection need no proof.
    expect(await mailcow.setChangesAllowed(false)).toMatchObject({ kind: "ok" });
    expect(await mailcow.removeConnection()).toMatchObject({ kind: "ok" });
    expectContract(fake);
    // No answer carries the key, and nothing went to a delete route.
    const answers = JSON.stringify(fake.exchanges.map((e) => e.response));
    expect(answers).not.toContain("rw-setup-key");
    expect(fake.exchanges.some((e) => e.method === "DELETE" && e.path.includes("mailcow"))).toBe(
      false,
    );
  });

  it.each([
    ["read_only", "read_only"],
    ["not_set_up", "not_set_up"],
    ["key_refused", "key_refused"],
    ["not_answering", "unreachable"],
  ] as const)(
    "administration: people, Mailcow %s never stops the WeMailIt block",
    async (state, failure) => {
      const fake = new FakeServer({ start: "signedIn", mailcow: "readWrite" });
      fake.confirmMailcowForSession();
      fake.peopleState.mailcow = state;
      const { people } = fake;
      await fake.auth.getSession();
      const page = await people.people();
      expect(page.mailcow.canBlock).toBe(false);
      const uid = page.people.find((p) => p.email === FAKE_USER.email)?.id ?? "";
      // The Mailcow block alone: refused, nothing done.
      expect(await people.block(uid, false, true)).toMatchObject({ kind: "refused" });
      // With WeMailIt sign-in: blocked in WeMailIt; the Mailcow half is not done.
      expect(await people.block(uid, true, true)).toMatchObject({
        kind: "ok",
        outcome: { signedInBlocked: true, mailcow: "failed", mailcowFailure: failure },
        panel: { detail: { mailcowSignIn: "block_failed", person: { status: "blocked" } } },
      });
      expect(fake.peopleState.mailcowCalls).toEqual([]);
    },
  );

  it("administration: people, Block Person without the Mailcow confirmation", async () => {
    const fake = new FakeServer({ start: "signedIn", mailcow: "readWrite" });
    const { people } = fake;
    await fake.auth.getSession();
    const page = await people.people();
    const uid = page.people.find((p) => p.email === FAKE_USER.email)?.id ?? "";
    expect(await people.block(uid, false, true)).toEqual({ kind: "confirmRequired" });
    expect(await people.block(uid, true, true)).toMatchObject({
      kind: "ok",
      outcome: { signedInBlocked: true, mailcow: "failed", mailcowFailure: "confirm_required" },
    });
    expect(fake.peopleState.mailcowCalls).toEqual([]);
  });

  it("administration: people, a mixed-case Mailcow mailbox is the person's", async () => {
    const fake = new FakeServer({ start: "signedIn", mailcow: "readWrite" });
    fake.confirmMailcowForSession();
    fake.mailcowServer.ensureMailbox("Mixed.Case@example.test", "Mixed Case");
    const { people } = fake;
    await fake.auth.getSession();
    let page = await people.people();
    expect(page.sync?.withoutAccount.map((m) => m.address)).toContain("Mixed.Case@example.test");
    const added = await people.addPerson("mixed.case@example.test", "Mixed Case");
    expect(added).toMatchObject({ kind: "ok" });
    page = await people.people();
    expect(page.sync?.withoutAccount.map((m) => m.address)).not.toContain(
      "Mixed.Case@example.test",
    );
    const person = page.people.find((p) => p.email === "mixed.case@example.test");
    expect(person?.mailbox).toBe("not_linked");
    expect(await people.block(person?.id ?? "", true, true)).toMatchObject({
      kind: "ok",
      outcome: { mailcow: "done" },
      panel: { detail: { person: { mailbox: "sign_in_blocked" } } },
    });
  });

  it("administration: people, block, Mailcow, devices and linking match", async () => {
    const fake = new FakeServer({
      start: "signedIn",
      twoStep: { policy: "optional", enabledFor: [FAKE_ADMIN.email] },
      mailcow: "readWrite",
    });
    const { people, account } = fake;
    await fake.auth.getSession();
    const page = await people.people();
    expect(page.mailcow).toMatchObject({ state: "changes_allowed", canBlock: true });
    const me = page.you;
    const user = page.people.find((p) => p.email === FAKE_USER.email);
    const uid = user?.id ?? "";
    expect(await people.person(uid)).toMatchObject({ kind: "ok" });
    expect(await people.person("no-such-person")).toEqual({ kind: "notFound" });
    // Two-step verification is on for the administrator: Block needs a fresh proof.
    expect(await people.block(uid, true, true)).toEqual({ kind: "confirmRequired" });
    expect(await account.confirm({ code: fake.codeFor(FAKE_ADMIN.email) })).toMatchObject({
      kind: "ok",
    });
    expect(await people.block(me, true, false)).toMatchObject({ kind: "refused" });
    expect(await people.block(uid, false, false)).toMatchObject({ kind: "refused" });
    fake.peopleState.mailcowFails = "refused";
    expect(await people.block(uid, true, true)).toMatchObject({
      kind: "ok",
      outcome: { signedInBlocked: true, mailcow: "failed", mailcowFailure: "refused" },
    });
    // Too slow: not known (Mailcow may have done it), never "failed".
    fake.peopleState.mailcowFails = "not_answering";
    expect(await people.mailcowBlock(uid)).toMatchObject({
      kind: "ok",
      outcome: { mailcow: "unknown", mailcowFailure: "not_answering" },
      panel: { detail: { mailcowSignIn: "block_pending" } },
    });
    fake.peopleState.mailcowFails = null;
    expect(await people.mailcowBlock(uid)).toMatchObject({
      kind: "ok",
      outcome: { mailcow: "done" },
    });
    expect(await people.unblock(uid)).toMatchObject({ kind: "ok" });
    expect(await people.unblock(uid)).toMatchObject({ kind: "refused" });
    expect(await people.mailcowAllow(uid)).toMatchObject({
      kind: "ok",
      outcome: { mailcow: "done" },
    });
    expect(await people.addPerson(FAKE_MAILBOX.email, "Mia Box")).toMatchObject({ kind: "ok" });
    expect(await people.addPerson(FAKE_MAILBOX.email, "Mia Box")).toMatchObject({
      kind: "refused",
    });
    expect(await people.addPerson("nobody@example.test", "Nobody")).toMatchObject({
      kind: "refused",
    });

    const devices = await people.devices();
    const laptop = devices.devices.find((d) => d.name === "PERSON-LAPTOP");
    const did = laptop?.id ?? "";
    expect(await people.deviceAction(did, "lock")).toMatchObject({ kind: "ok" });
    expect(await people.deviceAction(did, "lock")).toMatchObject({ kind: "refused" });
    expect(await people.deviceAction(did, "unlock")).toMatchObject({ kind: "ok" });
    expect(await people.deviceAction(did, "unlink")).toMatchObject({ kind: "ok" });
    expect(await people.deviceAction("no-such-device", "lock")).toEqual({ kind: "notFound" });
    expect(await people.ownDevices()).toHaveLength(1);

    const rid = fake.peopleState.addLinkRequest();
    const shown = await people.linkRequest(rid);
    expect(shown).toMatchObject({ kind: "ok", request: { state: "waiting" } });
    // The browser is never told the code: the person types it.
    expect(JSON.stringify(shown)).not.toContain("K7F");
    expect(await people.approveLink(rid, "")).toMatchObject({ kind: "wrongCode" });
    expect(await people.approveLink(rid, "AAA-AAA")).toEqual({
      kind: "wrongCode",
      message: "That code does not match the one in your app.",
    });
    expect(await people.approveLink(rid, " k7f 29q ")).toMatchObject({
      kind: "ok",
      request: { state: "approved" },
    });
    expect(await people.denyLink(rid)).toMatchObject({ kind: "refused" });
    // The fifth wrong code cancels the request.
    const phished = fake.peopleState.addLinkRequest("FRONT-DESK", "CDE-FGH");
    for (let i = 0; i < 4; i++)
      expect(await people.approveLink(phished, "AAA-AAA")).toMatchObject({ kind: "wrongCode" });
    expect(await people.approveLink(phished, "AAA-AAA")).toMatchObject({ kind: "refused" });
    expect(await people.approveLink(phished, "CDE-FGH")).toMatchObject({ kind: "refused" });
    expect(await people.linkRequest(phished)).toMatchObject({ request: { state: "denied" } });
    expect(await people.linkRequest("no-such-request")).toEqual({ kind: "notFound" });
    // Nothing secret is ever answered by these routes.
    const answers = fake.exchanges
      .filter((e) => /^\/(admin\/people|admin\/devices|account\/devices|device-links)/.test(e.path))
      .map((e) => e.response);
    expect(answers.length).toBeGreaterThan(10);
    expect(JSON.stringify(answers)).not.toMatch(/token|hash|password"\s*:\s*"/i);
    expect(JSON.stringify(answers)).not.toMatch(/K7F|CDE-?FGH/);
    expectContract(fake);
  });

  it("your own links: mailbox and single sign-on, every request and answer matches", async () => {
    const fake = new FakeServer({ start: "signedIn", singleSignOn: { allowAdministrators: true } });
    const { people, account } = fake;
    await fake.auth.getSession();
    const before = await people.mailbox();
    expect(before).toMatchObject({ address: FAKE_ADMIN.email, canLink: true, mailboxes: [] });
    // Linking and unlinking need a fresh Confirm It Is You.
    expect(await people.linkMailbox(FAKE_ADMIN.email, FAKE_LINK_PASSWORD)).toEqual({
      kind: "confirmRequired",
    });
    expect(await account.confirm({ password: FAKE_ADMIN.password })).toMatchObject({
      kind: "ok",
    });
    // Administrators link only their own address.
    expect(await people.linkMailbox("other@example.test", FAKE_LINK_PASSWORD)).toMatchObject({
      kind: "invalid",
      field: "email",
    });
    expect(await people.linkMailbox(FAKE_ADMIN.email, "")).toMatchObject({
      kind: "invalid",
      field: "password",
    });
    expect(await people.linkMailbox(FAKE_ADMIN.email, "wrong")).toMatchObject({
      kind: "wrongPassword",
    });
    fake.linksState.mailServerDown = true;
    expect(await people.linkMailbox(FAKE_ADMIN.email, FAKE_LINK_PASSWORD)).toMatchObject({
      kind: "unreachable",
    });
    fake.linksState.mailServerDown = false;
    const linked = await people.linkMailbox(FAKE_ADMIN.email, FAKE_LINK_PASSWORD);
    expect(linked).toMatchObject({ kind: "ok", shownAgain: false, mailbox: { main: true } });
    const id = linked.kind === "ok" ? (linked.mailbox?.accountId ?? "") : "";
    expect(await people.linkMailbox(FAKE_ADMIN.email, FAKE_LINK_PASSWORD)).toMatchObject({
      kind: "refused",
    });
    expect(await people.replaceMailboxPassword(id, "wrong")).toMatchObject({
      kind: "wrongPassword",
    });
    expect(await people.replaceMailboxPassword(id, FAKE_LINK_PASSWORD)).toMatchObject({
      kind: "ok",
    });
    expect(await people.replaceMailboxPassword("999", FAKE_LINK_PASSWORD)).toEqual({
      kind: "notFound",
    });
    expect(await people.unlinkMailbox(id)).toEqual({ kind: "ok" });
    expect(await people.unlinkMailbox(id)).toEqual({ kind: "notFound" });
    expect(await people.linkMailbox(FAKE_ADMIN.email, FAKE_LINK_PASSWORD)).toMatchObject({
      kind: "ok",
      shownAgain: true,
    });

    const methods = await people.signInMethods();
    expect(methods).toMatchObject({ canLink: true, linkedMailbox: FAKE_ADMIN.email });
    const pid = methods.providers[0]?.id ?? "";
    // Linking a provider asks for the WeMailIt password in the request itself.
    expect(await people.linkSso(pid, { password: "" })).toMatchObject({
      kind: "invalid",
      field: "password",
    });
    expect(await people.linkSso(pid, { password: "wrong" })).toMatchObject({
      kind: "invalid",
      field: "password",
    });
    const proof = { password: FAKE_ADMIN.password };
    expect(await people.linkSso("no-such-provider", proof)).toEqual({ kind: "notFound" });
    expect(await people.linkSso(pid, proof)).toMatchObject({ kind: "ok" });
    expect(await people.linkSso(pid, proof)).toMatchObject({ kind: "refused" });
    expect(await people.unlinkSso(pid)).toEqual({ kind: "ok" });
    expect(await people.unlinkSso(pid)).toEqual({ kind: "notFound" });

    // The mailbox password is sent, never answered.
    const answers = fake.exchanges
      .filter((e) => e.path.startsWith("/account/mailbox") || e.path.startsWith("/account/sso"))
      .map((e) => e.response);
    expect(JSON.stringify(answers)).not.toContain(FAKE_LINK_PASSWORD);
    expectContract(fake);
  });

  it("the mailbox of people who sign in with single sign-on", async () => {
    const fake = new FakeServer({
      start: "signedIn",
      singleSignOn: { people: "mixed", allowAdministrators: true },
    });
    const { admin, account, people } = fake;
    await fake.auth.getSession();
    expect(await people.ssoMailbox()).toMatchObject({ state: "none", canConnect: false });

    const page = await admin.singleSignOn();
    expect(page.mailcow).toBe("ready");
    const provider = page.providers[0];
    const lee = provider?.people.find((p) => p.name === "Lee Chen");
    if (!provider || !lee) throw new Error("no provider or person");
    fake.ssoMail.people.set(lee.email, { state: "waiting", reason: "ask_an_administrator" });
    expect(await admin.connectMailbox(provider.id, lee.id)).toEqual({ kind: "confirmRequired" });
    await account.confirm({ password: FAKE_ADMIN.password });
    const mailOf = (r: Awaited<ReturnType<typeof admin.connectMailbox>>) =>
      r.kind === "ok" ? r.page.providers[0]?.people.find((p) => p.id === lee.id)?.mail : undefined;
    expect(mailOf(await admin.connectMailbox(provider.id, lee.id))).toMatchObject({
      state: "connected",
      by: "administrator",
    });
    expect(mailOf(await admin.disconnectMailbox(provider.id, lee.id))).toMatchObject({
      state: "disconnected",
      canConnect: true,
    });
    expect(await admin.disconnectMailbox(provider.id, lee.id)).toEqual({ kind: "notFound" });

    // The administrator links single sign-on themself: their own mailbox.
    const pid = (await people.signInMethods()).providers[0]?.id ?? "";
    expect(await people.linkSso(pid, { password: FAKE_ADMIN.password })).toMatchObject({
      kind: "ok",
    });
    expect(await people.checkSsoMailbox()).toMatchObject({ state: "waiting" });
    fake.setMailAccess("automatic");
    expect(await people.checkSsoMailbox()).toMatchObject({ state: "connected" });
    expect(await people.disconnectSsoMailbox()).toMatchObject({
      state: "disconnected",
      disconnectedByYou: true,
      canConnect: true,
    });
    expect(await people.connectSsoMailbox()).toMatchObject({ state: "connected" });
    expectContract(fake);
  });

  it("administration: change provider, remove link, add person and remove provider", async () => {
    const fake = new FakeServer({
      start: "signedIn",
      singleSignOn: { people: "mixed", newPeople: "administrator_added_only", invitations: 1 },
    });
    const { admin, account } = fake;
    await fake.auth.getSession();
    const page = await admin.singleSignOn();
    const provider = page.providers[0];
    if (!provider) throw new Error("no provider");
    expect(provider).toMatchObject({ emailClaim: "email", privateNetwork: false });
    expect(provider.invitations).toHaveLength(1);
    const pid = provider.id;
    const lee = provider.people.find((p) => p.name === "Lee Chen");
    expect(lee).toMatchObject({ status: "linked", relinkedRecently: true });
    const base = {
      type: provider.type,
      buttonName: provider.buttonName,
      issuer: provider.issuer,
      clientId: provider.clientId,
      scopes: provider.scopes,
      emailClaim: provider.emailClaim,
      newPeople: provider.newPeople,
      requireVerifiedEmail: provider.requireVerifiedEmail,
      privateNetwork: provider.privateNetwork,
      allowAdministrators: page.allowAdministrators,
    };
    expect(provider.adminGroup).toBeNull();
    expect(await admin.testProvider(pid)).toEqual({
      kind: "done",
      outcome: "connected",
      publicUrlSet: true,
    });
    expect(await admin.testProvider("no-such-provider")).toEqual({ kind: "notFound" });
    expect(await admin.checkProvider(pid, { ...base, adminGroup: "admins" })).toMatchObject({
      kind: "ok",
      effects: { confirmRequired: true },
    });
    // The dry run: nothing saved, never a secret.
    const moved = { ...base, issuer: "https://sso.example.test/realms/new" };
    expect(await admin.checkProvider(pid, moved)).toMatchObject({
      kind: "ok",
      effects: { issuerChanged: true, linksRemoved: 3, clientSecretNeeded: true },
    });
    expect(
      await admin.checkProvider(pid, { ...base, issuer: "http://x.example.test" }),
    ).toMatchObject({ kind: "invalid" });
    expect(await admin.changeProvider(pid, moved)).toMatchObject({ kind: "invalid" });
    const withSecret = { ...moved, clientSecret: "test-only-secret" };
    expect(await admin.changeProvider(pid, withSecret)).toEqual({ kind: "linksAtRisk" });
    expect(await admin.changeProvider(pid, { ...withSecret, removeIdentityLinks: true })).toEqual({
      kind: "confirmRequired",
    });
    expect(await admin.changeProvider("no-such-provider", base)).toEqual({ kind: "notFound" });
    // Cancelling an added person needs no proof.
    const invitation = provider.invitations[0];
    expect(await admin.cancelPerson(pid, invitation?.id ?? "")).toMatchObject({ kind: "ok" });
    expect(await admin.cancelPerson(pid, invitation?.id ?? "")).toMatchObject({ kind: "refused" });
    expect(await admin.removeLink(pid, lee?.id ?? "")).toEqual({ kind: "confirmRequired" });
    expect(await admin.addPerson(pid, "Morgan Diaz", "morgan.diaz@example.test")).toEqual({
      kind: "confirmRequired",
    });
    // Links are never removed unless agreed to: the 409 comes before the proof.
    expect(await admin.removeProvider(pid, false)).toEqual({ kind: "linksAtRisk" });
    expect(await admin.removeProvider(pid, true)).toEqual({ kind: "confirmRequired" });

    expect(await account.confirm({ password: FAKE_ADMIN.password })).toMatchObject({ kind: "ok" });
    const unlinked = await admin.removeLink(pid, lee?.id ?? "");
    expect(
      unlinked.kind === "ok" && unlinked.page.providers[0]?.people.find((p) => p.id === lee?.id),
    ).toMatchObject({ status: "not_linked" });
    expect(await admin.removeLink(pid, lee?.id ?? "")).toMatchObject({ kind: "refused" });
    expect(await admin.addPerson(pid, "", "morgan.diaz@example.test")).toMatchObject({
      kind: "invalid",
      fields: [{ field: "name", code: "required" }],
    });
    const added = await admin.addPerson(pid, "Morgan Diaz", "morgan.diaz@example.test");
    expect(added.kind === "ok" && added.page.providers[0]?.invitations).toMatchObject([
      { name: "Morgan Diaz", email: "morgan.diaz@example.test", createdBy: FAKE_ADMIN.email },
    ]);
    // A form opened before someone else saved is refused, nothing saved.
    expect(
      await admin.changeProvider(pid, { ...base, buttonName: "Company SSO", version: "stale" }),
    ).toMatchObject({ kind: "stale", message: expect.stringContaining("someone else") as string });
    const renamed = await admin.changeProvider(pid, {
      ...base,
      buttonName: "Company SSO",
      version: provider.version,
    });
    expect(renamed).toMatchObject({ kind: "ok" });
    expect(renamed.kind === "ok" && renamed.page.providers[0]?.version).not.toBe(provider.version);
    expect(await admin.changeProvider(pid, { ...base, version: provider.version })).toMatchObject({
      kind: "stale",
    });
    expect(await admin.removeProvider(pid, false)).toEqual({ kind: "linksAtRisk" });
    // Only for exactly the people linked now.
    const linkedNow = (await admin.singleSignOn()).providers[0]?.people
      .filter((p) => p.status === "linked")
      .map((p) => p.id);
    expect(linkedNow?.length).toBeGreaterThan(0);
    expect(await admin.removeProvider(pid, true, [])).toEqual({ kind: "linksAtRisk" });
    expect(await admin.removeProvider(pid, true, [...(linkedNow ?? []), "someone-else"])).toEqual({
      kind: "linksAtRisk",
    });
    expect(await admin.removeProvider(pid, true, linkedNow)).toMatchObject({
      kind: "ok",
      page: { providers: [] },
    });
    for (const e of fake.exchanges)
      expect(JSON.stringify(e.response)).not.toContain("test-only-secret");
    for (const body of fake.sent(`/admin/single-sign-on/providers/${pid}/check`))
      expect(body).not.toHaveProperty("clientSecret");
    expectContract(fake);
  });

  it("setup code replacement: malformed codes do not count, then checks pause", async () => {
    const fake = new FakeServer({ start: "setupRequired" });
    const { setup } = fake;
    await setup.startSession("not a code"); // 401, not counted
    for (let i = 0; i < 5; i++) await setup.startSession("AAAA-AAAA-AAAA");
    await setup.startSession(FAKE_SETUP_CODE); // 429: paused after the replacement
    fake.now += 60;
    await setup.startSession(FAKE_SETUP_CODE);
    expectContract(fake);
    expect(fake.exchanges.map((e) => e.status)).toEqual([401, 401, 401, 401, 401, 401, 429, 200]);
    expect(fake.exchanges[5]?.response).toMatchObject({ code: "setup_code_replaced" });
  });

  it("other wizard shapes match the request schema", () => {
    const s = fullState();
    const shapes: WebSetupState[] = [
      { ...s, mail: { ...s.mail, skipped: true }, mailbox: { ...s.mailbox, on: false } },
      {
        ...s,
        mail: {
          ...s.mail,
          kind: "other",
          imapHost: "imap.example.test",
          smtpHost: "smtp.example.test",
          sieveHost: "imap.example.test",
          davUrl: "https://dav.example.test/",
        },
        mailbox: { ...s.mailbox, hostMode: "other", otherHost: "imap.example.test" },
        sso: { ...s.sso, on: false },
      },
      { ...s, mail: { ...s.mail, apiKey: "" }, local: { ...s.local, on: false } },
      { ...s, mail: { ...s.mail, privateNetwork: true } },
    ];
    const schema = spec.paths["/setup/complete"]?.post?.requestBody?.content["application/json"]
      ?.schema as Schema;
    for (const shape of shapes)
      expect(check(buildCompleteRequest(shape, "system"), schema, "request", true)).toEqual([]);
  });

  it("the private-network statement is in the mail server input, and the wizard sends it", () => {
    const schema = spec.components.schemas.MailServerInput as Schema;
    const endpoint = { host: "10.0.0.5", port: 993, security: "tls" } as const;
    const inputs: MailServerInput[] = [
      { kind: "mailcow", host: "mail.example.test", privateNetwork: true },
      { kind: "other", imap: endpoint, smtp: endpoint, privateNetwork: false },
    ];
    for (const input of inputs) expect(check(input, schema, "input", true)).toEqual([]);
    // Off unless the administrator ticks it on the Mail Server step.
    const s = fullState();
    expect(buildCompleteRequest(s, "system").mailServer).toMatchObject({ privateNetwork: false });
    const ticked = { ...s, mail: { ...s.mail, privateNetwork: true } };
    const request = buildCompleteRequest(ticked, "system");
    expect(request.mailServer).toMatchObject({ privateNetwork: true });
    expect(check(request.mailServer, schema, "input", true)).toEqual([]);
  });

  it("sign-in, throttling, recovery and sign-out: every request and answer matches", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, setup } = fake;
    await setup.getStatus();
    await auth.getSession(); // 401
    await auth.getMethods();
    await auth.logout(); // 401
    for (let i = 0; i < 6; i++) await auth.login("local", FAKE_USER.email, "wrong password");
    await auth.login("local", FAKE_ADMIN.email, FAKE_ADMIN.password);
    await auth.getSession();
    await auth.logout();
    await auth.recover(FAKE_USER.email, FAKE_USER.password); // not an administrator
    await auth.recover(FAKE_ADMIN.email, FAKE_ADMIN.password);
    await setup.startSession(FAKE_SETUP_CODE); // 409
    expectContract(fake);
    expect(fake.exchanges.map((e) => e.status)).toEqual([
      200, 401, 200, 401, 401, 401, 401, 401, 401, 429, 200, 200, 204, 401, 200, 409,
    ]);
  });

  it("search: every request and answer matches", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncAccount("a1");
    const page = await mail.search({ q: "quarterly numb", offset: 0, limit: 100 });
    expect(page).toMatchObject({ total: 1, offset: 0, limit: 100 });
    expect(page.items[0]).toMatchObject({ id: "c2", accountId: "a1", folderId: "f1" });
    expect(
      await mail.search({ q: "welcome", accountId: "a1", folderId: "f1", offset: 0, limit: 1 }),
    ).toMatchObject({ total: 1 });
    expect((await mail.search({ q: "OR NEAR", offset: 0, limit: 10 })).total).toBe(0);
    const refused = (params: Parameters<typeof mail.search>[0]) =>
      mail.search(params).then(
        () => null,
        (e: unknown) => (e instanceof Error ? e.message : String(e)),
      );
    expect(await refused({ q: "a ".repeat(11), offset: 0, limit: 10 })).toBe(
      "Use at most 200 characters and 10 words.",
    );
    expect(await refused({ q: "  ", offset: 0, limit: 10 })).toBe("Enter something to search for.");
    expect(await refused({ q: "x", folderId: "not-mine", offset: 0, limit: 10 })).toMatch(
      /no longer available/,
    );
    fake.failingSearch = true;
    expect(await refused({ q: "x", offset: 0, limit: 10 })).toMatch(/Other searches/);
    expectContract(fake);
    expect(fake.exchanges.slice(-7).map((e) => e.status)).toEqual([
      200, 200, 200, 422, 422, 404, 429,
    ]);
    // The words travel in a JSON body, never in the URL.
    const searches = fake.exchanges.filter((e) => e.path.startsWith("/mail/search"));
    expect(searches).toHaveLength(7);
    for (const e of searches) {
      expect(e.method).toBe("POST");
      expect(e.path).toBe("/mail/search");
    }
    expect(searches[1]?.request).toEqual({
      q: "welcome",
      accountId: "a1",
      folderId: "f1",
      offset: 0,
      limit: 1,
    });
  });

  it("sync settings and status: every request and answer matches", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const before = await mail.syncStatus?.();
    expect(before).toMatchObject({ running: false, lastSyncedAt: null, intervalMinutes: 5 });
    await mail.syncAccount("a1");
    const settings = await mail.syncSettings?.();
    expect(settings).toEqual({
      choice: "every5",
      choices: [
        { choice: "every5", minutes: 5 },
        { choice: "every15", minutes: 15 },
        { choice: "every30", minutes: 30 },
        { choice: "manual", minutes: null },
      ],
      serverMinutes: 5,
    });
    expect((await mail.setSyncSettings?.("every30"))?.choice).toBe("every30");
    const status = await mail.syncStatus?.();
    expect(status?.intervalMinutes).toBe(30);
    expect(status?.nextSyncAt).toBe((status?.lastSyncedAt ?? 0) + 30 * 60);
    await mail.setSyncSettings?.("manual");
    expect(await mail.syncStatus?.()).toMatchObject({ nextSyncAt: null, intervalMinutes: null });
    // A server that syncs every 15 minutes offers nothing more often.
    fake.backgroundSyncMinutes = 15;
    const fewer = await mail.syncSettings?.();
    expect(fewer?.choices.map((c) => c.choice)).toEqual(["every15", "every30", "manual"]);
    await expect(mail.setSyncSettings?.("every5")).rejects.toMatchObject({
      status: 422,
      message: "This server does not sync that often. Choose one of the offered choices.",
    });
    // A server that does not sync by itself still keeps the choice, and says so.
    fake.backgroundSyncMinutes = null;
    expect((await mail.syncSettings?.())?.serverMinutes).toBeNull();
    expect(await mail.syncStatus?.()).toMatchObject({ nextSyncAt: null, intervalMinutes: null });
    expectContract(fake);
  });

  it("contacts: every request and answer matches, in every sync state", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    // Nothing before the first sync.
    const before = await mail.addressBooks?.();
    expect(before?.accounts[0]).toMatchObject({
      accountId: "a1",
      books: [],
      sync: { state: "idle" },
    });
    expect(fake.exchanges.at(-1)?.byItself).toBe(false);
    await mail.addressBooks?.({ byItself: true });
    expect(fake.exchanges.at(-1)?.byItself).toBe(true);
    // A sync that runs for a while, then finishes.
    fake.contacts.runningPolls = 1;
    expect(await mail.syncContacts?.("a1")).toMatchObject({ state: "running", finding: true });
    expect(await mail.contactsSyncStatus?.("a1", { byItself: true })).toMatchObject({
      state: "running",
      booksTotal: 2,
    });
    const done = await mail.contactsSyncStatus?.("a1");
    expect(done).toMatchObject({ state: "finished", outcome: "synced", complete: true });
    expect(done?.contacts).toBeGreaterThan(0);
    fake.contacts.runningPolls = 0;
    // The list, searched and sorted, and one contact.
    const page = await mail.queryContacts?.({ sort: "last_name", limit: 3 });
    expect(page?.items).toHaveLength(3);
    expect(page?.total).toBe(done?.contacts);
    const found = await mail.queryContacts?.({ q: "zoe" });
    expect(found?.items.map((c) => c.name)).toEqual(["Zoë Müller"]);
    const mira = (await mail.queryContacts?.({ q: "mira" }))?.items[0];
    const contact = await mail.contact?.(mira?.id ?? "");
    expect(contact?.card?.photo).toMatch(/^data:image\/png;base64,/);
    expect(contact?.card?.websites).toEqual(["https://okafor.example.test/"]);
    await expect(mail.contact?.("not-mine")).rejects.toMatchObject({ status: 404 });
    await expect(mail.queryContacts?.({ q: "a ".repeat(11) })).rejects.toMatchObject({
      status: 422,
    });
    // Completion: contacts, then Recently Written To (only addresses sent to).
    await mail.send("a1", {
      idempotencyKey: "k-contacts-1",
      to: [
        { address: "mira@okafor.example.test" },
        { name: "Sam Writer", address: "sam@writer.example.test" },
      ],
      cc: [],
      bcc: [],
      subject: "Hello",
      text: "Hi",
      attachments: [],
    });
    const suggested = await mail.completeAddresses?.("mi");
    expect(suggested?.contacts[0]).toMatchObject({
      address: "mira@okafor.example.test",
      label: { kind: "work" },
    });
    expect(suggested?.contacts[0]?.lastSentAt).not.toBeNull();
    const recent = await mail.completeAddresses?.("sam", 5);
    expect(recent).toMatchObject({
      contacts: [],
      recent: [{ address: "sam@writer.example.test", name: "Sam Writer" }],
    });
    expect(await mail.forgetRecent?.("SAM@writer.example.test")).toBe(1);
    expect((await mail.completeAddresses?.("sam"))?.recent).toEqual([]);
    expect(await mail.forgetRecent?.(null)).toBe(1);
    // The sender check: saved names and a look-alike.
    const senders = await mail.checkSenders?.(
      [
        { address: "MIRA@okafor.example.test", name: "M." },
        { address: "mira@lookalike.example.test", name: "mira  OKAFOR" },
        { address: "nobody@example.test" },
      ],
      { byItself: true },
    );
    expect(fake.exchanges.at(-1)?.byItself).toBe(true);
    expect(senders?.[0]?.saved).toMatchObject({ name: "Mira Okafor", bookName: "Personal" });
    expect(senders?.[1]).toMatchObject({ saved: null, nameClash: { name: "Mira Okafor" } });
    expect(senders?.[2]).toMatchObject({ saved: null, nameClash: null });
    // The other outcomes.
    for (const outcome of ["none_found", "sign_in_refused", "unavailable", "failed"] as const) {
      fake.contacts.nextOutcomes.push(outcome);
      expect(await mail.syncContacts?.("a1")).toMatchObject({ state: "finished", outcome });
    }
    await expect(mail.syncContacts?.("not-mine")).rejects.toMatchObject({ status: 404 });
    fake.contacts.throttleNext = 1;
    await expect(mail.syncContacts?.("a1")).rejects.toMatchObject({ status: 429 });
    fake.contacts.forbidden = true;
    await expect(mail.addressBooks?.()).rejects.toMatchObject({ status: 403 });
    expectContract(fake);
  });

  it("contacts round two: saving, deleting, restoring, copying and export match", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncContacts?.("a1");
    const blank = {
      given: "",
      family: "",
      additional: "",
      nickname: "",
      company: "",
      title: "",
      emails: [],
      phones: [],
      addresses: [],
      birthday: null,
      website: "",
      note: "",
    };
    // A new contact, then a change to it, then the checks the server makes.
    const nina = {
      ...blank,
      given: "Nina",
      family: "Park",
      emails: [{ label: { kind: "work" as const }, value: "nina@park.example.test" }],
      phones: [{ label: { kind: "mobile" as const }, value: "+44 20 7946 0000" }],
      birthday: { year: null, month: 2, day: 29 },
    };
    const created = await mail.createContact?.("b1", nina);
    expect(created).toMatchObject({ outcome: "saved", kept: true });
    if (created?.outcome !== "saved") throw new Error("not saved");
    expect(created.contact.editable).toBe(true);
    const base = { ...blank, given: "Nina", family: "Park" };
    const mira = await mail.contact?.("c1");
    expect(mira).toMatchObject({ editable: true, notEditable: null });
    expect(mira?.revision).toBeTruthy();
    const lena = await mail.contact?.("c4");
    expect(lena).toMatchObject({ editable: false, notEditable: "old_version" });
    const ana = await mail.contact?.("c6");
    expect(ana).toMatchObject({ editable: false, notEditable: "read_only_book" });
    const updated = await mail.updateContact?.(
      created.contact.summary.id,
      created.contact.revision ?? "",
      nina,
      { ...nina, title: "Editor" },
    );
    expect(updated?.outcome).toBe("saved");
    await expect(
      mail.createContact?.("b1", { ...blank, emails: [{ label: { kind: "work" }, value: "x" }] }),
    ).rejects.toMatchObject({ status: 422 });
    await expect(mail.createContact?.("b2", { ...blank, given: "Ro" })).rejects.toMatchObject({
      status: 422,
      code: "mail_action_refused",
    });
    await expect(mail.createContact?.("not-mine", { ...blank, given: "X" })).rejects.toMatchObject({
      status: 404,
    });
    // Changed on the server meanwhile: nothing written, the new version returned.
    fake.contacts.changeOnServerNext = true;
    const changed = await mail.updateContact?.("c1", mira?.revision ?? "", base, base);
    expect(changed?.outcome).toBe("changed");
    // Copy To My Contacts, Export, Delete, Recently Deleted and Restore.
    const copied = await mail.copyContact?.("c6", "b1");
    expect(copied?.outcome).toBe("saved");
    const file = await mail.exportContacts?.({ ids: ["c1", "c2"] });
    expect(file).toMatchObject({ kind: "file", count: 2 });
    expect(await mail.exportContacts?.({ bookId: "b2" })).toMatchObject({ count: 2 });
    await expect(mail.deleteContacts?.(["c6"])).rejects.toMatchObject({ status: 422 });
    const deleted = await mail.deleteContacts?.(["c2"]);
    expect(deleted?.[0]).toMatchObject({ id: "c2", outcome: "deleted" });
    const kept = await mail.deletedContacts?.({ byItself: true });
    expect(kept?.[0]).toMatchObject({ name: "Daniel Berg", bookName: "Personal" });
    const restored = await mail.restoreContacts?.([kept?.[0]?.id ?? ""]);
    expect(restored?.[0]).toMatchObject({ outcome: "restored", contactId: "c2" });
    // Round two's fixes: `merged` on `changed`, a `base` that is not the stored card, a save
    // not kept here, the delete outcomes and `exists` without an id.
    expect(changed).toMatchObject({ merged: { title: "Creative Director" } });
    const now = await mail.contact?.("c1");
    const stale = await mail.updateContact?.("c1", now?.revision ?? "", base, base);
    expect(stale).toMatchObject({ outcome: "changed" });
    fake.contacts.notKeptNext = true;
    const notKept = await mail.createContact?.("b1", { ...blank, given: "Not", family: "Kept" });
    expect(notKept).toMatchObject({
      outcome: "saved",
      kept: false,
      contact: { editable: false, notEditable: "not_kept", summary: { id: "" } },
    });
    fake.contacts.copyNotKept.add("c3");
    fake.contacts.noAnswerOnDelete.add("c5");
    const outcomes = await mail.deleteContacts?.(["c3", "c5"]);
    expect(outcomes).toEqual([
      { id: "c3", outcome: "copy_not_kept", deletedId: null },
      { id: "c5", outcome: "unavailable", deletedId: expect.any(String) as string },
    ]);
    const exists = await mail.restoreContacts?.([outcomes?.[1]?.deletedId ?? ""]);
    expect(exists?.[0]).toMatchObject({ outcome: "exists", contactId: null });
    expect(file).toMatchObject({ kind: "file", fileName: "contacts.vcf", skipped: 0 });
    expectContract(fake);
  });

  it("contacts round three: lists shown, opened, suggested and used as recipients match", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    fake.contacts.withLists = true;
    await mail.syncContacts?.("a1");
    // Lists sit among the people; Show picks one or the other.
    const lists = await mail.queryContacts?.({ show: "lists" });
    expect(lists?.items.map((c) => [c.name, c.list, c.members])).toEqual([
      ["Book Club", true, 2],
      ["Design Team", true, 4],
    ]);
    const people = await mail.queryContacts?.({ show: "people" });
    expect(people?.items.every((c) => !c.list && c.members === 0)).toBe(true);
    const all = await mail.queryContacts?.({});
    expect(all?.total).toBe((lists?.total ?? 0) + (people?.total ?? 0));
    // A list's card: changed with Edit List (no fields), its members from its own book.
    const team = await mail.contact?.("l1");
    expect(team).toMatchObject({ editable: true, notEditable: null, fields: null });
    expect(team?.list).toEqual({
      members: [
        {
          contactId: "c1",
          name: "Mira Okafor",
          address: "mira@okafor.example.test",
          key: "c:mira-okafor",
        },
        {
          contactId: "c2",
          name: "Daniel Berg",
          address: "daniel@berg.example.test",
          key: "c:daniel-berg",
        },
        {
          contactId: null,
          name: "",
          address: "studio@okafor.example.test",
          key: "a:studio@okafor.example.test",
        },
      ],
      notFound: 1,
      nested: 0,
      more: 0,
    });
    expect((await mail.contact?.("c1"))?.list).toBeNull();
    // Completion's lists group.
    const suggested = await mail.completeAddresses?.("des");
    expect(suggested?.lists).toEqual([
      { contactId: "l1", name: "Design Team", members: 4, bookName: "Personal" },
    ]);
    // Recipients: every member, each address once; a person's first address.
    const to = await mail.contactRecipients?.(["l1", "l2", "c1"]);
    expect(to).toEqual({
      recipients: [
        { name: "Mira Okafor", address: "mira@okafor.example.test" },
        { name: "Daniel Berg", address: "daniel@berg.example.test" },
        { name: "", address: "studio@okafor.example.test" },
        { name: "Example Accounting", address: "billing@accounting.example.test" },
      ],
      withoutAddress: 0,
      notFound: 1,
      nested: 0,
      more: 0,
      truncated: false,
    });
    await expect(mail.contactRecipients?.([])).rejects.toMatchObject({ status: 422 });
    await expect(mail.contactRecipients?.(["l1", "not-mine"])).rejects.toMatchObject({
      status: 404,
    });
    // A list is never copied as a contact (Copy List does that).
    await expect(mail.copyContact?.("l1", "b1")).rejects.toMatchObject({ status: 422 });
    expect((await mail.queryContacts?.({ show: "lists" }))?.total).toBe(2);
    expectContract(fake);
  });

  it("contacts round four: lists made, changed, undone, copied and deleted match", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    fake.contacts.withLists = true;
    await mail.syncContacts?.("a1");
    // A new list: a contact of the book and a plain address with a name.
    const made = await mail.createList?.("b1", "Crew", [
      { contactId: "c1" },
      { address: "guest@example.test", name: "Guest" },
    ]);
    expect(made).toMatchObject({ outcome: "saved", kept: true, undoId: null });
    if (made?.outcome !== "saved") throw new Error("not saved");
    expect(made.contact.summary).toMatchObject({ name: "Crew", list: true, members: 2 });
    expect(made.contact.editable).toBe(true);
    // Field problems, a read-only book, another person's book.
    await expect(mail.createList?.("b1", " ", [])).rejects.toMatchObject({
      status: 422,
      code: "validation_failed",
    });
    await expect(mail.createList?.("b1", "X", [{ contactId: "c6" }])).rejects.toMatchObject({
      status: 422,
      fields: [{ field: "add.0", code: "other_book" }],
    });
    await expect(mail.createList?.("b2", "X", [])).rejects.toMatchObject({
      status: 422,
      code: "mail_action_refused",
    });
    await expect(mail.createList?.("not-mine", "X", [])).rejects.toMatchObject({ status: 404 });
    // Edit List: rename, add, take out by key; then undo it.
    const crew = made.contact;
    const key = crew.list?.members[0]?.key ?? "";
    const changed = await mail.updateList?.(crew.summary.id, {
      revision: crew.revision ?? "",
      name: "Close Crew",
      add: [{ contactId: "c2" }],
      remove: [key],
    });
    expect(changed).toMatchObject({ outcome: "saved", undoId: expect.any(String) as string });
    if (changed?.outcome !== "saved") throw new Error("not saved");
    expect(changed.contact.summary.name).toBe("Close Crew");
    expect(changed.contact.list?.members.map((m) => m.name)).toEqual(["", "Daniel Berg"]);
    // An old revision: nothing written.
    const stale = await mail.updateList?.(crew.summary.id, {
      revision: crew.revision ?? "",
      name: "Kin",
    });
    expect(stale?.outcome).toBe("changed");
    const undone = await mail.undoListChange?.(changed.undoId ?? "");
    expect(undone).toMatchObject({ outcome: "saved", contact: { summary: { name: "Crew" } } });
    await expect(mail.undoListChange?.(changed.undoId ?? "")).rejects.toMatchObject({
      status: 404,
    });
    // The lists of a contact, with its member key.
    const ofMira = await mail.contactLists?.("c1");
    expect(ofMira?.map((l) => [l.list.name, l.memberKey])).toEqual([
      ["Book Club", "c:mira-okafor"],
      ["Crew", "c:mira-okafor"],
      ["Design Team", "c:mira-okafor"],
    ]);
    // Copy List To My Contacts, then Delete List to Recently Deleted and Restore.
    const copied = await mail.copyList?.("l1", "b1");
    expect(copied).toMatchObject({
      outcome: "saved",
      contact: { summary: { name: "Design Team" } },
    });
    await expect(mail.copyList?.("l1", "b2")).rejects.toMatchObject({ status: 422 });
    const deleted = await mail.deleteContacts?.([crew.summary.id]);
    expect(deleted?.[0]).toMatchObject({ outcome: "deleted" });
    const kept = await mail.deletedContacts?.({ byItself: true });
    expect(kept?.[0]).toMatchObject({ name: "Crew", list: true });
    const restored = await mail.restoreContacts?.([kept?.[0]?.id ?? ""]);
    expect(restored?.[0]).toMatchObject({ outcome: "restored" });
    expectContract(fake);
  });

  it("contacts round five: duplicates found, hidden, merged, finished and undone match", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    fake.contacts.withLists = true;
    fake.contacts.withDuplicates = true;
    await mail.syncContacts?.("a1");
    // The same address (likely) before the same name (possible).
    const found = await mail.contactDuplicates?.("a1", false);
    expect(
      found?.groups.map((g) => [g.reason, g.likely, g.contacts.map((c) => c.contact.id)]),
    ).toEqual([
      ["email", true, ["c1", "d1"]],
      ["name", false, ["c2", "d2"]],
    ]);
    // Not The Same Person, then shown again with the hidden ones.
    expect(await mail.hideDuplicates?.(["c2", "d2"], true)).toBe(1);
    expect((await mail.contactDuplicates?.("a1", false))?.hidden).toBe(1);
    const withHidden = await mail.contactDuplicates?.("a1", true);
    expect(withHidden?.groups.at(-1)).toMatchObject({ hidden: true });
    expect(await mail.hideDuplicates?.(["c2", "d2"], false)).toBe(1);
    await expect(mail.hideDuplicates?.(["c2", "not-mine"], true)).rejects.toMatchObject({
      status: 404,
    });
    // A read-only book: Copy Details Into instead.
    const blocked = await mail.mergePreview?.(["c2", "d2"]);
    expect(blocked).toMatchObject({ blocked: "read_only" });
    await expect(mail.mergePreview?.(["l1", "c1"])).rejects.toMatchObject({ status: 422 });
    // The merge: Mira's note from the other card, then a stale revision changes nothing.
    const preview = await mail.mergePreview?.(["c1", "d1"]);
    expect(preview).toMatchObject({ blocked: null, keepId: "c1" });
    const revisions = (preview?.sides ?? []).map((s) => ({
      contactId: s.contact.summary.id,
      revision: s.contact.revision ?? "",
    }));
    const stale = await mail.mergeContacts?.({
      keepId: "c1",
      otherIds: ["d1"],
      revisions: revisions.map((r) => ({ ...r, revision: "old" })),
    });
    expect(stale?.outcome).toBe("changed");
    fake.contacts.mergeStopNext = true;
    const half = await mail.mergeContacts?.({
      keepId: "c1",
      otherIds: ["d1"],
      revisions,
      choices: { noteId: "d1", companyId: null },
    });
    if (half?.outcome !== "merged") throw new Error("not merged");
    expect(half.finished).toBe(false);
    expect(half.steps.at(-1)).toMatchObject({ kind: "delete", state: "unavailable" });
    // Until it finishes, the kept contact's copy is listed as an unfinished merge (L1).
    const before = await mail.deletedContacts?.({ byItself: true });
    expect(before?.find((d) => d.mergeId === half.mergeId)).toMatchObject({
      mergeKept: true,
      mergeUnfinished: true,
    });
    const done = await mail.finishMerge?.(half.mergeId);
    expect(done).toMatchObject({ outcome: "merged", finished: true });
    const deleted = await mail.deletedContacts?.({ byItself: true });
    expect(deleted?.find((d) => d.mergeId === half.mergeId && d.mergeKept === false)).toBeTruthy();
    expect(deleted?.find((d) => d.mergeId === half.mergeId && d.mergeKept)).toMatchObject({
      mergeUnfinished: false,
    });
    // Undo puts both back as they were.
    const parts = await mail.undoMerge?.(half.mergeId);
    expect(parts?.map((p) => [p.kind, p.state])).toEqual([
      ["delete", "restored"],
      ["save", "restored"],
    ]);
    await expect(mail.undoMerge?.(half.mergeId)).rejects.toMatchObject({ status: 404 });
    await expect(mail.finishMerge?.("not-mine")).rejects.toMatchObject({ status: 404 });
    expectContract(fake);
  });

  it("contacts round three: the fake bounds lists as the engine does", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    fake.contacts.withLists = true;
    await mail.syncContacts?.("a1");
    const owner = FAKE_MAILBOX.email;
    // A list past the 1,000 read, then a person: the person still comes, the list's
    // unread members are `more`, and nothing is `truncated`.
    const big = fake.contacts.addList(
      owner,
      "Everyone",
      Array.from({ length: 1001 }, (_, n) => ({ address: `p${String(n)}@example.test` })),
    );
    const half = fake.contacts.addList(
      owner,
      "Half",
      Array.from({ length: 1200 }, (_, n) =>
        n % 2 === 0 ? { uid: `none-${String(n)}` } : { address: `h${String(n)}@example.test` },
      ),
    );
    const everyone = await mail.contactRecipients?.([big]);
    expect(everyone).toMatchObject({ more: 1, truncated: false });
    expect(everyone?.recipients).toHaveLength(1000);
    const halfThenMira = await mail.contactRecipients?.([half, "c1"]);
    expect(halfThenMira).toMatchObject({ more: 200, notFound: 500, truncated: false });
    expect(halfThenMira?.recipients).toHaveLength(501);
    expect(halfThenMira?.recipients.at(-1)?.address).toBe("mira@okafor.example.test");
    // A list inside a list, and a list naming itself: `nested`, not "not found"; a
    // `mailto:` member who is a contact of the book is that contact.
    const outer = fake.contacts.addList(
      owner,
      "Outer",
      [{ uid: "inner-1" }, { uid: "outer-1" }, { address: "MIRA@okafor.example.test" }],
      "outer-1",
    );
    fake.contacts.addList(owner, "Inner", [{ uid: "mira-okafor" }], "inner-1");
    expect((await mail.contact?.(outer))?.list).toEqual({
      members: [
        {
          contactId: "c1",
          name: "Mira Okafor",
          address: "MIRA@okafor.example.test",
          key: "a:mira@okafor.example.test",
        },
      ],
      notFound: 0,
      nested: 2,
      more: 0,
    });
    // Many lists of members found nowhere: stopped at 5,000 looked at.
    const empty = Array.from({ length: 6 }, (_, l) =>
      fake.contacts.addList(
        owner,
        `Empty ${String(l)}`,
        Array.from({ length: 1000 }, (_, n) => ({ uid: `x${String(n)}` })),
      ),
    );
    expect(await mail.contactRecipients?.(empty)).toMatchObject({
      recipients: [],
      notFound: 5000,
      truncated: true,
    });
    expectContract(fake);
  });

  it("calendar: every request and answer matches, in every sync state", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    // Nothing before the person asks for calendars.
    const before = await mail.calendars?.();
    expect(before).toMatchObject({ found: false });
    expect(before?.accounts[0]).toMatchObject({
      accountId: "a1",
      calendars: [],
      sync: { state: "idle" },
    });
    expect(fake.exchanges.at(-1)?.byItself).toBe(false);
    await mail.calendars?.({ byItself: true });
    expect(fake.exchanges.at(-1)?.byItself).toBe(true);
    // A sync that runs, then finishes.
    fake.calendar.runningPolls = 1;
    expect(await mail.syncCalendars?.("a1")).toMatchObject({ state: "running", finding: true });
    expect(await mail.calendarSyncStatus?.("a1", { byItself: true })).toMatchObject({
      state: "running",
    });
    expect(await mail.calendarSyncStatus?.("a1")).toMatchObject({
      state: "finished",
      outcome: "synced",
      complete: true,
    });
    fake.calendar.runningPolls = 0;
    const after = await mail.calendars?.();
    expect(after?.found).toBe(true);
    const cals = after?.accounts[0]?.calendars ?? [];
    expect(cals.length).toBeGreaterThan(0);
    // Shared (read-only) calendars start hidden.
    expect(cals.filter((c) => c.readOnly && !c.shown).length).toBeGreaterThan(0);
    const hiddenOne = cals.find((c) => !c.shown);
    if (!hiddenOne) throw new Error("a hidden calendar");
    expect(await mail.setCalendarShown?.(hiddenOne.id, true)).toMatchObject({
      id: hiddenOne.id,
      shown: true,
    });
    await expect(mail.setCalendarShown?.("not-mine", true)).rejects.toMatchObject({ status: 404 });
    // A range of events, in a time zone; then one event.
    const from = fake.now - 7 * 86_400;
    const range = await mail.events?.({
      from,
      to: fake.now + 7 * 86_400,
      timeZone: "Europe/Berlin",
    });
    expect(range?.occurrences.length).toBeGreaterThan(0);
    await mail.events?.({ from, to: from + 86_400, timeZone: "UTC" }, { byItself: true });
    expect(fake.exchanges.at(-1)?.byItself).toBe(true);
    const first = range?.occurrences[0];
    if (!first) throw new Error("an occurrence");
    expect(await mail.event?.(first.eventId)).toMatchObject({ id: first.eventId });
    await expect(mail.event?.("not-mine")).rejects.toMatchObject({ status: 404 });
    // Ranges the server refuses.
    await expect(mail.events?.({ from, to: from, timeZone: "UTC" })).rejects.toMatchObject({
      status: 422,
    });
    await expect(
      mail.events?.({ from, to: from + 63 * 86_400, timeZone: "UTC" }),
    ).rejects.toMatchObject({ status: 422 });
    await expect(
      mail.events?.({ from, to: from + 86_400, timeZone: "Not A Zone!" }),
    ).rejects.toMatchObject({ status: 422 });
    // Every outcome a sync can end with.
    for (const outcome of [
      "none_found",
      "sign_in_refused",
      "unavailable",
      "too_large_to_keep",
      "failed",
    ] as const) {
      fake.calendar.nextOutcomes.push(outcome);
      expect(await mail.syncCalendars?.("a1")).toMatchObject({ state: "finished", outcome });
    }
    await expect(mail.syncCalendars?.("not-mine")).rejects.toMatchObject({ status: 404 });
    fake.calendar.throttleNext = 1;
    await expect(mail.syncCalendars?.("a1")).rejects.toMatchObject({ status: 429 });
    fake.calendar.forbidden = true;
    await expect(mail.calendars?.()).rejects.toMatchObject({ status: 403 });
    expectContract(fake);
  });

  it("calendar search: every request and answer matches", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncCalendars?.("a1");
    const found = await mail.searchEvents?.({ q: "stand", timeZone: "Europe/Berlin" });
    expect(found?.timeZone).toBe("Europe/Berlin");
    expect(found?.to).toBe((found?.now ?? 0) + 731 * 86_400);
    const stand = found?.results.filter((r) => r.occurrence.summary === "Daily Stand-Up") ?? [];
    // A repeating event shows once.
    expect(stand.length).toBe(1);
    expect(stand[0]?.matched).toContain("title");
    // With how it repeats.
    expect(stand[0]?.rule?.frequency).toBe("weekly");
    // The words travel in the body, never in the address.
    const last = fake.exchanges.at(-1);
    expect(last?.path).not.toContain("stand");
    // Asked again by itself: passive; aborted: never answered.
    await mail.searchEvents?.({ q: "stand", timeZone: "UTC" }, { byItself: true });
    expect(fake.exchanges.at(-1)?.byItself).toBe(true);
    const stop = new AbortController();
    stop.abort();
    await expect(
      mail.searchEvents?.({ q: "stand", timeZone: "UTC" }, { signal: stop.signal }),
    ).rejects.toMatchObject({ status: 0, code: "aborted" });
    // Cut short with nothing found: `truncated` with no results.
    fake.calendar.searchCap = 0;
    expect(await mail.searchEvents?.({ q: "stand", timeZone: "UTC" })).toMatchObject({
      results: [],
      truncated: true,
    });
    fake.calendar.searchCap = null;
    // Busy: 429 with the delay to wait.
    fake.calendar.failSearch = 429;
    await expect(mail.searchEvents?.({ q: "stand", timeZone: "UTC" })).rejects.toMatchObject({
      status: 429,
      retryAfterSeconds: 1,
    });
    fake.calendar.failSearch = null;
    await mail.searchEvents?.({ q: "stand", timeZone: "UTC", showDeclined: true });
    expect(
      await mail.searchEvents?.({ q: "nothing-like-this-anywhere", timeZone: "UTC" }),
    ).toMatchObject({ results: [], truncated: false });
    await expect(mail.searchEvents?.({ q: "  ", timeZone: "UTC" })).rejects.toMatchObject({
      status: 422,
    });
    await expect(
      mail.searchEvents?.({ q: "x".repeat(201), timeZone: "UTC" }),
    ).rejects.toMatchObject({ status: 422 });
    await expect(
      mail.searchEvents?.({ q: "stand", timeZone: "Not A Zone!" }),
    ).rejects.toMatchObject({ status: 422 });
    expectContract(fake);
  });

  it("busy times (Scheduling Assistant): every request and answer matches", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncCalendars?.("a1");
    await mail.calendarSyncStatus?.("a1");
    const list = await mail.calendars?.();
    const calendarId = list?.accounts[0]?.calendars[0]?.id ?? "";
    const from = fake.now - (fake.now % 86_400);
    const day = { from, to: from + 86_400 };
    fake.calendar.freeBusy.setBusy("lee@example.test", [
      { start: from + 9 * 3600, end: from + 10 * 3600, kind: "busy" },
      { start: from + 11 * 3600, end: from + 12 * 3600, kind: "tentative" },
      { start: from + 13 * 3600, end: from + 14 * 3600, kind: "away" },
    ]);
    const found = await mail.freeBusy?.(calendarId, {
      people: ["lee@example.test", "kim@example.test", "out@elsewhere.test"],
      ...day,
    });
    expect(found?.outcome).toBe("answered");
    expect(found?.people.map((p) => [p.you, p.state])).toEqual([
      [true, "known"],
      [false, "known"],
      [false, "not_known"],
      [false, "outside"],
    ]);
    expect(found?.people[1]?.busy.map((b) => b.kind)).toEqual(["busy", "tentative", "away"]);
    // The addresses travel in the body, never in the address.
    expect(fake.exchanges.at(-1)?.path).not.toContain("lee");
    for (const outcome of ["not_offered", "sign_in_refused", "unavailable"] as const) {
      fake.calendar.freeBusy.outcome = outcome;
      expect((await mail.freeBusy?.(calendarId, { people: [], ...day }))?.outcome).toBe(outcome);
    }
    fake.calendar.freeBusy.outcome = null;
    // Refused: another person's calendar, bad values, too many questions.
    await expect(mail.freeBusy?.("not-mine", { people: [], ...day })).rejects.toMatchObject({
      status: 404,
    });
    await expect(
      mail.freeBusy?.(calendarId, { people: ["not an address"], ...day }),
    ).rejects.toMatchObject({ status: 422 });
    await expect(
      mail.freeBusy?.(calendarId, { people: [], from: day.to, to: day.from }),
    ).rejects.toMatchObject({ status: 422 });
    await expect(
      mail.freeBusy?.(calendarId, { people: [], from, to: from + 15 * 86_400 }),
    ).rejects.toMatchObject({ status: 422 });
    fake.calendar.freeBusy.fail = 429;
    await expect(mail.freeBusy?.(calendarId, { people: [], ...day })).rejects.toMatchObject({
      status: 429,
      retryAfterSeconds: 1,
    });
    fake.calendar.freeBusy.fail = null;
    const stop = new AbortController();
    stop.abort();
    await expect(
      mail.freeBusy?.(calendarId, { people: [], ...day }, { signal: stop.signal }),
    ).rejects.toMatchObject({ status: 0, code: "aborted" });
    expectContract(fake);
  });

  it("calendar: one person never sees another's calendars", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncCalendars?.("a1");
    const mine = (await mail.calendars?.())?.accounts[0]?.calendars ?? [];
    expect(mine.length).toBeGreaterThan(0);
    await auth.logout();
    await auth.login("local", FAKE_ADMIN.email, FAKE_ADMIN.password);
    const theirs = await mail.calendars?.();
    expect(theirs?.found).toBe(false);
    expect(theirs?.accounts.flatMap((a) => a.calendars) ?? []).toEqual([]);
  });

  it("calendar round two: editing, saving, deleting, restoring, settings and reminders match", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncCalendars?.("a1");
    // A plain event: editable, its fields; then a change saved onto its revision.
    const dentist = await mail.eventEditor?.("e7");
    expect(dentist).toMatchObject({ scope: "single", editable: true, calendarId: "k1" });
    const fields = dentist?.fields;
    if (!dentist || !fields) throw new Error("the editor");
    const saved = await mail.updateEvent?.("e7", {
      revision: dentist.revision ?? "",
      base: fields,
      fields: { ...fields, location: "14 Example Street" },
    });
    expect(saved).toMatchObject({ outcome: "saved", eventId: "e7", kept: true });
    // The old revision again: changed elsewhere, nothing written, the version there now.
    const stale = await mail.updateEvent?.("e7", {
      revision: dentist.revision ?? "",
      base: fields,
      fields: { ...fields, summary: "Dentist Again" },
    });
    expect(stale).toMatchObject({ outcome: "changed", current: { eventId: "e7" } });
    expect(fake.calendar.eventOf(FAKE_MAILBOX.email, "e7")?.summary).toBe("Dentist");
    // The server's checks: codes per field.
    await expect(mail.createEvent?.("k1", { ...fields, summary: "" })).rejects.toMatchObject({
      status: 422,
    });
    await expect(
      mail.createEvent?.("k1", { ...fields, summary: "Bad\u0007Bell" }),
    ).rejects.toMatchObject({ status: 422 });
    await expect(
      mail.createEvent?.("k1", { ...fields, endTime: fields.startTime }),
    ).rejects.toMatchObject({ status: 422 });
    // Read-only calendars and meetings are not written; a foreign id is a 404.
    await expect(mail.createEvent?.("k4", { ...fields, summary: "X" })).rejects.toMatchObject({
      status: 422,
    });
    await expect(mail.createEvent?.("not-mine", fields)).rejects.toMatchObject({ status: 404 });
    // (The shared calendar starts hidden; its events are read once it is shown.)
    await mail.setCalendarShown?.("k4", true);
    expect(await mail.eventEditor?.("e12")).toMatchObject({
      editable: false,
      notEditable: "read_only_calendar",
    });
    // Round three: your meeting is editable; someone else's is not ("meeting").
    expect(await mail.eventEditor?.("e5")).toMatchObject({ editable: true });
    expect(await mail.eventEditor?.("e6")).toMatchObject({
      editable: false,
      notEditable: "meeting",
    });
    await expect(mail.eventEditor?.("not-mine")).rejects.toMatchObject({ status: 404 });
    // A new event, then Delete (a copy kept first), Recently Deleted and Put Back.
    const made = await mail.createEvent?.("k1", { ...fields, summary: "Planning Lunch" });
    expect(made).toMatchObject({ outcome: "saved", kept: true });
    const madeId = made?.eventId ?? "";
    const made2 = await mail.eventEditor?.(madeId);
    const gone = await mail.deleteEvent?.(madeId, {
      series: true,
      revision: made2?.revision ?? "",
    });
    expect(gone).toMatchObject({ outcome: "deleted" });
    const deleted = await mail.deletedEvents?.();
    expect(deleted?.[0]).toMatchObject({ summary: "Planning Lunch", calendarId: "k1" });
    const back = await mail.restoreEvents?.([deleted?.[0]?.id ?? ""]);
    expect(back?.[0]).toMatchObject({ outcome: "restored" });
    await expect(mail.restoreEvents?.(["not-mine"])).rejects.toMatchObject({ status: 404 });
    // No copy kept: nothing deleted.
    fake.calendar.noDeletedCopy = true;
    const dentistNow = await mail.eventEditor?.("e7");
    expect(
      await mail.deleteEvent?.("e7", { series: true, revision: dentistNow?.revision ?? "" }),
    ).toMatchObject({ outcome: "copy_not_kept" });
    expect(fake.calendar.eventOf(FAKE_MAILBOX.email, "e7")).toBeDefined();
    fake.calendar.noDeletedCopy = false;
    // A repeating event: one day changed on its own, one day deleted (an EXDATE).
    const from = mondayOf(fake.now) - 7 * 86_400;
    const range = await mail.events?.({ from, to: from + 21 * 86_400, timeZone: "UTC" });
    const swims = range?.occurrences.filter((o) => o.eventId === "e11") ?? [];
    expect(swims.length).toBeGreaterThan(1);
    const n = Number(swims[0]?.key.split("@")[1]);
    const one = await mail.eventEditor?.("e11", n);
    expect(one).toMatchObject({ scope: "occurrence", occurrence: n });
    expect(one?.locked).toContain("repeat");
    if (!one?.fields) throw new Error("the occurrence");
    const moved = await mail.updateEvent?.("e11", {
      occurrence: n,
      revision: one.revision ?? "",
      base: one.fields,
      fields: { ...one.fields, location: "Other Pool" },
    });
    expect(moved?.outcome).toBe("saved");
    const n2 = Number(swims[1]?.key.split("@")[1]);
    const series = await mail.eventEditor?.("e11");
    expect(
      await mail.deleteEvent?.("e11", {
        occurrence: n2,
        series: false,
        revision: series?.revision ?? "",
      }),
    ).toMatchObject({ outcome: "deleted", deletedId: null });
    // Settings → Calendar and the reminders.
    const settings = await mail.calendarSettings?.();
    expect(settings).toMatchObject({ timedReminder: 15, allDayReminder: "none" });
    if (!settings) throw new Error("the settings");
    expect(
      await mail.setCalendarSettings?.({ ...settings, timedReminder: 30, sound: true }),
    ).toMatchObject({ timedReminder: 30, sound: true });
    await expect(
      mail.setCalendarSettings?.({ ...settings, workStart: "25:00" }),
    ).rejects.toMatchObject({ status: 422 });
    const due = await mail.reminders?.(
      { from: fake.now - 86_400, to: fake.now + 6 * 86_400, timeZone: "UTC" },
      { byItself: true },
    );
    expect(Array.isArray(due)).toBe(true);
    await expect(
      mail.reminders?.({ from: fake.now, to: fake.now + 9 * 86_400, timeZone: "UTC" }),
    ).rejects.toMatchObject({ status: 422 });
    const first = due?.[0];
    if (first) {
      await mail.setReminderState?.(first.eventId, first.occurrence, "dismiss");
      await mail.setReminderState?.(first.eventId, first.occurrence, "snooze", fake.now + 300);
    }
    await expect(mail.setReminderState?.("not-mine", 0, "dismiss")).rejects.toMatchObject({
      status: 404,
    });
    expectContract(fake);
  });

  it("calendar: moving and copying to another calendar match", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncCalendars?.("a1");
    // Moved by the server: the safety copy is gone once the move is known (review H1).
    const dentist = await mail.eventEditor?.("e7");
    const moved = await mail.transferEvent?.("e7", {
      calendarId: "k5",
      mode: "move",
      revision: dentist?.revision ?? "",
    });
    expect(moved).toMatchObject({ outcome: "moved", way: "server_move", withoutPeople: false });
    expect(moved?.transfer ?? null).toBeNull();
    expect(await mail.deletedEvents?.()).toEqual([]);
    const movedId = moved?.eventId ?? "";
    expect(await mail.eventEditor?.(movedId)).toMatchObject({ calendarId: "k5" });
    // A server that does not move: copied, checked and removed.
    fake.calendar.refuseMoves = true;
    const again = await mail.eventEditor?.(movedId);
    expect(
      await mail.transferEvent?.(movedId, {
        calendarId: "k1",
        mode: "move",
        revision: again?.revision ?? "",
      }),
    ).toMatchObject({ outcome: "moved", way: "copy_then_remove" });
    // ...and a meeting is then not moved at all.
    const budget = await mail.eventEditor?.("e5");
    await expect(
      mail.transferEvent?.("e5", {
        calendarId: "k5",
        mode: "move",
        revision: budget?.revision ?? "",
      }),
    ).rejects.toMatchObject({ status: 422, code: "mail_action_refused" });
    fake.calendar.refuseMoves = false;
    // Half way: both exist.
    fake.calendar.halfDone = "removal_unanswered";
    expect(
      await mail.transferEvent?.("e5", {
        calendarId: "k5",
        mode: "move",
        revision: budget?.revision ?? "",
      }),
    ).toMatchObject({
      outcome: "half_done",
      transfer: {
        why: "removal_unanswered",
        place: "both",
        originalEventId: "e5",
        canRemove: true,
      },
    });
    fake.calendar.halfDone = null;
    // Listed until resolved; Keep Both forgets it.
    const open = await mail.openTransfers?.();
    expect(open).toHaveLength(1);
    expect(await mail.resolveTransfer?.(open?.[0]?.id ?? "", "keep_both")).toMatchObject({
      outcome: "closed",
    });
    expect(await mail.openTransfers?.()).toEqual([]);
    await expect(mail.resolveTransfer?.("t999", "check")).rejects.toMatchObject({ status: 404 });
    // Changed elsewhere: nothing moved, the version there now.
    expect(
      await mail.transferEvent?.("e5", { calendarId: "k5", mode: "move", revision: '"old"' }),
    ).toMatchObject({ outcome: "changed", current: { eventId: "e5" } });
    // The fields: the same calendar, no revision for a move; read-only calendars.
    await expect(
      mail.transferEvent?.("e5", { calendarId: "k1", mode: "copy" }),
    ).rejects.toMatchObject({ status: 422 });
    await expect(
      mail.transferEvent?.("e5", { calendarId: "k5", mode: "move" }),
    ).rejects.toMatchObject({ status: 422 });
    await expect(
      mail.transferEvent?.("e5", { calendarId: "k3", mode: "copy" }),
    ).rejects.toMatchObject({ status: 422, code: "mail_action_refused" });
    await expect(
      mail.transferEvent?.("e5", { calendarId: "not-mine", mode: "copy" }),
    ).rejects.toMatchObject({ status: 404 });
    // Copy To My Calendar from a read-only calendar: a new event without people.
    await mail.setCalendarShown?.("k4", true);
    const copied = await mail.transferEvent?.("e12", { calendarId: "k1", mode: "copy" });
    expect(copied).toMatchObject({ outcome: "copied" });
    expect(copied?.eventId).not.toBe("e12");
    expect(fake.calendar.eventOf(FAKE_MAILBOX.email, "e12")).toBeDefined();
    // A meeting copied: without people.
    expect(await mail.transferEvent?.("e5", { calendarId: "k5", mode: "copy" })).toMatchObject({
      outcome: "copied",
      withoutPeople: true,
    });
    fake.calendar.failWrites = 502;
    await expect(
      mail.transferEvent?.("e5", { calendarId: "k5", mode: "copy" }),
    ).rejects.toMatchObject({ status: 502 });
    fake.calendar.failWrites = null;
    expectContract(fake);
  });

  it("calendar: This One And All After It (a series split) matches", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncCalendars?.("a1");
    const swim = await mail.eventEditor?.("e11");
    const base = swim?.fields;
    if (!swim || !base) throw new Error("the editor");
    // Four weeks after its first Friday, at 17:30 (frame seconds: the wall-clock time
    // written as if it were UTC, as the server words an occurrence).
    const [y, m, d] = base.startDate.split("-").map(Number);
    const occ = (days: number, minute = 30) =>
      Math.floor(Date.UTC(y ?? 1970, (m ?? 1) - 1, (d ?? 1) + days, 17, minute) / 1000);
    const day = await mail.eventEditor?.("e11", occ(28));
    const later = { ...base, ...(day?.fields ?? {}), repeat: base.repeat, startTime: "18:00" };
    later.endTime = "19:00";
    // Stale, not one of its days, nobody's: nothing changed.
    expect(
      await mail.splitSeries?.("e11", {
        occurrence: occ(28),
        revision: '"old"',
        base,
        fields: later,
      }),
    ).toMatchObject({ outcome: "changed", current: { eventId: "e11" } });
    await expect(
      mail.splitSeries?.("e11", {
        occurrence: occ(28, 31),
        revision: swim.revision ?? "",
        base,
        fields: later,
      }),
    ).rejects.toMatchObject({ status: 422, code: "mail_action_refused" });
    await expect(
      mail.splitSeries?.("not-mine", {
        occurrence: occ(28),
        revision: swim.revision ?? "",
        base,
        fields: later,
      }),
    ).rejects.toMatchObject({ status: 404 });
    // Split: a new series from that day; the original ends before it.
    const split = await mail.splitSeries?.("e11", {
      occurrence: occ(28),
      revision: swim.revision ?? "",
      base,
      fields: later,
    });
    expect(split).toMatchObject({ outcome: "split" });
    expect(split?.eventId).not.toBe("e11");
    const ended = await mail.eventEditor?.("e11");
    expect(ended?.fields?.repeat).toMatchObject({
      kind: "rule",
      until: expect.any(String) as string,
    });
    expect(await mail.eventEditor?.(split?.eventId ?? "")).toMatchObject({
      fields: { startTime: "18:00", repeat: { kind: "rule", frequency: "weekly" } },
    });
    // Half way: listed with the day it was split at; Finish The Split ends the original.
    // (As the engine: the original's end got no answer, read again unchanged.)
    fake.calendar.halfDone = "removal_unanswered";
    const now = await mail.eventEditor?.(split?.eventId ?? "");
    const nb = now?.fields;
    if (!now || !nb) throw new Error("the new series");
    const [y2, m2, d2] = nb.startDate.split("-").map(Number);
    const at = Math.floor(Date.UTC(y2 ?? 1970, (m2 ?? 1) - 1, (d2 ?? 1) + 7, 18, 0) / 1000);
    const half = await mail.splitSeries?.(now.eventId, {
      occurrence: at,
      revision: now.revision ?? "",
      base: nb,
      fields: { ...nb, summary: "Swimming Club" },
    });
    expect(half).toMatchObject({
      outcome: "half_done",
      transfer: { place: "both", splitAt: at, canRemove: true },
    });
    fake.calendar.halfDone = null;
    expect(await mail.resolveTransfer?.(half?.transfer?.id ?? "", "remove_original")).toMatchObject(
      { outcome: "moved" },
    );
    // A series with people invited is never split.
    const meeting = await mail.createEvent?.("k1", {
      ...base,
      summary: "Weekly Sync",
      attendees: ["lee.chen@example.test"],
    });
    const mf = (await mail.eventEditor?.(meeting?.eventId ?? ""))?.fields;
    const mr = (await mail.eventEditor?.(meeting?.eventId ?? ""))?.revision ?? "";
    if (!mf) throw new Error("the meeting");
    await expect(
      mail.splitSeries?.(meeting?.eventId ?? "", {
        occurrence: occ(28),
        revision: mr,
        base: mf,
        fields: mf,
      }),
    ).rejects.toMatchObject({ status: 422, code: "mail_action_refused" });
    expectContract(fake);
  });

  it("calendar round two: another person's ids are a 404, the same as a missing one", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncCalendars?.("a1");
    const fields = (await mail.eventEditor?.("e7"))?.fields;
    if (!fields) throw new Error("the editor");
    await auth.logout();
    await auth.login("local", FAKE_ADMIN.email, FAKE_ADMIN.password);
    const notFound = { status: 404 };
    await expect(mail.eventEditor?.("e7")).rejects.toMatchObject(notFound);
    await expect(mail.createEvent?.("k1", fields)).rejects.toMatchObject(notFound);
    await expect(
      mail.updateEvent?.("e7", { revision: "x", base: fields, fields }),
    ).rejects.toMatchObject(notFound);
    await expect(mail.deleteEvent?.("e7", { series: true, revision: "x" })).rejects.toMatchObject(
      notFound,
    );
    await expect(mail.setReminderState?.("e7", 0, "dismiss")).rejects.toMatchObject(notFound);
    await expect(
      mail.transferEvent?.("e7", { calendarId: "k5", mode: "move", revision: "x" }),
    ).rejects.toMatchObject(notFound);
    expect(await mail.deletedEvents?.()).toEqual([]);
  });

  it("subscribed calendars and calendar files: every request and answer matches", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncCalendars?.("a1");
    // Refused addresses keep nothing.
    for (const address of [
      "http://holidays.example.org/uk.ics",
      "https://10.0.0.1/cal.ics",
      "webcal://169.254.169.254/latest",
      "https://[::1]/cal.ics",
      "https://holidays.example.org:8443/uk.ics",
      "https://user:pass@holidays.example.org/uk.ics",
    ]) {
      const refused = await mail.subscribeCalendar?.("a1", { address });
      expect(refused?.outcome, address).toBe("refused");
      expect(refused?.calendar ?? null).toBeNull();
    }
    await expect(mail.subscribeCalendar?.("a1", { address: "" })).rejects.toBeInstanceOf(
      FieldsError,
    );
    const got = await mail.subscribeCalendar?.("a1", {
      address: "webcal://holidays.example.org/uk.ics",
      name: "UK Holidays",
      refresh: "weekly",
    });
    const cal = got?.calendar;
    if (!cal) throw new Error("subscribed");
    expect(cal.readOnly).toBe(true);
    expect(cal.subscription?.host).toBe("holidays.example.org");
    expect(JSON.stringify(cal)).not.toContain("uk.ics");
    fake.calendar.feedFails = "timed_out";
    const failed = await mail.refreshSubscription?.(cal.id);
    expect(failed?.problem).toBe("timed_out");
    expect(failed?.calendar.subscription?.failingSince).not.toBeNull();
    fake.calendar.feedFails = null;
    expect((await mail.refreshSubscription?.(cal.id))?.problem ?? null).toBeNull();
    expect(
      (await mail.updateSubscription?.(cal.id, { name: "Holidays", refresh: "six_hours" }))
        ?.subscription?.refresh,
    ).toBe("six_hours");
    await mail.calendars?.();
    await mail.removeSubscription?.(cal.id);
    const removed = await mail.removedSubscriptions?.();
    expect(removed?.map((r) => r.id)).toEqual([cal.id]);
    expect((await mail.restoreSubscription?.(cal.id))?.id).toBe(cal.id);
    expect(await mail.removedSubscriptions?.()).toEqual([]);

    // A calendar file: read, previewed for another calendar, imported, forgotten.
    const file = [
      "BEGIN:VCALENDAR",
      "BEGIN:VEVENT",
      "UID:offsite-9",
      "DTSTART:20270309T090000Z",
      "SUMMARY:Offsite",
      "ATTENDEE:mailto:one@example.org",
      "END:VEVENT",
      "BEGIN:VEVENT",
      "UID:yoga-1",
      "DTSTART;VALUE=DATE:20270310",
      "SUMMARY:Yoga",
      "END:VEVENT",
      "END:VCALENDAR",
    ].join("\r\n");
    const preview = await mail.readCalendarFile?.("k1", "C:\\files\\offsite.ics", file);
    if (!preview) throw new Error("read");
    expect(preview.fileName).toBe("offsite.ics");
    expect(preview.events.map((e) => [e.uid, e.state, e.people])).toEqual([
      ["offsite-9", "new", 1],
      ["yoga-1", "new", 0],
    ]);
    expect((await mail.previewImport?.(preview.token, "k5"))?.calendarId).toBe("k5");
    const added = await mail.importEvents?.(preview.token, "k1", ["offsite-9", "yoga-1"]);
    expect(added?.results.map((r) => r.result)).toEqual(["added", "added"]);
    expect(
      (await mail.importEvents?.(preview.token, "k1", ["offsite-9"]))?.results[0]?.result,
    ).toBe("already_there");
    await expect(mail.readCalendarFile?.("k3", "a.ics", file)).rejects.toMatchObject({
      status: 422,
    });
    await expect(mail.readCalendarFile?.("k1", "a.ics", "not a calendar")).rejects.toMatchObject({
      status: 422,
    });
    await mail.forgetImport?.(preview.token);
    await expect(mail.previewImport?.(preview.token, "k1")).rejects.toMatchObject({
      status: 404,
    });
    // Forgetting again is quiet (the window may close twice).
    await mail.forgetImport?.(preview.token);
    // Export As Calendar File: every event, or those between two dates; never a subscription.
    expect(await mail.exportCalendar?.("k1", {})).toMatchObject({
      kind: "file",
      fileName: "Personal Calendar.ics",
    });
    const march = await mail.exportCalendar?.("k1", {
      from: "2027-03-01",
      to: "2027-03-31",
      timeZone: "UTC",
    });
    expect(march?.count).toBe(2);
    expect(march?.kind === "file" && march.ics.includes("SUMMARY:Offsite")).toBe(true);
    await expect(mail.exportCalendar?.(cal.id, {})).rejects.toMatchObject({ status: 422 });
    await expect(
      mail.exportCalendar?.("k1", { from: "2027-03-31", to: "2027-03-01", timeZone: "UTC" }),
    ).rejects.toMatchObject({ status: 422 });
    expectContract(fake);

    // Another person: the same ids are not found.
    await auth.logout();
    await auth.login("local", FAKE_ADMIN.email, FAKE_ADMIN.password);
    const notFound = { status: 404 };
    await expect(mail.refreshSubscription?.(cal.id)).rejects.toMatchObject(notFound);
    await expect(mail.updateSubscription?.(cal.id, { name: "Spy" })).rejects.toMatchObject(
      notFound,
    );
    await expect(mail.removeSubscription?.(cal.id)).rejects.toMatchObject(notFound);
    await expect(mail.restoreSubscription?.(cal.id)).rejects.toMatchObject(notFound);
    await expect(mail.readCalendarFile?.("k1", "a.ics", file)).rejects.toMatchObject(notFound);
    await expect(mail.exportCalendar?.("k1", {})).rejects.toMatchObject(notFound);
    await expect(
      mail.subscribeCalendar?.("a1", { address: "https://x.example.org/a.ics" }),
    ).rejects.toMatchObject(notFound);
    expect(await mail.removedSubscriptions?.()).toEqual([]);
  });

  it("calendar round three: attendees, answers, delete with tell and invitations match", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    fake.calendar.withInvitations = true;
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncAccount("a1");
    await mail.syncCalendars?.("a1");
    // Your meeting is editable, with its attendees (you are never among them).
    const budget = await mail.eventEditor?.("e5");
    expect(budget).toMatchObject({ editable: true });
    expect(budget?.fields?.attendees).toEqual([
      "lee.chen@example.test",
      "priya.shah@example.test",
      "finance@example.test",
    ]);
    const fields = budget?.fields;
    if (!fields) throw new Error("the editor");
    const meeting = { ...fields, summary: "Planning", repeat: { kind: "none" as const } };
    expect(
      await mail.createEvent?.("k1", { ...meeting, attendees: ["ana.silva@example.test"] }),
    ).toMatchObject({ outcome: "saved", kept: true });
    // Attendee problems name the field and the address.
    for (const [attendees, code] of [
      [["not an address"], "invalid_address"],
      [["a@example.test", "A@example.test"], "duplicate"],
      [[FAKE_MAILBOX.email], "own_address"],
    ] as const) {
      const failure: unknown = await mail
        .createEvent?.("k1", { ...meeting, attendees: [...attendees] })
        .catch((e: unknown) => e);
      expect(failure).toBeInstanceOf(FieldsError);
      expect((failure as FieldsError).fields[0]).toMatchObject({ field: "attendees", code });
    }
    // The details say what you are to an event.
    expect(await mail.event?.("e5")).toMatchObject({ role: "organizer", myAnswer: null });
    const call = await mail.event?.("e6");
    expect(call).toMatchObject({ role: "attendee", myAnswer: "tentative", repliesBy: "server" });
    // Answering in the calendar: saved and sent; an old revision is "changed".
    expect(
      await mail.answerEvent?.("e6", {
        answer: "accepted",
        revision: call?.revision ?? "",
        sendReply: true,
      }),
    ).toMatchObject({ outcome: "saved", sent: true, eventId: "e6" });
    expect(fake.calendar.sent.at(-1)).toMatchObject({ kind: "answer", answer: "accepted" });
    expect(
      await mail.answerEvent?.("e6", {
        answer: "declined",
        revision: call?.revision ?? "",
        sendReply: true,
      }),
    ).toMatchObject({ outcome: "changed", sent: false });
    // Your own meeting has nothing to answer: refused with the reason.
    await expect(
      mail.answerEvent?.("e5", { answer: "accepted", revision: '"1"', sendReply: true }),
    ).rejects.toMatchObject({ status: 422 });
    await expect(
      mail.answerEvent?.("not-mine", { answer: "accepted", revision: '"1"', sendReply: true }),
    ).rejects.toMatchObject({ status: 404 });
    // Deleting an invitation with "Tell The Organizer I Decline".
    const demo = await mail.event?.("e15");
    expect(
      await mail.deleteEvent?.("e15", { series: true, revision: demo?.revision ?? "", tell: true }),
    ).toMatchObject({ outcome: "deleted" });
    expect(fake.calendar.sent.at(-1)).toMatchObject({ kind: "decline", eventId: "e15" });
    // Invitations in mail: reading changes nothing and sends nothing.
    const sentBefore = fake.calendar.sent.length;
    const kinds: Record<string, string> = {};
    for (const id of ["m20", "m21", "m22", "m23", "m24", "m25", "m26"]) {
      const inv = await mail.messageInvitation?.(id);
      kinds[id] =
        `${inv?.kind ?? "none"}${inv?.junk ? " junk" : ""}${inv?.senderMatches === false ? " flagged" : ""}`;
    }
    expect(kinds).toEqual({
      m20: "new",
      m21: "current",
      m22: "new",
      m23: "cancel",
      m24: "reply",
      m25: "new junk",
      m26: "new flagged",
    });
    expect(await mail.messageInvitation?.("m1")).toBeNull();
    await expect(mail.messageInvitation?.("not-mine")).rejects.toMatchObject({ status: 404 });
    expect(fake.calendar.sent.length).toBe(sentBefore);
    // From outside: Accept adds it to the chosen calendar and sends the answer.
    const outside = await mail.messageInvitation?.("m20");
    expect(outside).toMatchObject({
      replyBy: "wemailit",
      youAnswerAs: FAKE_MAILBOX.email,
      addressedToYou: false,
      actions: { answer: true, addOnly: true },
    });
    expect(outside?.conflicts.map((c) => c.summary)).toContain("Lunch With Alex");
    // Not your address: answering needs the deliberate Answer As (Meetings D3).
    await expect(
      mail.answerInvitation?.("m20", {
        answer: "accepted",
        sendReply: true,
        comment: "",
        calendarId: outside?.calendars[0]?.id ?? null,
        revision: null,
      }),
    ).rejects.toMatchObject({ status: 422, fields: [{ field: "answerAsSelf" }] });
    const added = await mail.answerInvitation?.("m20", {
      answer: "accepted",
      sendReply: true,
      comment: "See you there.",
      calendarId: outside?.calendars[0]?.id ?? null,
      revision: null,
      answerAsSelf: true,
    });
    expect(added).toMatchObject({ outcome: "saved", sent: true, invitation: { kind: "current" } });
    expect(fake.calendar.sent.at(-1)).toMatchObject({ kind: "answer", comment: "See you there." });
    // Junk and a look-alike sender are refused; nothing is sent.
    for (const id of ["m25", "m26"])
      await expect(
        mail.answerInvitation?.(id, {
          answer: "accepted",
          sendReply: true,
          comment: "",
          calendarId: "k1",
          revision: null,
        }),
      ).rejects.toMatchObject({ status: 422 });
    // Remove From Calendar of a cancellation: nobody is told.
    const cancelled = await mail.messageInvitation?.("m23");
    expect(cancelled?.actions).toEqual({
      answer: false,
      update: false,
      remove: true,
      addOnly: false,
    });
    const sentNow = fake.calendar.sent.length;
    expect(
      await mail.removeInvitation?.("m23", { revision: cancelled?.event?.revision ?? "" }),
    ).toMatchObject({ outcome: "deleted", sent: false });
    expect(fake.calendar.sent.length).toBe(sentNow);
    expectContract(fake);
  });

  it("meetings: Add To My Calendar Only, and Put Back asks before inviting again", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    fake.calendar.withInvitations = true;
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncAccount("a1");
    await mail.syncCalendars?.("a1");
    // D3: an invitation not for your address, added as your own event; nothing sent.
    const added = await mail.addInvitation?.("m20", { calendarId: "k1" });
    expect(added).toMatchObject({ outcome: "saved", added: true, sent: false });
    expect(added?.invitation?.youAnswerAs ?? null).toBeNull();
    await expect(mail.addInvitation?.("m21", { calendarId: "k1" })).rejects.toMatchObject({
      status: 422,
    });
    expect(fake.calendar.sent).toEqual([]);
    // D6: your meeting with people is put back only with Invite Again.
    const budget = await mail.event?.("e5");
    await mail.deleteEvent?.("e5", { series: true, revision: budget?.revision ?? "", tell: false });
    const deleted = await mail.deletedEvents?.();
    expect(deleted?.[0]).toMatchObject({ invited: false });
    expect(deleted?.[0]?.people).toBeGreaterThan(0);
    const ids = [deleted?.[0]?.id ?? ""];
    await expect(mail.restoreEvents?.(ids)).rejects.toMatchObject({
      status: 422,
      fields: [{ field: "inviteAgain" }],
    });
    expect((await mail.restoreEvents?.(ids, true))?.[0]).toMatchObject({ outcome: "restored" });
    expectContract(fake);
  });

  it("calendar round three: an updated invitation is brought in without sending", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    fake.calendar.withInvitations = true;
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncAccount("a1");
    await mail.syncCalendars?.("a1");
    const updated = await mail.messageInvitation?.("m22");
    expect(updated).toMatchObject({
      kind: "update",
      changes: { location: "Room 4", timeChanged: true },
      actions: { answer: false, update: true, remove: false },
    });
    expect(updated).toMatchObject({ senderVerified: true, outdated: false, timesKnown: true });
    const result = await mail.updateInvitation?.("m22", {
      revision: updated?.event?.revision ?? "",
    });
    expect(result).toMatchObject({
      outcome: "saved",
      reply: "not_sent",
      added: false,
      sent: false,
      invitation: { kind: "current", yourAnswer: "needs_action" },
    });
    expect(fake.calendar.eventOf(FAKE_MAILBOX.email, "e15")?.location).toBe("Room 5");
    expect(fake.calendar.sent).toEqual([]);
    // A declined meeting is in the range only when asked for, marked declined.
    const call = await mail.event?.("e6");
    const answered = await mail.answerEvent?.("e6", {
      answer: "declined",
      revision: call?.revision ?? "",
      sendReply: false,
    });
    expect(answered).toMatchObject({ outcome: "saved", reply: "not_sent", sent: false });
    const range = {
      from: (call?.start ?? 0) - 86_400,
      to: (call?.start ?? 0) + 86_400,
      timeZone: "UTC",
    };
    const plain = await mail.events?.(range);
    expect(plain?.occurrences.some((o) => o.eventId === "e6")).toBe(false);
    const all = await mail.events?.({ ...range, showDeclined: true });
    expect(all?.occurrences.find((o) => o.eventId === "e6")?.declined).toBe(true);
    expect((await mail.event?.("e6"))?.declined).toBe(true);
    expectContract(fake);
  });
  it("contacts: one person never sees another's contacts or recents", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncContacts?.("a1");
    fake.contacts.recordSent(FAKE_MAILBOX.email, [{ address: "x@example.test", name: null }]);
    await auth.logout();
    await auth.login("local", FAKE_ADMIN.email, FAKE_ADMIN.password);
    expect(fake.contacts.recentOf(FAKE_ADMIN.email)).toEqual([]);
    expect(fake.contacts.recentOf(FAKE_MAILBOX.email)).toHaveLength(1);
  });

  it("filters: every request and answer matches, in every state", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const loaded = await mail.filters?.("a1");
    expect(loaded).toMatchObject({
      accountId: "a1",
      status: "ready",
      version: "v1",
      editable: true,
      madeElsewhere: null,
      maxRedirects: 4,
      forwardLimit: null,
      scripts: [{ name: "wemailit", active: true }],
    });
    expect(loaded?.rules.map((r) => r.id)).toEqual(["rnews", "rlarge"]);
    // Every condition and action, two forwards over a limit of one.
    fake.filtersMaxRedirects = 1;
    const forward = (id: string, address: string) => ({
      id,
      name: `Forward ${id}`,
      enabled: true,
      match: "all" as const,
      conditions: [{ field: "to_or_cc" as const, op: "is" as const, value: "team@example.test" }],
      actions: [{ action: "forward_to" as const, address }],
      stop: false,
    });
    const rules = [
      ...(loaded?.rules ?? []),
      {
        id: "r-all_1",
        name: "Everything",
        enabled: true,
        match: "all" as const,
        conditions: [
          { field: "from" as const, op: "contains" as const, value: "a" },
          { field: "subject" as const, op: "begins_with" as const, value: "b" },
          { field: "header" as const, header: "X-Tag", op: "matches_pattern" as const, value: "*" },
          { field: "size" as const, op: "smaller_than" as const, amount: 5, unit: "kb" as const },
          { field: "has_attachment" as const },
        ],
        actions: [
          { action: "copy_to" as const, folder: "Archive" },
          { action: "flag" as const },
          { action: "move_to_trash" as const, folder: "Trash" },
        ],
        stop: true,
      },
      forward("f1", "one@example.net"),
      forward("f2", "two@example.net"),
    ];
    const saved = await mail.saveFilters?.("a1", { version: "v1", rules });
    expect(saved).toMatchObject({ outcome: "saved", warnings: false, scriptName: null });
    expect(saved?.filters).toMatchObject({
      version: "v2",
      forwardLimit: { forwardingRules: 2, maxRedirects: 1 },
    });
    // An old version is not saved over; nothing changes.
    expect(await mail.saveFilters?.("a1", { version: "v1", rules: [] })).toMatchObject({
      outcome: "changed_elsewhere",
      filters: null,
    });
    // Each refusal of the mail server is an outcome.
    fake.nextFilterSaves.push(
      "warnings",
      "not_accepted",
      "over_quota",
      "no_space",
      "missing_extensions",
      "name_taken",
      "changed_elsewhere",
    );
    const outcomes = [];
    for (let i = 0; i < 7; i++) {
      const version = (await mail.filters?.("a1"))?.version ?? "";
      outcomes.push(await mail.saveFilters?.("a1", { version, rules }));
    }
    expect(outcomes.map((o) => o?.outcome)).toEqual([
      "saved",
      "not_accepted",
      "not_accepted",
      "no_space",
      "missing_extensions",
      "name_taken",
      "changed_elsewhere",
    ]);
    expect(outcomes[0]?.warnings).toBe(true);
    expect(outcomes[2]?.overQuota).toBe(true);
    expect(outcomes[4]?.missingExtensions).toEqual(["mime", "copy"]);
    expect(outcomes[5]?.scriptName).toBe("wemailit");
    // The rules' problems come back with their paths; nothing is saved.
    const version = (await mail.filters?.("a1"))?.version ?? "";
    await expect(
      mail.saveFilters?.("a1", {
        version,
        rules: [{ ...forward("f1", "not an address"), name: " " }, forward("f1", "x@example.net")],
      }),
    ).rejects.toMatchObject({
      status: 422,
      code: "validation_failed",
      fields: [
        { field: "rules[0].name", code: "empty_name" },
        { field: "rules[0].actions[0]", code: "bad_address" },
        { field: "rules[1].id", code: "duplicate_id" },
      ],
    });
    await expect(mail.saveFilters?.("a1", { version: "v999", rules })).rejects.toMatchObject({
      status: 422,
      fields: [{ field: "version" }],
    });
    fake.nextFilterSaves.push("failed", "timeout", "busy", "throttled", "noStoredPassword");
    await expect(mail.saveFilters?.("a1", { version, rules })).rejects.toMatchObject({
      status: 502,
      code: "filter_service_failed",
      message: "The filter service of the mail server refused the request. Nothing was saved.",
    });
    await expect(mail.saveFilters?.("a1", { version, rules })).rejects.toMatchObject({
      status: 504,
      code: "filter_service_failed",
    });
    await expect(mail.saveFilters?.("a1", { version, rules })).rejects.toMatchObject({
      status: 429,
      code: "mail_busy",
      message: "These rules are being saved already. Wait a moment and try again.",
    });
    await expect(mail.saveFilters?.("a1", { version, rules })).rejects.toMatchObject({
      status: 429,
      code: "rate_limited",
    });
    await expect(mail.saveFilters?.("a1", { version, rules })).rejects.toMatchObject({
      status: 422,
      code: "mail_authentication_failed",
    });
    // Made elsewhere: read-only, with and without its text.
    fake.filtersMaxRedirects = null;
    fake.filterScripts = ["old-rules"];
    fake.filtersMadeElsewhere = {
      scriptName: "sogo",
      reason: "newer_format",
      forwardsMail: true,
      formatVersion: 3,
      text: 'redirect "x@example.net";',
    };
    expect(await mail.filters?.("a1")).toMatchObject({
      editable: false,
      rules: [],
      maxRedirects: null,
      scripts: [
        { name: "sogo", active: true },
        { name: "old-rules", active: false },
      ],
      madeElsewhere: { reason: "newer_format", formatVersion: 3 },
    });
    fake.filtersMadeElsewhere = {
      scriptName: "big",
      reason: "too_large",
      forwardsMail: false,
      formatVersion: null,
      text: null,
    };
    expect((await mail.filters?.("a1"))?.madeElsewhere?.text).toBeNull();
    expect(
      await mail.saveFilters?.("a1", {
        version: (await mail.filters?.("a1"))?.version ?? "",
        rules,
      }),
    ).toMatchObject({ outcome: "read_only" });
    fake.filtersMadeElsewhere = null;
    // No filter service, a refused sign-in, a broken one, and a session without mail.
    fake.filtersStatus = "unavailable";
    expect(await mail.filters?.("a1")).toMatchObject({ status: "unavailable", version: null });
    fake.filtersStatus = "sign_in_refused";
    expect(await mail.filters?.("a1")).toMatchObject({ status: "sign_in_refused" });
    fake.filtersStatus = "ready";
    fake.failingFilters = true;
    await expect(mail.filters?.("a1")).rejects.toMatchObject({
      status: 502,
      code: "filter_service_failed",
      message: "The filter service of the mail server could not be reached securely.",
    });
    fake.failingFilters = false;
    // Busy on a read: not "being saved" words (nothing of the person's is being saved).
    fake.busyFilters = true;
    await expect(mail.filters?.("a1")).rejects.toMatchObject({
      status: 429,
      code: "mail_busy",
      message: "The mail server is busy with these filters. Try again in a moment.",
    });
    fake.busyFilters = false;
    await expect(mail.filters?.("not-mine")).rejects.toMatchObject({ status: 404 });
    fake.filtersForbidden = true;
    await expect(mail.filters?.("a1")).rejects.toMatchObject({ status: 403, code: "forbidden" });
    await expect(mail.saveFilters?.("a1", { version, rules })).rejects.toMatchObject({
      status: 403,
    });
    expectContract(fake);
    // Only the version and the rules travel.
    for (const e of fake.exchanges.filter((x) => x.method === "PUT"))
      expect(Object.keys(e.request as object).sort()).toEqual(["rules", "version"]);
  });

  it("vacation reply: every request and answer matches, in every state, and off keeps the text", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    const loaded = await mail.vacation?.("a1");
    expect(loaded).toMatchObject({
      accountId: "a1",
      status: "ready",
      version: "v1",
      editable: true,
      vacation: null,
      mainAddress: FAKE_MAILBOX.email,
      supported: true,
      dates: true,
      limits: { maxSubjectChars: 150, maxMessageChars: 4000, minDays: 1, maxDays: 30 },
    });
    const reply = {
      enabled: true,
      startDate: "2026-12-01",
      endDate: "2026-12-12",
      subject: 'Away "until" Dec 12',
      message: "I am away.\n.\nBack on the 12th.",
      days: 7,
      addresses: [FAKE_MAILBOX.email],
    };
    const saved = await mail.saveVacation?.("a1", {
      version: "v1",
      timeZone: "Europe/Berlin",
      vacation: reply,
    });
    expect(saved).toMatchObject({ outcome: "saved", warnings: false });
    expect(saved?.vacation).toMatchObject({
      version: "v2",
      vacation: { ...reply, timeZone: "Europe/Berlin" },
    });
    // Off keeps the text.
    const off = await mail.saveVacation?.("a1", {
      version: "v2",
      timeZone: "Europe/Berlin",
      vacation: { ...reply, enabled: false },
    });
    expect(off?.vacation?.vacation).toMatchObject({
      enabled: false,
      subject: reply.subject,
      message: reply.message,
    });
    // The filters and the vacation reply share one version: an old one is not saved over.
    expect(
      await mail.saveVacation?.("a1", { version: "v2", timeZone: null, vacation: reply }),
    ).toMatchObject({ outcome: "changed_elsewhere", vacation: null });
    expect((await mail.filters?.("a1"))?.version).toBe("v3");
    // The limits are checked by the server, with the fields' paths.
    await expect(
      mail.saveVacation?.("a1", {
        version: "v3",
        timeZone: "Europe/Berlin",
        vacation: {
          ...reply,
          subject: "a\tb",
          message: "x".repeat(4001),
          days: 31,
          endDate: "2026-11-30",
        },
      }),
    ).rejects.toMatchObject({
      status: 422,
      code: "validation_failed",
      fields: [
        { field: "vacation.subject", code: "control_character" },
        { field: "vacation.message", code: "too_long" },
        { field: "vacation.days", code: "bad_days" },
        { field: "vacation.endDate", code: "last_before_first" },
      ],
    });
    // A version the server never gave is an old one; only an empty (or overlong) one is a 422.
    expect(
      await mail.saveVacation?.("a1", { version: "v999", timeZone: null, vacation: reply }),
    ).toMatchObject({ outcome: "changed_elsewhere" });
    await expect(
      mail.saveVacation?.("a1", { version: "", timeZone: null, vacation: reply }),
    ).rejects.toMatchObject({
      status: 422,
      fields: [{ field: "version", code: "invalid" }],
    });
    // Without a zone the stored one is kept; with days but none stored, it is asked for.
    const kept = await mail.saveVacation?.("a1", {
      version: (await mail.vacation?.("a1"))?.version ?? "",
      timeZone: null,
      vacation: { ...reply, startDate: "2026-12-02" },
    });
    expect(kept?.vacation?.vacation).toMatchObject({
      startDate: "2026-12-02",
      timeZone: "Europe/Berlin",
      timeZoneKnown: true,
    });
    // A vacation read can fail on its own: its own rate window, a busy or broken service.
    fake.nextVacationReads.push("throttled", "busy", "failed", "timeout");
    await expect(mail.vacation?.("a1")).rejects.toMatchObject({
      status: 429,
      code: "rate_limited",
    });
    await expect(mail.vacation?.("a1")).rejects.toMatchObject({ status: 429, code: "mail_busy" });
    await expect(mail.vacation?.("a1")).rejects.toMatchObject({
      status: 502,
      code: "filter_service_failed",
    });
    await expect(mail.vacation?.("a1")).rejects.toMatchObject({
      status: 504,
      code: "filter_service_failed",
    });
    expect(await mail.vacation?.("a1")).toMatchObject({ status: "ready" });
    // Each refusal of the mail server is an outcome; the others are errors.
    fake.nextVacationSaves.push("not_accepted", "missing_extensions", "name_taken", "warnings");
    const outcomes = [];
    for (let i = 0; i < 4; i++) {
      const version = (await mail.vacation?.("a1"))?.version ?? "";
      outcomes.push(
        await mail.saveVacation?.("a1", { version, timeZone: "Europe/Berlin", vacation: reply }),
      );
    }
    expect(outcomes.map((o) => o?.outcome)).toEqual([
      "not_accepted",
      "missing_extensions",
      "name_taken",
      "saved",
    ]);
    expect(outcomes[1]?.missingExtensions).toEqual(["vacation"]);
    expect(outcomes[3]?.warnings).toBe(true);
    const version = (await mail.vacation?.("a1"))?.version ?? "";
    fake.nextVacationSaves.push("failed", "timeout", "busy", "throttled", "noStoredPassword");
    const save = () =>
      mail.saveVacation?.("a1", { version, timeZone: "Europe/Berlin", vacation: reply });
    await expect(save()).rejects.toMatchObject({ status: 502, code: "filter_service_failed" });
    await expect(save()).rejects.toMatchObject({ status: 504, code: "filter_service_failed" });
    await expect(save()).rejects.toMatchObject({ status: 429, code: "mail_busy" });
    await expect(save()).rejects.toMatchObject({ status: 429, code: "rate_limited" });
    await expect(save()).rejects.toMatchObject({
      status: 422,
      code: "mail_authentication_failed",
    });
    // Without date and relational the days cannot be used.
    fake.vacationDates = false;
    expect(await save()).toMatchObject({
      outcome: "missing_extensions",
      missingExtensions: ["date", "relational"],
    });
    fake.vacationDates = true;
    // A reply in a script made elsewhere: read-only.
    fake.filtersMadeElsewhere = {
      scriptName: "sogo",
      reason: "not_wemailit",
      forwardsMail: false,
      formatVersion: null,
      text: 'vacation :days 3 "Away";',
    };
    fake.vacationFound = {
      readable: true,
      subject: null,
      days: 3,
      addresses: [],
      message: "Away",
      startDate: null,
      endDate: null,
    };
    expect(await mail.vacation?.("a1")).toMatchObject({
      editable: false,
      vacation: null,
      found: { readable: true, days: 3 },
    });
    expect(await save()).toMatchObject({ outcome: "read_only" });
    fake.filtersMadeElsewhere = null;
    fake.vacationFound = null;
    fake.filtersStatus = "unavailable";
    expect(await mail.vacation?.("a1")).toMatchObject({ status: "unavailable", version: null });
    fake.filtersStatus = "sign_in_refused";
    expect(await mail.vacation?.("a1")).toMatchObject({ status: "sign_in_refused" });
    fake.filtersStatus = "ready";
    await expect(mail.vacation?.("not-mine")).rejects.toMatchObject({ status: 404 });
    fake.filtersForbidden = true;
    await expect(mail.vacation?.("a1")).rejects.toMatchObject({ status: 403, code: "forbidden" });
    await expect(save()).rejects.toMatchObject({ status: 403 });
    expectContract(fake);
    // Only the version, the zone and the reply travel.
    for (const e of fake.exchanges.filter((x) => x.method === "PUT"))
      expect(Object.keys(e.request as object).sort()).toEqual(["timeZone", "vacation", "version"]);
  });

  it("apply to mail already here: every request and answer matches, and nothing is deleted", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncAccount("a1");
    const rule = (
      actions: FilterRuleWire["actions"],
      conditions?: FilterRuleWire["conditions"],
    ) => ({
      id: "rx",
      name: "From The Sender",
      enabled: true,
      match: "all" as const,
      conditions: conditions ?? [
        { field: "from" as const, op: "is" as const, value: "sender@example.test" },
      ],
      actions,
      stop: false,
    });
    const apply = mail.applyFilter?.bind(mail);
    if (!apply) throw new Error("no applyFilter");
    const counted = await apply("a1", {
      mode: "count",
      rule: rule([
        { action: "move_to_trash", folder: "Trash" },
        { action: "forward_to", address: "x@elsewhere.example" },
      ]),
    });
    expect(counted).toMatchObject({ outcome: "counted", folderName: "INBOX", changed: 0 });
    expect(counted.matched).toBeGreaterThan(0);
    expect(counted.notApplied).toEqual(["forward_to"]);
    const applied = await apply("a1", {
      mode: "apply",
      rule: rule([{ action: "move_to_trash", folder: "Trash" }]),
    });
    expect(applied).toMatchObject({ outcome: "applied", changed: counted.matched, failed: 0 });
    // Delete is a move to Trash: they are no longer in Inbox, and the rules did not change.
    expect(
      await apply("a1", {
        mode: "count",
        rule: rule([{ action: "move_to_trash", folder: "Trash" }]),
      }),
    ).toMatchObject({ outcome: "counted", matched: 0 });
    expect((await mail.filters?.("a1"))?.version).toBe("v1");
    expect(
      await apply("a1", {
        mode: "count",
        rule: rule(
          [{ action: "flag" }],
          [{ field: "header", header: "List-Id", op: "contains", value: "x" }],
        ),
      }),
    ).toMatchObject({ outcome: "cannot_check", header: "List-Id", changed: 0 });
    expect(
      await apply("a1", {
        mode: "count",
        rule: rule([{ action: "forward_to", address: "x@elsewhere.example" }]),
      }),
    ).toMatchObject({ outcome: "nothing_to_apply" });
    expect(
      await apply("a1", { mode: "count", rule: rule([{ action: "move_to", folder: "Gone" }]) }),
    ).toMatchObject({ outcome: "folder_missing", missingFolder: "Gone" });
    await expect(
      apply("a1", { mode: "count", rule: { ...rule([]), name: "" } }),
    ).rejects.toMatchObject({
      status: 422,
      code: "validation_failed",
    });
    fake.nextFilterApplies.push("throttled", "busy");
    await expect(
      apply("a1", { mode: "count", rule: rule([{ action: "flag" }]) }),
    ).rejects.toMatchObject({
      status: 429,
      code: "rate_limited",
    });
    await expect(
      apply("a1", { mode: "apply", rule: rule([{ action: "flag" }]) }),
    ).rejects.toMatchObject({
      status: 429,
      code: "mail_busy",
    });
    await expect(
      apply("not-mine", { mode: "count", rule: rule([{ action: "flag" }]) }),
    ).rejects.toMatchObject({
      status: 404,
    });
    expectContract(fake);
    // Only the mode and the rule travel.
    for (const e of fake.exchanges.filter((x) => x.path.endsWith("/filters/apply")))
      expect(Object.keys(e.request as object).sort()).toEqual(["mode", "rule"]);
  });

  it("mail actions: every request and answer matches, and nothing is deleted", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    const { auth, mail } = fake;
    await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await mail.syncAccount("a1");
    const read = await mail.setFlags("f1", { conversationIds: ["c1"], seen: true });
    expect(read).toMatchObject({ folderId: "f1", done: 2, failed: 0 });
    // Each message's state before the change, for Undo (wasSeen, wasFlagged).
    const unflagged = await mail.setFlags("f1", { messageIds: ["m3"], flagged: false });
    expect(unflagged).toMatchObject({
      done: 1,
      results: [{ messageId: "m3", outcome: "done", wasSeen: expect.any(Boolean) as boolean }],
    });
    const wasFlagged = unflagged.results[0]?.wasFlagged;
    expect(typeof wasFlagged).toBe("boolean");
    // Undo of that change: back as it was.
    expect(
      (await mail.setFlags("f1", { messageIds: ["m3"], flagged: wasFlagged ?? false })).results[0],
    ).toMatchObject({ wasFlagged: false });
    const trashed = await mail.moveMessages("f1", { conversationIds: ["c2"], target: "trash" });
    expect(trashed).toMatchObject({ folderId: "f1", targetFolderId: "f4", done: 1 });
    expect(trashed.results[0]?.movedToMessageId).toBe("m3-f4");
    // A move reports no earlier flags.
    expect(trashed.results[0]).not.toHaveProperty("wasSeen");
    expect((await mail.conversations("f4", { offset: 0, limit: 10 })).total).toBe(1);
    expect((await mail.folders("a1")).find((f) => f.id === "f1")).toMatchObject({
      totalCount: 2,
      unreadCount: 0,
    });
    const refused = (p: Promise<unknown>) =>
      p.then(
        () => null,
        (e: unknown) => (e instanceof Error ? e.message : String(e)),
      );
    // Trash to Trash is refused: nothing is deleted permanently.
    expect(
      await refused(mail.moveMessages("f4", { messageIds: ["m3-f4"], target: "trash" })),
    ).toMatch(/does not delete mail permanently/);
    // The old id is gone; another folder's message is not in this one.
    expect(await refused(mail.setFlags("f1", { messageIds: ["m3"], seen: true }))).toMatch(
      /no longer here/,
    );
    fake.nextActions.push("refused", "busy");
    expect(
      await refused(mail.moveMessages("f1", { messageIds: ["m1"], target: "archive" })),
    ).toMatch(/read-only/);
    expect(await refused(mail.setFlags("f1", { messageIds: ["m1"], seen: false }))).toMatch(
      /still running/,
    );
    fake.nextActions.push("partial");
    expect(
      await mail.moveMessages("f1", { conversationIds: ["c1"], targetFolderId: "f3" }),
    ).toMatchObject({ done: 1, failed: 1, unknown: 0 });
    fake.nextActions.push("cut");
    const cut = await mail.moveMessages("f1", { conversationIds: ["c1"], target: "trash" });
    expect(cut).toMatchObject({ done: 0, failed: 0, unknown: 1 });
    expect(cut.results.map((r) => r.outcome)).toContain("unknown");
    expectContract(fake);
    expect(fake.exchanges.slice(-6).map((e) => e.status)).toEqual([422, 404, 422, 429, 200, 200]);
    // Undo of Delete: the reported id moved back out of Trash, through the same route.
    const back = await mail.moveMessages("f4", { messageIds: ["m3-f4"], targetFolderId: "f1" });
    expect(back).toMatchObject({ folderId: "f4", targetFolderId: "f1", done: 1 });
    expect(back.results[0]?.movedToMessageId).toEqual(expect.any(String));
    // The old id in Trash is gone now: a second Undo finds nothing.
    expect(
      await refused(mail.moveMessages("f4", { messageIds: ["m3-f4"], targetFolderId: "f1" })),
    ).toMatch(/no longer here/);
    expectContract(fake);
  });

  it("a server with Local Accounts off answers method_disabled", async () => {
    const fake = new FakeServer({
      signIn: { local: false, mailbox: true, mailboxDomains: [], sso: [] },
    });
    await fake.auth.login("local", FAKE_ADMIN.email, FAKE_ADMIN.password);
    await fake.auth.getMethods();
    expectContract(fake);
    expect(fake.exchanges[0]?.status).toBe(403);
  });

  it("passkeys: add, sign in, confirm, rename, remove, review and the second step match", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    const authenticator = new FakeAuthenticator();
    authenticator.install();
    try {
      const { passkeys, account, auth } = fake;
      await auth.getSession();
      const email = FAKE_ADMIN.email;
      expect(await passkeys.list()).toMatchObject({
        keys: [],
        maxKeys: 10,
        addUse: "sign_in",
        addBlocked: null,
        twoStepOn: false,
      });
      // Each key needs its own fresh proof, used up when the registration starts (D29).
      expect(await passkeys.registerBegin("Edge On Windows")).toEqual({ kind: "confirmRequired" });
      expect(await passkeys.registerBegin("")).toMatchObject({ kind: "invalid" });
      await account.confirm({ password: FAKE_ADMIN.password });
      const begun = await passkeys.registerBegin("Edge On Windows");
      if (begun.kind !== "ok") throw new Error(begun.kind);
      expect(await passkeys.registerBegin("Again")).toEqual({ kind: "confirmRequired" });
      const added = await passkeys.registerFinish(await createPasskey(begun.options));
      expect(added).toMatchObject({
        kind: "ok",
        key: { name: "Edge On Windows", label: "passkey", use: "sign_in", state: "usable" },
      });
      if (added.kind !== "ok") throw new Error(added.kind);
      expect(added.recoveryCodes).toHaveLength(10);
      expect(await passkeys.rename(added.key.id, "Work Laptop")).toEqual({ kind: "ok" });
      expect(await passkeys.rename("pk-none", "X")).toEqual({ kind: "notFound" });
      expect(await account.security()).toMatchObject({
        twoStep: { enabled: true, enabledAt: null, recoveryCodesLeft: 10 },
        confirm: { kind: "code", passkeyOffered: true },
      });
      await auth.logout();

      // Signing in with it; a used answer is a challenge that expired, never a refusal.
      const start = await passkeys.signInBegin();
      if (start.kind !== "ok") throw new Error(start.kind);
      expect(start.options.allowCredentials).toEqual([]);
      const assertion = await getPasskey(start.options);
      expect(await passkeys.signInFinish(assertion)).toMatchObject({
        kind: "ok",
        user: { email, secondStep: "passkey" },
      });
      expect(await passkeys.signInFinish(assertion)).toEqual({ kind: "challengeExpired" });
      expect((await account.security()).sessions[0]).toMatchObject({
        current: true,
        passkey: true,
      });

      // Confirm It Is You with a key; then a second key, and removing the first.
      const confirmStart = await passkeys.confirmBegin();
      if (confirmStart.kind !== "ok") throw new Error(confirmStart.kind);
      expect(await passkeys.confirmFinish(await getPasskey(confirmStart.options))).toMatchObject({
        kind: "ok",
      });
      const second = await passkeys.registerBegin("Blue USB Key");
      if (second.kind !== "ok") throw new Error(second.kind);
      authenticator.device = "usb";
      const secondAdded = await passkeys.registerFinish(await createPasskey(second.options));
      expect(secondAdded).toMatchObject({ kind: "ok", recoveryCodes: null });
      expect(await passkeys.remove(added.key.id)).toEqual({ kind: "confirmRequired" });
      await account.confirm({ code: fake.recoveryCodesOf(email)[0] ?? "" });
      expect(await passkeys.remove(added.key.id)).toMatchObject({ kind: "ok", sessionsEnded: 1 });
      // This browser signed in with it, so it was signed out too.
      expect(await auth.getSession()).toBeNull();

      // A removed key gets the uniform refusal.
      authenticator.choose = (all) => all[0];
      const again = await passkeys.signInBegin();
      if (again.kind !== "ok") throw new Error(again.kind);
      expect(await passkeys.signInFinish(await getPasskey(again.options))).toEqual({
        kind: "refused",
      });

      // A security key as the second step after the password, trusting the browser.
      authenticator.choose = null;
      const pending = await auth.login("local", email, FAKE_ADMIN.password);
      expect(pending).toMatchObject({
        kind: "twoStep",
        pending: { stage: "code", securityKeyOffered: true, codeOffered: true, appOffered: false },
      });
      const keyStart = await passkeys.secondStepBegin();
      if (keyStart.kind !== "ok") throw new Error(keyStart.kind);
      expect(keyStart.options.allowCredentials).toHaveLength(1);
      expect(
        await passkeys.secondStepFinish(await getPasskey(keyStart.options), true),
      ).toMatchObject({ kind: "ok", user: { secondStep: "security_key" } });

      // After a password change the keys can be reviewed once, in that session (D28).
      expect(await passkeys.passwordReview([])).toEqual({ kind: "confirmRequired" });
      await auth.changePassword(FAKE_ADMIN.password, "a new long password");
      expect(await passkeys.passwordReview(["pk-none"])).toEqual({ kind: "notFound" });
      expect(await passkeys.passwordReview([])).toEqual({ kind: "ok", kept: 1, removed: 0 });
      expect(await passkeys.passwordReview("all")).toEqual({ kind: "confirmRequired" });

      // Turning two-step verification off removes second-step keys, and passkeys when asked.
      await account.confirm({ code: fake.recoveryCodesOf(email)[0] ?? "" });
      expect(await account.disable(true)).toEqual({ kind: "ok" });
      expect((await passkeys.list()).keys).toEqual([]);
      expectContract(fake);
    } finally {
      authenticator.uninstall();
    }
  });

  it("passkeys: a first key at the set-up stage, no usable key, and refusals match", async () => {
    const fake = new FakeServer({ start: "signedOut", twoStep: { policy: "administrators_only" } });
    const authenticator = new FakeAuthenticator();
    authenticator.install();
    try {
      const { passkeys, auth, twoStep } = fake;
      const email = FAKE_ADMIN.email;
      expect(await auth.login("local", email, FAKE_ADMIN.password)).toMatchObject({
        kind: "twoStep",
        pending: { stage: "set_up", securityKeyOffered: true },
      });
      expect(await passkeys.secondStepBegin()).toEqual({ kind: "wrongStep" });
      expect(await passkeys.setUpBegin("")).toMatchObject({ kind: "invalid" });
      const begun = await passkeys.setUpBegin("YubiKey 5C");
      if (begun.kind !== "ok") throw new Error(begun.kind);
      expect(begun.options.authenticatorSelection.residentKey).toBe("discouraged");
      expect(await passkeys.setUpFinish(await createPasskey(begun.options))).toEqual({
        kind: "ok",
      });
      expect(await twoStep.getPending()).toMatchObject({ stage: "codes", codesReason: "set_up" });
      expect(await twoStep.newRecoveryCodes()).toMatchObject({ kind: "ok" });
      expect(await twoStep.finish()).toMatchObject({
        kind: "ok",
        user: { twoStepEnabled: true, secondStep: "security_key" },
      });
      await auth.logout();

      // Keys off as a second step: only a recovery code passes (No Usable Key).
      fake.passkeyState.secondStep = false;
      expect(await auth.login("local", email, FAKE_ADMIN.password)).toMatchObject({
        pending: { stage: "code", securityKeyOffered: false, codeOffered: true, appOffered: false },
      });
      expect(await passkeys.secondStepBegin()).toEqual({ kind: "unavailable" });
      fake.passkeyState.secondStep = true;
      // A key that is not on the account is refused and counted with wrong codes.
      const start = await passkeys.secondStepBegin();
      if (start.kind !== "ok") throw new Error(start.kind);
      authenticator.add({ id: "c29tZW9uZS1lbHNl", userHandle: "aGFuZGxl", discoverable: true });
      authenticator.choose = (all) => all[all.length - 1];
      const foreign = await getPasskey({ ...start.options, allowCredentials: [] });
      expect(await passkeys.secondStepFinish(foreign, false)).toEqual({ kind: "refused" });
      await twoStep.cancel();

      // Passkey sign-in is off: the button is not offered.
      fake.passkeyState.signIn = false;
      expect(await passkeys.signInBegin()).toEqual({ kind: "unavailable" });
      expectContract(fake);
    } finally {
      authenticator.uninstall();
    }
  });

  it("passkeys: the administrator's settings and a person's keys match", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    const authenticator = new FakeAuthenticator();
    authenticator.install();
    try {
      const { passkeys, account, people } = fake;
      await fake.auth.getSession();
      seedKey(fake, authenticator, FAKE_USER.email, { name: "Pixel 8", synced: true });
      seedKey(fake, authenticator, FAKE_USER.email, {
        name: "Old Phone",
        rpId: "old.example.test",
      });
      expect(await passkeys.adminSettings()).toEqual({
        available: true,
        rpId: "webmail.example.test",
        signIn: true,
        secondStep: true,
        peopleWithKeys: 1,
        keys: 2,
        keysOnlyPeople: 1,
        keysOnlyWithoutCodes: 0,
        oldAddressKeys: 1,
      });
      const off = { signIn: true, secondStep: false };
      expect(await passkeys.saveAdminSettings(off)).toEqual({ kind: "confirmRequired" });
      await account.confirm({ password: FAKE_ADMIN.password });
      expect(await passkeys.saveAdminSettings(off)).toEqual({ kind: "needsAcknowledge" });
      expect(await passkeys.saveAdminSettings({ ...off, acknowledgeKeysOnly: true })).toMatchObject(
        { kind: "ok", admin: { secondStep: false } },
      );
      // Only the switch that changes is sent; the other keeps its stored value.
      expect(await passkeys.saveAdminSettings({ signIn: false })).toMatchObject({
        kind: "ok",
        admin: { signIn: false, secondStep: false },
      });
      expect(await passkeys.saveAdminSettings({ signIn: true })).toMatchObject({
        kind: "ok",
        admin: { signIn: true, secondStep: false },
      });
      const page = await people.people();
      const user = page.people.find((p) => p.email === FAKE_USER.email);
      expect(user).toMatchObject({ passkey: true, twoStepEnabled: true });
      const keys = await passkeys.personKeys(user?.id ?? "");
      expect(keys).toHaveLength(2);
      expect(await passkeys.personKeys("no-such-person")).toBeNull();
      const pixel = keys?.find((k) => k.name === "Pixel 8");
      expect(await passkeys.removeForPerson(user?.id ?? "", pixel?.id ?? "", "")).toMatchObject({
        kind: "invalid",
      });
      expect(await passkeys.removeForPerson(user?.id ?? "", pixel?.id ?? "", "Phone lost")).toEqual(
        { kind: "ok" },
      );
      expect(await passkeys.personKeys(user?.id ?? "")).toContainEqual(
        expect.objectContaining({ name: "Pixel 8", state: "removed", removedReason: "Phone lost" }),
      );
      expectContract(fake);
    } finally {
      authenticator.uninstall();
    }
  });

  it("the checker itself catches drift", () => {
    const schema = spec.paths["/auth/login"]?.post?.requestBody?.content["application/json"]
      ?.schema as Schema;
    expect(check({ email: "a", password: "b" }, schema, "r", true)).toEqual([]);
    expect(
      check({ email: "a", password: "b", method: "mailbox_login" }, schema, "r", true),
    ).toEqual([]);
    expect(check({ email: "a", password: "b", method: "local" }, schema, "r", true)).toEqual([
      'r.method: "local" is not one of ["local_accounts","mailbox_login"]',
    ]);
    expect(check({ email: "a", password: "b", server: "x" }, schema, "r", true)).toEqual([
      "r.server: not in the contract",
    ]);
    expect(check({ email: "a" }, schema, "r", true)).toEqual(["r.password: required"]);
    const error = spec.components.schemas.ApiError as Schema;
    expect(check({ code: "too_many_attempts", message: "x" }, error, "e", true)).toHaveLength(1);
  });
});
