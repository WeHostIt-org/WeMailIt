/**
 * Signatures and templates (design/mockups/signatures-templates.html, D1 to D29): the
 * wire shapes of the server's `/mail/signatures`, `/mail/signature-defaults`,
 * `/mail/signature-settings` and `/mail/templates` routes (and the desktop app's
 * `mail_signature*` and `mail_template*` commands, which answer the same), and the
 * client the Settings pages and the composer use.
 *
 * Kept by WeMailIt: on the WeMailIt server for the web, on this computer for the desktop
 * app (D24, D25); never in browser storage. Every text is cleaned again where it is kept
 * (D12); a picture is checked by its bytes (D5).
 */

import { ApiError, FieldsError, type FieldProblem } from "./types.ts";

/** Formatted or Plain Text Only (D4). */
export type SignatureFormatWire = "rich" | "plain";

/** Wire: `SignatureView` (no picture bytes). */
export interface SignatureWire {
  id: string;
  name: string;
  format: SignatureFormatWire;
  body: string;
  pictureCount: number;
  pictureBytes: number;
  updatedAt: number;
  removedAt: number | null;
  restoreUntil: number | null;
}

/** Wire: `SignaturePictureView`. */
export interface SignaturePictureWire {
  contentId: string;
  contentType: string;
  filename: string;
  size: number;
  contentBase64: string;
}

/** Wire: `SignatureFullView`. */
export interface SignatureFullWire extends SignatureWire {
  pictures: SignaturePictureWire[];
}

/** Wire: `SignatureDefaultsView` (null: No Signature). */
export interface SignatureDefaultsWire {
  accountId: string;
  newMessages: string | null;
  replies: string | null;
}

/** Wire: `SignatureListView`. */
export interface SignatureListWire {
  signatures: SignatureWire[];
  defaults: SignatureDefaultsWire[];
  dashLine: boolean;
  maxSignatures: number;
  maxNameLength: number;
  maxCharacters: number;
  maxPictures: number;
  maxPictureBytes: number;
}

/** Wire: `CleanedView`: what the cleaning removed (D12). */
export interface CleanedWire {
  remotePictures: number;
  other: boolean;
}

/** Wire: `PictureInputView`. */
export interface PictureInputWire {
  contentId: string;
  filename: string;
  contentBase64: string;
}

/** Wire: `SignatureRequest`. */
export interface SignatureRequestWire {
  name: string;
  format: SignatureFormatWire;
  body: string;
  pictures?: PictureInputWire[];
}

/** Wire: `TemplateFileView`. */
export interface TemplateFileWire {
  id: string;
  filename: string;
  contentType: string;
  size: number;
  contentId: string | null;
}

/** Wire: `TemplateView`. */
export interface TemplateWire {
  id: string;
  name: string;
  accountId: string | null;
  subject: string;
  html: string;
  files: TemplateFileWire[];
  updatedAt: number;
  removedAt: number | null;
  restoreUntil: number | null;
}

/** Wire: `TemplateListView`. */
export interface TemplateListWire {
  templates: TemplateWire[];
  fileBytes: number;
  maxTemplates: number;
  maxNameLength: number;
  maxCharacters: number;
  maxFiles: number;
  maxBytes: number;
  maxStorageBytes: number;
}

/** Wire: `TemplateFileInputView`. */
export interface TemplateFileInputWire {
  filename: string;
  contentType?: string;
  contentId?: string;
  contentBase64: string;
}

/** Wire: `TemplateRequest`. */
export interface TemplateRequestWire {
  name: string;
  accountId?: string | null;
  subject?: string;
  html: string;
  keptFiles?: string[];
  files?: TemplateFileInputWire[];
}

/** Wire: `TemplateFileContentView`. */
export interface TemplateFileContentWire {
  filename: string;
  contentType: string;
  contentId: string | null;
  contentBase64: string;
}

/** One operation: the exchange turns it into a route or a desktop command. */
export type SignatureOp =
  | { op: "list" }
  | { op: "get"; id: string }
  | { op: "create"; request: SignatureRequestWire }
  | { op: "save"; id: string; request: SignatureRequestWire }
  | { op: "remove"; id: string }
  | { op: "restore"; id: string }
  | {
      op: "defaults";
      request: { accountId: string; newMessages: string | null; replies: string | null };
    }
  | { op: "settings"; dashLine: boolean }
  | { op: "templates" }
  | { op: "template"; id: string }
  | { op: "templateFile"; id: string; fileId: string }
  | { op: "createTemplate"; request: TemplateRequestWire }
  | { op: "saveTemplate"; id: string; request: TemplateRequestWire }
  | { op: "removeTemplate"; id: string }
  | { op: "restoreTemplate"; id: string };

