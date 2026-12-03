// What a save and a send carry of the pictures in the text (pictures-in-mail.html, decisions
// 13, 17 and 18): uploaded once, then kept from the saved copy by index.

import { describe, expect, it } from "vitest";

import type { OpenedDraftWire } from "../api/types.ts";
import type { Account, Attachment, Message, MessageBody } from "../mail/model.ts";
import { type Draft, emptyDraft, NEW_DRAFT, NO_SERVER } from "./composeState.ts";
import {
  forwardedIds,
  forwardIncluded,
  missingPicturesText,
  openedDraft,
  picturePlan,
  PicturesMissingError,
  savePlan,
  sentDraft,
  splitSaved,
  toggleForward,
} from "./draftRequest.ts";
import { pictureNamed } from "./draftSaver.ts";
import type { Block } from "./editorModel.ts";
import type { DraftPicture } from "./inlinePictures.ts";

const account: Account = {
  id: "a1",
  name: "Ada Lovelace",
  address: "ada@mail.example.org",
  serverKind: "imap",
  color: 1,
};

const A = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa@wemailit";
const B = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb@wemailit";

function picture(id: string, change: Partial<DraftPicture> = {}): DraftPicture {
  return {
    id,
    name: "harbour.png",
    type: "image/png",
    blob: new Blob([new Uint8Array([1, 2, 3, 4])], { type: "image/png" }),
    url: "data:image/png;base64,AQIDBA==",
    size: 4,
    width: 300,
    height: 200,
    keepDetails: false,
    ...change,
  };
}

const text = (...ids: string[]): Block[] => [
  { kind: "paragraph", content: [{ text: "The harbour:" }] },
  ...ids.map((id): Block => ({ kind: "picture", id, alt: "Harbour", size: "large" })),
];

function draft(change: Partial<Draft> = {}): Draft {
  return {
    ...emptyDraft(NEW_DRAFT, "a1"),
    subject: "Harbour",
    body: text(A),
    pictures: [picture(A)],
    ...change,
  };
}

describe("the pictures a save carries", () => {
  it("uploads a new picture once, with its Content-ID, and counts its bytes", async () => {
    const plan = await savePlan(draft(), account, new Date(0));
    expect(plan.request.pictures).toEqual([
      { contentId: A, filename: "harbour.png", contentBase64: "AQIDBA==" },
    ]);
    expect(plan.request).not.toHaveProperty("keptPictures");
    expect(plan.pictureIds).toEqual([A]);
    expect(plan.request.html).toContain(`src="cid:${A}"`);
    // Never wider than the picture itself: Large on a 300-pixel picture is 300.
    expect(plan.request.html).toContain('width="300"');
    expect(plan.bytes).toBeGreaterThanOrEqual(4);
  });

  it("keeps a picture of the saved copy by its index, and asks to keep details only when chosen", () => {
    const saved = draft({
      body: text(A, B),
      pictures: [picture(A), picture(B, { keepDetails: true })],
      server: { ...NO_SERVER, savedCopyId: "m-1", pictures: [{ id: A, index: 0 }] },
    });
    const plan = picturePlan(saved, saved.body);
    expect(plan.kept).toEqual([{ index: 0 }]);
    expect(plan.upload.map((p) => p.id)).toEqual([B]);
    expect(plan.ids).toEqual([A, B]);
    const both = draft({
      pictures: [picture(A, { keepDetails: true })],
      server: { ...NO_SERVER, savedCopyId: "m-1", pictures: [{ id: A, index: 2 }] },
    });
    expect(picturePlan(both, both.body).kept).toEqual([{ index: 2, keepDetails: true }]);
    expect(sentDraft("m-1", null, [], [{ index: 2 }])).toEqual({
      messageId: "m-1",
      draftId: null,
      keptAttachments: [],
      keptPictures: [{ index: 2 }],
    });
  });

  it("leaves out pictures no longer in the text, and every picture in plain text", async () => {
    const gone = draft({ body: text(), pictures: [picture(A)] });
    expect(picturePlan(gone, gone.body).ids).toEqual([]);
    const plain = await savePlan(draft({ format: "plain" }), account, new Date(0));
    expect(plain.request.html).toBeNull();
    expect(plain.request).not.toHaveProperty("pictures");
  });

  it("never saves or sends without a picture it cannot carry, and says which", async () => {
    // Of a draft opened from Drafts, not loaded, and no saved copy holds it any more.
    const lost = draft({ pictures: [picture(A, { blob: null, url: null, failed: true })] });
    const plan = picturePlan(lost, lost.body);
    expect(plan).toMatchObject({ kept: [], upload: [], ids: [] });
    expect(plan.missing.map((p) => p.id)).toEqual([A]);
    const err = await savePlan(lost, account, new Date(0)).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(PicturesMissingError);
    expect(missingPicturesText(plan.missing)).toMatch(
      /harbour\.png could not be loaded from the saved draft.*would be lost/,
    );
    // Still loading: said so, and nothing is saved until it is here.
    const loading = draft({ pictures: [picture(A, { blob: null, url: null })] });
    expect(missingPicturesText(picturePlan(loading, loading.body).missing)).toMatch(
      /still loading/,
    );
    // Kept by the saved copy, it needs no bytes here.
    const kept = draft({
      pictures: [picture(A, { blob: null, url: null })],
      server: { ...NO_SERVER, savedCopyId: "m-1", pictures: [{ id: A, index: 3 }] },
    });
    expect(picturePlan(kept, kept.body)).toMatchObject({ kept: [{ index: 3 }], missing: [] });
  });

  it("sends a picture never saved with its bytes, not by index", async () => {
    const plan = await savePlan(draft(), account, new Date(0));
    expect(plan.request.keptPictures).toBeUndefined();
    expect(plan.request.pictures?.map((p) => p.contentId)).toEqual([A]);
    expect(picturePlan(draft(), draft().body)).toMatchObject({ kept: [], missing: [] });
  });

  it("finds the saved pictures in the answer by the Content-IDs it carried", () => {
    const part = (index: number, contentId: string | null, inline = true) => ({
      index,
      filename: "x.png",
      contentType: "image/png",
      size: 4,
      inline,
      forwardable: true,
      ...(contentId ? { contentId } : {}),
    });
    const split = splitSaved([A], [part(0, A), part(1, null, false), part(2, B)]);
    expect(split.pictures).toEqual([{ id: A, index: 0 }]);
    expect(split.files.map((f) => f.index)).toEqual([1, 2]);
  });
});

