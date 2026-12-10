/**
 * The fake server's signatures and templates (`/mail/signatures`, `/mail/signature-defaults`,
 * `/mail/signature-settings`, `/mail/templates`), like the server's
 * (`crates/wemailit-server/src/api/signatures.rs`): each person's own, the limits, the
 * codes and texts, cleaning with the composer's allow-list, and Recently Removed for 30
 * days. Pictures are checked by their first bytes only.
 */

type Answer = { status: number; body?: unknown; headers?: Record<string, string> };

const ok = (body: unknown): Answer => ({ status: 200, body });
const err = (status: number, code: string, message: string, fields?: unknown[]): Answer => ({
  status,
  body: fields ? { code, message, fields } : { code, message },
});
const field = (name: string, code: string, message: string): Answer =>
  err(422, "validation_failed", "Some values need attention.", [{ field: name, code, message }]);
const notFound = (): Answer => err(404, "not_found", "Not found.");
const invalid = (): Answer =>
  err(400, "invalid_body", "The request body is not valid JSON or is missing fields.");

const isObject = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

const KEPT_S = 30 * 86_400;

/** The server's limits (D13, D23). */
export const SIGNATURE_LIMITS = {
  signatures: 50,
  nameChars: 60,
  chars: 10_000,
  pictures: 3,
  pictureBytes: 512 * 1024,
  templates: 200,
  templateNameChars: 80,
  templateChars: 50_000,
  files: 5,
  bytes: 10 * 1024 * 1024,
  storage: 100 * 1024 * 1024,
} as const;

interface FakePicture {
  contentId: string;
  contentType: string;
  filename: string;
  data: string;
  size: number;
}

interface FakeSignature {
  id: string;
  owner: string;
  name: string;
  format: "rich" | "plain";
  body: string;
  pictures: FakePicture[];
  updatedAt: number;
  removedAt: number | null;
}

interface FakeFile {
  id: string;
  filename: string;
  contentType: string;
  contentId: string | null;
  data: string;
  size: number;
}

interface FakeTemplate {
  id: string;
  owner: string;
  name: string;
  accountId: string | null;
  subject: string;
  html: string;
  files: FakeFile[];
  updatedAt: number;
  removedAt: number | null;
}

const ALLOWED = new Set([
  "P",
  "DIV",
  "BR",
  "B",
  "STRONG",
  "I",
  "EM",
  "U",
  "UL",
  "OL",
  "LI",
  "BLOCKQUOTE",
  "A",
  "IMG",
]);
const DROPPED = new Set([
  "SCRIPT",
  "STYLE",
  "TITLE",
  "HEAD",
  "TEMPLATE",
  "IFRAME",
  "OBJECT",
  "SVG",
]);