/** An answer of the exchange (the HTTP status and the parsed JSON body). */
export interface SignatureReply {
  status: number;
  body: unknown;
}

/** The HTTP route of an operation: method and path below `/api/v1`. */
export function signatureRoute(op: SignatureOp): {
  method: "GET" | "POST" | "PUT";
  path: string;
  body?: unknown;
} {
  const e = encodeURIComponent;
  switch (op.op) {
    case "list":
      return { method: "GET", path: "/mail/signatures" };
    case "get":
      return { method: "GET", path: `/mail/signatures/${e(op.id)}` };
    case "create":
      return { method: "POST", path: "/mail/signatures", body: op.request };
    case "save":
      return { method: "PUT", path: `/mail/signatures/${e(op.id)}`, body: op.request };
    case "remove":
      return { method: "POST", path: `/mail/signatures/${e(op.id)}/remove` };
    case "restore":
      return { method: "POST", path: `/mail/signatures/${e(op.id)}/restore` };
    case "defaults":
      return { method: "PUT", path: "/mail/signature-defaults", body: op.request };
    case "settings":
      return {
        method: "PUT",
        path: "/mail/signature-settings",
        body: { dashLine: op.dashLine },
      };
    case "templates":
      return { method: "GET", path: "/mail/templates" };
    case "template":
      return { method: "GET", path: `/mail/templates/${e(op.id)}` };
    case "templateFile":
      return { method: "GET", path: `/mail/templates/${e(op.id)}/files/${e(op.fileId)}` };
    case "createTemplate":
      return { method: "POST", path: "/mail/templates", body: op.request };
    case "saveTemplate":
      return { method: "PUT", path: `/mail/templates/${e(op.id)}`, body: op.request };
    case "removeTemplate":
      return { method: "POST", path: `/mail/templates/${e(op.id)}/remove` };
    case "restoreTemplate":
      return { method: "POST", path: `/mail/templates/${e(op.id)}/restore` };
  }
}

/** A desktop id: a positive whole number, else 0 (answered `404` like an unknown one). */
function num(id: string): number {
  return /^[1-9][0-9]{0,15}$/.test(id) ? Number(id) : 0;
}