describe("a draft opened from Drafts", () => {
  const opened = (change: Partial<OpenedDraftWire> = {}): OpenedDraftWire => ({
    messageId: "m-7",
    accountId: "a1",
    draftId: null,
    revision: 1,
    to: [],
    cc: [],
    bcc: [],
    subject: "Harbour",
    text: "The harbour: [Picture: Harbour]",
    html: `<p>The harbour:</p><img src="cid:${A}" alt="Harbour" width="200">`,
    attachments: [
      {
        index: 0,
        filename: "h.png",
        contentType: "image/png",
        size: 4,
        inline: true,
        forwardable: true,
        contentId: A,
      },
      {
        index: 1,
        filename: "plan.pdf",
        contentType: "application/pdf",
        size: 9,
        inline: false,
        forwardable: true,
      },
      {
        index: 2,
        filename: "logo.svg",
        contentType: "image/svg+xml",
        size: 9,
        inline: true,
        forwardable: true,
        contentId: B,
      },
    ],
    link: null,
    editable: true,
    ...change,
  });

  it("brings its pictures back into the text and keeps them by index; other parts stay files", () => {
    const d = openedDraft(opened(), NEW_DRAFT, "drafts", [account]);
    expect(d.body).toContainEqual({ kind: "picture", id: A, alt: "Harbour", size: "small" });
    expect(d.pictures).toMatchObject([{ id: A, blob: null, type: "image/png", size: 4 }]);
    expect(d.server.pictures).toEqual([{ id: A, index: 0 }]);
    expect(d.server.files.map((f) => f.name)).toEqual(["plan.pdf", "logo.svg"]);
    // Sent unchanged from the copy, nothing uploaded again.
    expect(picturePlan(d, d.body)).toMatchObject({ kept: [{ index: 0 }], upload: [] });
  });

  it("names a refused picture by its file name", () => {
    const d = openedDraft(opened(), NEW_DRAFT, "drafts", [account]);
    const plan = { request: { keptPictures: [{ index: 0 }], pictures: [] } } as never;
    expect(pictureNamed("keptPictures[0]", plan, d)).toBe("The picture h.png");
    expect(pictureNamed("draft.keptPictures[0]", plan, d)).toBe("The picture h.png");
    expect(pictureNamed("keptAttachments[0]", plan, d)).toBeNull();
  });
});

describe("forwarding a message with pictures in its text", () => {
  const file = (id: string, sizeBytes: number, fileName = `${id}.png`): Attachment => ({
    id,
    fileName,
    mimeType: "image/png",
    sizeBytes,
  });
  const body: MessageBody = {
    text: "See the photo",
    hasHtml: true,
    html: null,
    attachments: [file("1", 900, "report.pdf")],
    pictureFiles: [file("2", 400_000, "photo.jpg"), file("3", 2_000, "logo.png")],
  };
  const forward = (change: Partial<Draft> = {}): Draft => ({
    ...emptyDraft(NEW_DRAFT, "a1"),
    kind: "reply",
    mode: "forward",
    context: { messages: [], target: {} as Message, subject: "Photo", body, bodyError: null },
    ...change,
  });

  it("offers the pictures as files, those under 50 KB unticked", () => {
    const d = forward();
    expect(forwardIncluded(d, "2")).toBe(true);
    expect(forwardIncluded(d, "3")).toBe(false);
    expect(forwardedIds(d)).toEqual(["1", "2"]);
    const ticked = toggleForward(d, "3");
    expect(ticked.forwardPicked).toEqual(["3"]);
    expect(forwardedIds(ticked)).toEqual(["1", "2", "3"]);
    const unticked = toggleForward(d, "2");
    expect(forwardedIds(unticked)).toEqual(["1"]);
  });
});