/** The composer's allow-list, as the server's `clean_html` (an approximation). */
export function fakeClean(
  html: string,
  pictures: ReadonlySet<string>,
): { html: string; remotePictures: number; other: boolean } {
  if (typeof DOMParser === "undefined") return { html: "", remotePictures: 0, other: html !== "" };
  const doc = new DOMParser().parseFromString(html, "text/html");
  let remote = 0;
  let other = false;
  const out = doc.createElement("div");
  const walk = (from: Node, to: Node) => {
    for (const child of [...from.childNodes]) {
      if (child.nodeType === 3) {
        to.appendChild(doc.createTextNode(child.textContent ?? ""));
        continue;
      }
      if (!(child instanceof Element)) continue;
      const tag = child.tagName.toUpperCase();
      if (DROPPED.has(tag)) {
        other = true;
        continue;
      }
      if (!ALLOWED.has(tag)) {
        other = true;
        walk(child, to);
        continue;
      }
      const el = doc.createElement(tag.toLowerCase());
      for (const a of [...child.attributes]) {
        const name = a.name.toLowerCase();
        if (tag === "A" && name === "href" && /^(https?:|mailto:)/i.test(a.value.trim()))
          el.setAttribute("href", a.value.trim());
        else if (tag === "IMG" && name === "src") {
          const cid = a.value.startsWith("cid:") ? a.value.slice(4) : null;
          if (cid !== null && pictures.has(cid)) el.setAttribute("src", a.value);
          else if (/^(https?:)?\/\//i.test(a.value.trim())) remote += 1;
          else other = true;
        } else if (tag === "IMG" && (name === "alt" || name === "width" || name === "class"))
          el.setAttribute(name, a.value);
        else if (tag === "IMG" && name === "style" && a.value === "max-width:100%;height:auto")
          el.setAttribute(name, a.value);
        else other = true;
      }
      if (tag === "IMG" && !el.hasAttribute("src")) continue;
      to.appendChild(el);
      walk(child, el);
    }
  };
  walk(doc.body, out);
  return { html: out.innerHTML, remotePictures: remote, other };
}

function textChars(html: string): number {
  if (typeof DOMParser === "undefined") return html.length;
  return Array.from(new DOMParser().parseFromString(html, "text/html").body.textContent).length;
}

/** The type of a picture by its first bytes; null for anything else (SVG included). */
function pictureType(data: string): string | null {
  let head: string;
  try {
    head = atob(data.slice(0, 16));
  } catch {
    return null;
  }
  if (head.startsWith("\x89PNG")) return "image/png";
  if (head.startsWith("\xff\xd8\xff")) return "image/jpeg";
  if (head.startsWith("GIF8")) return "image/gif";
  if (head.startsWith("RIFF") && head.slice(8, 12) === "WEBP") return "image/webp";
  return null;
}

function bytesOf(data: string): number | null {
  if (!/^[A-Za-z0-9+/]*={0,2}$/.test(data) || data.length % 4 !== 0) return null;
  return (data.length / 4) * 3 - (data.endsWith("==") ? 2 : data.endsWith("=") ? 1 : 0);
}

function nameProblem(name: unknown, max: number): Answer | null {
  if (typeof name !== "string") return invalid();
  const trimmed = name.trim();
  if (trimmed === "") return field("name", "required", "Type a name.");
  if (Array.from(trimmed).length > max)
    return field("name", "too_long", `Use at most ${String(max)} characters.`);
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(trimmed))
    return field("name", "invalid", "A name cannot have line breaks or control characters.");
  return null;
}

export class FakeSignatures {
  private signatures: FakeSignature[] = [];
  private templates: FakeTemplate[] = [];
  /** Per owner: account id → [new messages, replies]. */
  private defaults = new Map<string, Map<string, [string | null, string | null]>>();
  private dashLine = new Map<string, boolean>();
  private next = 1;
  /** Tests: the next write fails with `502`. */
  failNext = false;

  constructor(private readonly clock: () => number) {}

  private get now(): number {
    return this.clock();
  }

  private shown(x: { removedAt: number | null }): boolean {
    return x.removedAt === null || x.removedAt > this.now - KEPT_S;
  }

  private forget(): void {
    this.signatures = this.signatures.filter((s) => this.shown(s));
    this.templates = this.templates.filter((t) => this.shown(t));
  }

  private signatureView(s: FakeSignature) {
    return {
      id: s.id,
      name: s.name,
      format: s.format,
      body: s.body,
      pictureCount: s.pictures.length,
      pictureBytes: s.pictures.reduce((n, p) => n + p.size, 0),
      updatedAt: s.updatedAt,
      removedAt: s.removedAt,
      restoreUntil: s.removedAt === null ? null : s.removedAt + KEPT_S,
    };
  }

  private fullView(s: FakeSignature) {
    return {
      ...this.signatureView(s),
      pictures: s.pictures.map((p) => ({
        contentId: p.contentId,
        contentType: p.contentType,
        filename: p.filename,
        size: p.size,
        contentBase64: p.data,
      })),
    };
  }

  private templateView(t: FakeTemplate) {
    return {
      id: t.id,
      name: t.name,
      accountId: t.accountId,
      subject: t.subject,
      html: t.html,
      files: t.files.map((f) => ({
        id: f.id,
        filename: f.filename,
        contentType: f.contentType,
        size: f.size,
        contentId: f.contentId,
      })),
      updatedAt: t.updatedAt,
      removedAt: t.removedAt,
      restoreUntil: t.removedAt === null ? null : t.removedAt + KEPT_S,
    };
  }