/** The desktop command of an operation and its arguments. */
export function signatureCommand(op: SignatureOp): { name: string; args: unknown } {
  switch (op.op) {
    case "list":
      return { name: "mail_signatures", args: {} };
    case "get":
      return { name: "mail_signature", args: { signatureId: num(op.id) } };
    case "create":
      return { name: "mail_signature_create", args: { request: op.request } };
    case "save":
      return {
        name: "mail_signature_save",
        args: { signatureId: num(op.id), request: op.request },
      };
    case "remove":
      return { name: "mail_signature_remove", args: { signatureId: num(op.id) } };
    case "restore":
      return { name: "mail_signature_restore", args: { signatureId: num(op.id) } };
    case "defaults":
      return { name: "mail_signature_defaults", args: { request: op.request } };
    case "settings":
      return { name: "mail_signature_settings", args: { request: { dashLine: op.dashLine } } };
    case "templates":
      return { name: "mail_templates", args: {} };
    case "template":
      return { name: "mail_template", args: { templateId: num(op.id) } };
    case "templateFile":
      return {
        name: "mail_template_file",
        args: { templateId: num(op.id), fileId: num(op.fileId) },
      };
    case "createTemplate":
      return { name: "mail_template_create", args: { request: op.request } };
    case "saveTemplate":
      return {
        name: "mail_template_save",
        args: { templateId: num(op.id), request: op.request },
      };
    case "removeTemplate":
      return { name: "mail_template_remove", args: { templateId: num(op.id) } };
    case "restoreTemplate":
      return { name: "mail_template_restore", args: { templateId: num(op.id) } };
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

function messageOf(body: unknown): string {
  return isObject(body) && typeof body.message === "string" ? body.message : "";
}

function codeOf(body: unknown): string | undefined {
  return isObject(body) && typeof body.code === "string" ? body.code : undefined;
}

/**
 * The client of the Settings pages and the composer: one method per operation, each
 * answering the body or throwing an `ApiError` whose message can be shown as it is (a
 * `FieldsError` for `422`).
 */
export class SignatureStore {
  constructor(
    private readonly exchange: (op: SignatureOp) => Promise<SignatureReply>,
    /** Where they are kept, for the one line the pages show (D24, D25). */
    readonly keptOn: "server" | "computer",
  ) {}

  private async run<T>(op: SignatureOp, what: string, check: (b: unknown) => boolean): Promise<T> {
    let reply: SignatureReply;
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
        "This is no longer on your list. Reload the page to see the list as it is now.",
        404,
        codeOf(reply.body),
      );
    if (reply.status === 413)
      throw new ApiError("This is larger than WeMailIt accepts.", 413, codeOf(reply.body));
    throw new ApiError(message || `${what} failed. Try again.`, reply.status, codeOf(reply.body));
  }

  list(): Promise<SignatureListWire> {
    return this.run(
      { op: "list" },
      "Loading your signatures",
      (b) => isObject(b) && Array.isArray(b.signatures) && Array.isArray(b.defaults),
    );
  }

  get(id: string): Promise<SignatureFullWire> {
    return this.run(
      { op: "get", id },
      "Loading the signature",
      (b) => isObject(b) && Array.isArray(b.pictures),
    );
  }

  create(
    request: SignatureRequestWire,
  ): Promise<{ signature: SignatureFullWire; cleaned: CleanedWire }> {
    return this.run(
      { op: "create", request },
      "Saving the signature",
      (b) => isObject(b) && isObject(b.signature),
    );
  }

  save(
    id: string,
    request: SignatureRequestWire,
  ): Promise<{ signature: SignatureFullWire; cleaned: CleanedWire }> {
    return this.run(
      { op: "save", id, request },
      "Saving the signature",
      (b) => isObject(b) && isObject(b.signature),
    );
  }

  remove(id: string): Promise<{ signature: SignatureWire }> {
    return this.run(
      { op: "remove", id },
      "Removing the signature",
      (b) => isObject(b) && isObject(b.signature),
    );
  }

  restore(id: string): Promise<{ signature: SignatureWire }> {
    return this.run(
      { op: "restore", id },
      "Restoring the signature",
      (b) => isObject(b) && isObject(b.signature),
    );
  }

  setDefaults(
    accountId: string,
    newMessages: string | null,
    replies: string | null,
  ): Promise<SignatureListWire> {
    return this.run(
      { op: "defaults", request: { accountId, newMessages, replies } },
      "Saving the choice",
      (b) => isObject(b) && Array.isArray(b.defaults),
    );
  }

  setDashLine(dashLine: boolean): Promise<{ dashLine: boolean }> {
    return this.run(
      { op: "settings", dashLine },
      "Saving the setting",
      (b) => isObject(b) && typeof b.dashLine === "boolean",
    );
  }

  templates(): Promise<TemplateListWire> {
    return this.run(
      { op: "templates" },
      "Loading your templates",
      (b) => isObject(b) && Array.isArray(b.templates),
    );
  }

  template(id: string): Promise<TemplateWire> {
    return this.run(
      { op: "template", id },
      "Loading the template",
      (b) => isObject(b) && Array.isArray(b.files),
    );
  }

  templateFile(id: string, fileId: string): Promise<TemplateFileContentWire> {
    return this.run(
      { op: "templateFile", id, fileId },
      "Loading the file",
      (b) => isObject(b) && typeof b.contentBase64 === "string",
    );
  }

  createTemplate(
    request: TemplateRequestWire,
  ): Promise<{ template: TemplateWire; cleaned: CleanedWire }> {
    return this.run(
      { op: "createTemplate", request },
      "Saving the template",
      (b) => isObject(b) && isObject(b.template),
    );
  }

  saveTemplate(
    id: string,
    request: TemplateRequestWire,
  ): Promise<{ template: TemplateWire; cleaned: CleanedWire }> {
    return this.run(
      { op: "saveTemplate", id, request },
      "Saving the template",
      (b) => isObject(b) && isObject(b.template),
    );
  }

  removeTemplate(id: string): Promise<{ template: TemplateWire }> {
    return this.run(
      { op: "removeTemplate", id },
      "Removing the template",
      (b) => isObject(b) && isObject(b.template),
    );
  }

  restoreTemplate(id: string): Promise<{ template: TemplateWire }> {
    return this.run(
      { op: "restoreTemplate", id },
      "Restoring the template",
      (b) => isObject(b) && isObject(b.template),
    );
  }
}

/** What the cleaning removed, in one line (D12); null when nothing was. */
export function cleanedNote(c: CleanedWire): string | null {
  const parts: string[] = [];
  if (c.other) parts.push("formatting WeMailIt does not keep (colours, fonts, tables) was removed");
  if (c.remotePictures > 0)
    parts.push(
      `${String(c.remotePictures)} ${c.remotePictures === 1 ? "picture" : "pictures"} from the internet ${c.remotePictures === 1 ? "was" : "were"} left out`,
    );
  if (parts.length === 0) return null;
  const text = parts.join("; ");
  return `${text.charAt(0).toUpperCase()}${text.slice(1)}.`;
}