  private listView(owner: string, accounts: string[]) {
    this.forget();
    const own = this.signatures.filter((s) => s.owner === owner);
    const listedIds = new Set(own.filter((s) => s.removedAt === null).map((s) => s.id));
    const listed = own
      .filter((s) => s.removedAt === null)
      .sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()));
    const removed = own
      .filter((s) => s.removedAt !== null)
      .sort((a, b) => (b.removedAt ?? 0) - (a.removedAt ?? 0));
    const defaults = this.defaults.get(owner);
    const pick = (id: string | null | undefined) => (id && listedIds.has(id) ? id : null);
    return {
      signatures: [...listed, ...removed].map((s) => this.signatureView(s)),
      defaults: accounts.map((accountId) => ({
        accountId,
        newMessages: pick(defaults?.get(accountId)?.[0]),
        replies: pick(defaults?.get(accountId)?.[1]),
      })),
      dashLine: this.dashLine.get(owner) ?? true,
      maxSignatures: SIGNATURE_LIMITS.signatures,
      maxNameLength: SIGNATURE_LIMITS.nameChars,
      maxCharacters: SIGNATURE_LIMITS.chars,
      maxPictures: SIGNATURE_LIMITS.pictures,
      maxPictureBytes: SIGNATURE_LIMITS.pictureBytes,
    };
  }

  private templateList(owner: string) {
    this.forget();
    const own = this.templates.filter((t) => t.owner === owner);
    const listed = own
      .filter((t) => t.removedAt === null)
      .sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()));
    const removed = own
      .filter((t) => t.removedAt !== null)
      .sort((a, b) => (b.removedAt ?? 0) - (a.removedAt ?? 0));
    return {
      templates: [...listed, ...removed].map((t) => this.templateView(t)),
      fileBytes: own.reduce((n, t) => n + t.files.reduce((m, f) => m + f.size, 0), 0),
      maxTemplates: SIGNATURE_LIMITS.templates,
      maxNameLength: SIGNATURE_LIMITS.templateNameChars,
      maxCharacters: SIGNATURE_LIMITS.templateChars,
      maxFiles: SIGNATURE_LIMITS.files,
      maxBytes: SIGNATURE_LIMITS.bytes,
      maxStorageBytes: SIGNATURE_LIMITS.storage,
    };
  }

  private failed(): Answer | null {
    if (!this.failNext) return null;
    this.failNext = false;
    return err(502, "mail_server_unavailable", "The WeMailIt server cannot be reached right now.");
  }

  /** One signature write: the checked signature, or the refusal. */
  private signatureInput(
    owner: string,
    body: unknown,
    except: string | null,
  ): Answer | Omit<FakeSignature, "id" | "owner" | "updatedAt" | "removedAt"> {
    if (!isObject(body)) return invalid();
    const keys = ["name", "format", "body", "pictures"];
    if (Object.keys(body).some((k) => !keys.includes(k))) return invalid();
    if (body.format !== "rich" && body.format !== "plain") return invalid();
    if (typeof body.body !== "string") return invalid();
    const bad = nameProblem(body.name, SIGNATURE_LIMITS.nameChars);
    if (bad) return bad;
    const name = (body.name as string).trim();
    const pictures: FakePicture[] = [];
    const input = body.pictures ?? [];
    if (!Array.isArray(input)) return invalid();
    if (input.length > SIGNATURE_LIMITS.pictures)
      return field("pictures", "too_many", "A signature can have at most 3 pictures.");
    let total = 0;
    for (const [i, p] of input.entries()) {
      if (
        !isObject(p) ||
        typeof p.contentId !== "string" ||
        typeof p.filename !== "string" ||
        typeof p.contentBase64 !== "string"
      )
        return invalid();
      const size = bytesOf(p.contentBase64);
      if (size === null)
        return field(`pictures[${String(i)}]`, "invalid", "The file is not valid base64.");
      const type = pictureType(p.contentBase64);
      if (type === null)
        return field(
          `pictures[${String(i)}]`,
          "not_allowed",
          "Only PNG, JPEG, GIF and WebP pictures can be in a signature.",
        );
      total += size;
      pictures.push({
        contentId: p.contentId,
        contentType: type,
        filename: p.filename,
        data: p.contentBase64,
        size,
      });
    }
    if (total > SIGNATURE_LIMITS.pictureBytes)
      return field("pictures", "too_large", "A signature's pictures can be 512 KB together.");
    let text = body.body;
    if (body.format === "rich") {
      const ids = new Set(pictures.map((p) => p.contentId));
      text = fakeClean(body.body, ids).html;
      for (const [i, p] of pictures.entries())
        if (!text.includes(`cid:${p.contentId}`))
          return field(
            `pictures[${String(i)}]`,
            "not_in_text",
            "This picture is not in the signature's text.",
          );
    } else pictures.length = 0;
    const chars = body.format === "rich" ? textChars(text) : Array.from(text).length;
    if (chars > SIGNATURE_LIMITS.chars)
      return field(
        "body",
        "too_long",
        `A signature can have at most 10,000 characters. This one has ${chars.toLocaleString("en")}.`,
      );
    const holder = this.signatures.find(
      (s) =>
        s.owner === owner &&
        s.removedAt === null &&
        s.id !== except &&
        s.name.toLowerCase() === name.toLowerCase(),
    );
    if (holder)
      return field(
        "name",
        "taken",
        `You already have a signature called ${holder.name} (upper and lower case do not count).`,
      );
    return { name, format: body.format, body: text, pictures };
  }

  private templateInput(
    owner: string,
    body: unknown,
    accounts: string[],
    kept: FakeFile[],
    except: string | null,
  ): Answer | Omit<FakeTemplate, "id" | "owner" | "updatedAt" | "removedAt"> {
    if (!isObject(body)) return invalid();
    const keys = ["name", "accountId", "subject", "html", "keptFiles", "files"];
    if (Object.keys(body).some((k) => !keys.includes(k))) return invalid();
    if (typeof body.html !== "string") return invalid();
    const bad = nameProblem(body.name, SIGNATURE_LIMITS.templateNameChars);
    if (bad) return bad;
    const name = (body.name as string).trim();
    const accountId = body.accountId ?? null;
    if (accountId !== null && (typeof accountId !== "string" || !accounts.includes(accountId)))
      return field("accountId", "not_found", "That account was not found.");
    const subject = typeof body.subject === "string" ? body.subject.replace(/[\r\n\t]/g, " ") : "";
    if (Array.from(subject).length > 255)
      return field("subject", "too_long", "A subject can have at most 255 characters.");
    const keptIds = body.keptFiles ?? [];
    if (!Array.isArray(keptIds)) return invalid();
    const files: FakeFile[] = [];
    for (const [i, k] of keptIds.entries()) {
      const f = kept.find((x) => x.id === k);
      if (!f)
        return field(
          `keptFiles[${String(i)}]`,
          "not_found",
          "This file is no longer part of the template.",
        );
      files.push(f);
    }
    const input = body.files ?? [];
    if (!Array.isArray(input)) return invalid();
    for (const [i, f] of input.entries()) {
      if (!isObject(f) || typeof f.filename !== "string" || typeof f.contentBase64 !== "string")
        return invalid();
      const size = bytesOf(f.contentBase64);
      if (size === null)
        return field(`files[${String(i)}]`, "invalid", "The file is not valid base64.");
      const contentId = typeof f.contentId === "string" ? f.contentId : null;
      const declared =
        typeof f.contentType === "string" && /^[a-z0-9.+-]+\/[a-z0-9.+-]+$/i.test(f.contentType)
          ? f.contentType.toLowerCase()
          : "application/octet-stream";
      const type = contentId === null ? declared : pictureType(f.contentBase64);
      if (type === null)
        return field(
          `files[${String(i)}]`,
          "not_allowed",
          "Only PNG, JPEG, GIF and WebP pictures can be in the text.",
        );
      files.push({
        id: String(this.next++),
        filename: f.filename.replace(/[\\/]/g, "_").trim() || "file",
        contentType: type,
        contentId,
        data: f.contentBase64,
        size,
      });
    }
    const attachments = files.filter((f) => f.contentId === null);
    if (attachments.length > SIGNATURE_LIMITS.files)
      return field("files", "too_many", "A template can have at most 5 files.");
    if (files.reduce((n, f) => n + f.size, 0) > SIGNATURE_LIMITS.bytes)
      return field("files", "too_large", "A template's files can be 10 MB together.");
    const ids = new Set(files.flatMap((f) => (f.contentId === null ? [] : [f.contentId])));
    const cleaned = fakeClean(body.html, ids);
    if (textChars(cleaned.html) > SIGNATURE_LIMITS.templateChars)
      return field("html", "too_long", "A template can have at most 50,000 characters.");
    const holder = this.templates.find(
      (t) =>
        t.owner === owner &&
        t.removedAt === null &&
        t.id !== except &&
        t.name.toLowerCase() === name.toLowerCase(),
    );
    if (holder)
      return field(
        "name",
        "taken",
        `You already have a template called ${holder.name} (upper and lower case do not count).`,
      );
    return { name, accountId, subject, html: cleaned.html, files };
  }

  /** The routes; null when the path is none of them. */
  route(
    method: string,
    parts: string[],
    body: unknown,
    owner: string,
    accounts: string[],
  ): Answer | null {
    const head = parts[0];
    if (head === "signature-defaults" && parts.length === 1 && method === "PUT")
      return this.setDefaults(owner, accounts, body);
    if (head === "signature-settings" && parts.length === 1 && method === "PUT") {
      if (!isObject(body) || typeof body.dashLine !== "boolean") return invalid();
      this.dashLine.set(owner, body.dashLine);
      return ok({ dashLine: body.dashLine });
    }
    if (head === "signatures") return this.signatureRoute(method, parts, body, owner, accounts);
    if (head === "templates") return this.templateRoute(method, parts, body, owner, accounts);
    return null;
  }

  private cleanedOf(kind: "rich" | "plain", raw: unknown, ids: Set<string>) {
    if (kind === "plain" || typeof raw !== "string") return { remotePictures: 0, other: false };
    const c = fakeClean(raw, ids);
    return { remotePictures: c.remotePictures, other: c.other };
  }

  private signatureRoute(
    method: string,
    parts: string[],
    body: unknown,
    owner: string,
    accounts: string[],
  ): Answer {
    this.forget();
    const own = (id: string | undefined) =>
      this.signatures.find((s) => s.owner === owner && s.id === id);
    if (parts.length === 1 && method === "GET") return ok(this.listView(owner, accounts));
    if (parts.length === 1 && method === "POST") {
      const input = this.signatureInput(owner, body, null);
      if ("status" in input) return input;
      const failed = this.failed();
      if (failed) return failed;
      const mine = this.signatures.filter((s) => s.owner === owner);
      if (mine.filter((s) => s.removedAt === null).length >= SIGNATURE_LIMITS.signatures)
        return field(
          "name",
          "too_many",
          "You have 50 signatures, the most there can be. Remove one first.",
        );
      const s: FakeSignature = {
        ...input,
        id: String(this.next++),
        owner,
        updatedAt: this.now,
        removedAt: null,
      };
      this.signatures.push(s);
      const raw = isObject(body) ? body.body : "";
      return ok({
        signature: this.fullView(s),
        cleaned: this.cleanedOf(s.format, raw, new Set(s.pictures.map((p) => p.contentId))),
      });
    }
    const s = own(parts[1] ? decodeURIComponent(parts[1]) : undefined);
    if (!s) return notFound();
    if (parts.length === 2 && method === "GET") return ok(this.fullView(s));
    if (parts.length === 2 && method === "PUT") {
      if (s.removedAt !== null) return notFound();
      const input = this.signatureInput(owner, body, s.id);
      if ("status" in input) return input;
      const failed = this.failed();
      if (failed) return failed;
      Object.assign(s, input, { updatedAt: this.now });
      const raw = isObject(body) ? body.body : "";
      return ok({
        signature: this.fullView(s),
        cleaned: this.cleanedOf(s.format, raw, new Set(s.pictures.map((p) => p.contentId))),
      });
    }
    if (parts.length === 3 && method === "POST" && parts[2] === "remove") {
      if (s.removedAt !== null) return notFound();
      const failed = this.failed();
      if (failed) return failed;
      s.removedAt = this.now;
      return ok({ signature: this.signatureView(s) });
    }
    if (parts.length === 3 && method === "POST" && parts[2] === "restore") {
      if (s.removedAt === null) return ok({ signature: this.signatureView(s) });
      const holder = this.signatures.find(
        (x) =>
          x.owner === owner &&
          x.removedAt === null &&
          x.name.toLowerCase() === s.name.toLowerCase(),
      );
      if (holder)
        return field(
          "name",
          "taken",
          `You already have a signature called ${holder.name} (upper and lower case do not count).`,
        );
      s.removedAt = null;
      return ok({ signature: this.signatureView(s) });
    }
    return notFound();
  }

  private setDefaults(owner: string, accounts: string[], body: unknown): Answer {
    if (!isObject(body) || typeof body.accountId !== "string") return invalid();
    if (Object.keys(body).some((k) => !["accountId", "newMessages", "replies"].includes(k)))
      return invalid();
    if (!accounts.includes(body.accountId))
      return field("accountId", "not_found", "That account was not found.");
    const listed = (v: unknown) =>
      v === null ||
      v === undefined ||
      (typeof v === "string" &&
        this.signatures.some((s) => s.owner === owner && s.id === v && s.removedAt === null));
    if (!listed(body.newMessages) || !listed(body.replies))
      return field("newMessages", "not_found", "That signature was not found.");
    const failed = this.failed();
    if (failed) return failed;
    const map = this.defaults.get(owner) ?? new Map<string, [string | null, string | null]>();
    map.set(body.accountId, [
      (body.newMessages as string | null | undefined) ?? null,
      (body.replies as string | null | undefined) ?? null,
    ]);
    this.defaults.set(owner, map);
    return ok(this.listView(owner, accounts));
  }

  private templateRoute(
    method: string,
    parts: string[],
    body: unknown,
    owner: string,
    accounts: string[],
  ): Answer {
    this.forget();
    const used = () =>
      this.templates
        .filter((t) => t.owner === owner)
        .reduce((n, t) => n + t.files.reduce((m, f) => m + f.size, 0), 0);
    if (parts.length === 1 && method === "GET") return ok(this.templateList(owner));
    if (parts.length === 1 && method === "POST") {
      const input = this.templateInput(owner, body, accounts, [], null);
      if ("status" in input) return input;
      const failed = this.failed();
      if (failed) return failed;
      if (
        this.templates.filter((t) => t.owner === owner && t.removedAt === null).length >=
        SIGNATURE_LIMITS.templates
      )
        return field(
          "name",
          "too_many",
          "You have 200 templates, the most there can be. Remove one first.",
        );
      const adding = input.files.reduce((n, f) => n + f.size, 0);
      if (used() + adding > SIGNATURE_LIMITS.storage)
        return field(
          "files",
          "storage_full",
          "Your templates' files can take 100 MB together. Remove a file or a template first.",
        );
      const t: FakeTemplate = {
        ...input,
        id: String(this.next++),
        owner,
        updatedAt: this.now,
        removedAt: null,
      };
      this.templates.push(t);
      return ok({ template: this.templateView(t), cleaned: { remotePictures: 0, other: false } });
    }
    const t = this.templates.find(
      (x) => x.owner === owner && x.id === (parts[1] ? decodeURIComponent(parts[1]) : ""),
    );
    if (!t) return notFound();
    if (parts.length === 2 && method === "GET") return ok(this.templateView(t));
    if (parts.length === 4 && method === "GET" && parts[2] === "files") {
      const f = t.files.find((x) => x.id === decodeURIComponent(parts[3] ?? ""));
      if (!f) return notFound();
      return ok({
        filename: f.filename,
        contentType: f.contentType,
        contentId: f.contentId,
        contentBase64: f.data,
      });
    }
    if (parts.length === 2 && method === "PUT") {
      if (t.removedAt !== null) return notFound();
      const input = this.templateInput(owner, body, accounts, t.files, t.id);
      if ("status" in input) return input;
      const failed = this.failed();
      if (failed) return failed;
      Object.assign(t, input, { updatedAt: this.now });
      return ok({ template: this.templateView(t), cleaned: { remotePictures: 0, other: false } });
    }
    if (parts.length === 3 && method === "POST" && parts[2] === "remove") {
      if (t.removedAt !== null) return notFound();
      t.removedAt = this.now;
      return ok({ template: this.templateView(t) });
    }
    if (parts.length === 3 && method === "POST" && parts[2] === "restore") {
      t.removedAt = null;
      return ok({ template: this.templateView(t) });
    }
    return notFound();
  }
}
