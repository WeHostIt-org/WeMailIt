import { describe, expect, it } from "vitest";

import type { OpenedDraftWire } from "../api/types.ts";
import type { Account } from "../mail/model.ts";
import { type Draft, emptyDraft, NEW_DRAFT, NO_SERVER, unsaved } from "./composeState.ts";
import {
  canHoldDrafts,
  FilesMissingError,
  hostOf,
  keptFiles,
  missingFiles,
  missingFilesText,
  openedDraft,
  savedFiles,
  savePlan,
  sentDraft,
  unmatchedFiles,
  withManual,
} from "./draftRequest.ts";
import { blocksFromText, toHtml } from "./editorModel.ts";

const account: Account = {
  id: "a1",
  name: "Ada Lovelace",
  address: "ada@mail.example.org",
  serverKind: "imap",
  color: 1,
};

function draft(change: Partial<Draft> = {}): Draft {
  return {
    ...emptyDraft(NEW_DRAFT, "a1"),
    subject: "Plans",
    body: blocksFromText("Hello there"),
    editedAt: new Date(5_000),
    ...change,
  };
}

const opened = (change: Partial<OpenedDraftWire> = {}): OpenedDraftWire => ({
  messageId: "m-7",
  accountId: "a1",
  draftId: "0123456789abcdef0123456789abcdef",
  revision: 3,
  to: [{ name: "Bea", address: "bea@example.net" }],
  cc: [],
  bcc: [],
  subject: "Plans",
  text: "Hello",
  html: null,
  attachments: [],
  link: null,
  editable: true,
  ...change,
});

describe("the save request", () => {
  it("sends the composer's fields, leaving out addresses that are not complete", async () => {
    const plan = await savePlan(
      draft({
        to: [
          { address: "bea@example.net", name: "Bea" },
          { address: "half@", bad: true },
        ],
      }),
      account,
      new Date(0),
    );
    expect(plan.request).toMatchObject({
      keptAttachments: [],
      from: { name: "Ada Lovelace", address: "ada@mail.example.org" },
      to: [{ name: "Bea", address: "bea@example.net" }],
      subject: "Plans",
      text: "Hello there",
      attachments: [],
      link: null,
    });
    // A first save has no draft id and no saved copy.
    expect(plan.request).not.toHaveProperty("draftId");
    expect(plan.request).not.toHaveProperty("savedCopyId");
    expect(plan.bytes).toBeGreaterThan(0);
  });

  it("replaces the saved copy and keeps its files by index", async () => {
    const d = draft({
      server: {
        ...NO_SERVER,
        draftId: "0123456789abcdef0123456789abcdef",
        savedCopyId: "m-3",
        savedEdit: 1,
        files: [
          {
            index: 4,
            name: "notes.pdf",
            size: 10,
            contentType: "application/pdf",
            origin: "remote",
          },
        ],
      },
    });
    const plan = await savePlan(d, account, new Date(0));
    expect(plan.request.savedCopyId).toBe("m-3");
    expect(plan.request.draftId).toBe("0123456789abcdef0123456789abcdef");
    expect(plan.request.keptAttachments).toEqual([4]);
    expect(keptFiles(d).map((f) => f.index)).toEqual([4]);
    expect(plan.expect).toEqual([
      { name: "notes.pdf", size: 10, contentType: "application/pdf", origin: "remote" },
    ]);
  });

  it("matches the answer's files by position, or forgets them when they do not match", () => {
    const expect1 = [
      {
        name: "a.txt",
        size: 3,
        contentType: "text/plain",
        origin: "local" as const,
        localId: "f1",
      },
    ];
    const answer = [
      {
        index: 0,
        filename: "a.txt",
        contentType: "text/plain",
        size: 3,
        inline: false,
        forwardable: true,
      },
    ];
    expect(savedFiles(expect1, answer)).toEqual([{ ...expect1[0], index: 0 }]);
    expect(savedFiles(expect1, [])).toBeNull();
    expect(savedFiles(expect1, [{ ...answer[0], size: 99 } as (typeof answer)[0]])).toBeNull();
  });

  it("keeps files only the saved copy had listed, marked lost, when the answer does not match", () => {
    const files = unmatchedFiles([
      { name: "a.txt", size: 3, contentType: "text/plain", origin: "local", localId: "f1" },
      { name: "plan.pdf", size: 9, contentType: "application/pdf", origin: "remote" },
    ]);
    // The draft's own file is uploaded again by the next save; the saved copy's is marked.
    expect(files).toEqual([
      {
        name: "plan.pdf",
        size: 9,
        contentType: "application/pdf",
        origin: "remote",
        index: -1,
        lost: true,
      },
    ]);
  });

  it("refuses to save or send while a file only the saved copy had cannot be included", async () => {
    const plan = { index: 4, name: "plan.pdf", size: 9, contentType: "application/pdf" };
    const lost = draft({
      server: {
        ...NO_SERVER,
        draftId: "0123456789abcdef0123456789abcdef",
        savedCopyId: "m-3",
        files: [{ ...plan, origin: "remote", lost: true }],
      },
    });
    expect(missingFiles(lost).map((f) => f.name)).toEqual(["plan.pdf"]);
    // A lost file is never asked for by index.
    expect(keptFiles(lost)).toEqual([]);
    await expect(savePlan(lost, account, new Date(0))).rejects.toBeInstanceOf(FilesMissingError);
    await expect(savePlan(lost, account, new Date(0))).rejects.toThrow(
      /^plan\.pdf could not be included: it was only in the saved draft on the server/,
    );
    // With no saved copy to take them from, every saved-copy file is missing.
    const noCopy = draft({
      server: { ...NO_SERVER, files: [{ ...plan, origin: "remote" }] },
    });
    expect(missingFiles(noCopy)).toHaveLength(1);
    expect(
      missingFilesText([...missingFiles(noCopy), { ...plan, name: "b.png", origin: "remote" }]),
    ).toBe(
      "plan.pdf and b.png could not be included: they were only in the saved draft on the server, and WeMailIt cannot take them from there any more. Attach them again, or remove them from this message. Nothing is saved or sent until then.",
    );
  });

  it("marks a save the person asked for as manual, and leaves automatic saves alone", async () => {
    const { request } = await savePlan(draft(), account, new Date(0));
    expect(withManual(request, true)).toMatchObject({ manual: true });
    expect(withManual(request, false)).not.toHaveProperty("manual");
  });

  it("names the draft id in a send from a saved draft, null for another program's", () => {
    expect(sentDraft("m-1", "0123456789abcdef0123456789abcdef", [2])).toEqual({
      messageId: "m-1",
      draftId: "0123456789abcdef0123456789abcdef",
      keptAttachments: [2],
    });
    expect(sentDraft("m-2", null, [])).toEqual({
      messageId: "m-2",
      draftId: null,
      keptAttachments: [],
    });
  });

  it("never offers Inbox, Sent, Trash, Junk, Archive, All or Flagged as the Drafts folder", () => {
    for (const role of ["inbox", "sent", "trash", "junk", "archive", "all", "flagged"] as const)
      expect(canHoldDrafts(role)).toBe(false);
    expect(canHoldDrafts(null)).toBe(true);
    expect(canHoldDrafts(undefined)).toBe(true);
    expect(canHoldDrafts("drafts")).toBe(true);
  });

  it("names the server by the account's address", () => {
    expect(hostOf(account)).toBe("mail.example.org");
    expect(hostOf(undefined)).toBe("the mail server");
  });
});

describe("a draft opened from Drafts", () => {
  it("fills the New Message composer and counts as saved", () => {
    const d = openedDraft(opened(), NEW_DRAFT, "f6", [account]);
    expect(d.to).toEqual([{ name: "Bea", address: "bea@example.net" }]);
    expect(d.subject).toBe("Plans");
    expect(d.format).toBe("plain");
    expect(d.opened).toEqual({ messageId: "m-7", link: null, editable: true });
    expect(d.server).toMatchObject({ savedCopyId: "m-7", folderId: "f6", state: "saved" });
    expect(unsaved(d)).toBe(false);
  });

  it("still splits off WeMailIt's signature at its bare mark", () => {
    const d = openedDraft(
      opened({
        html: '<div>Hi Bea</div><div data-wemailit-signature=""><div><b>Ada</b></div></div>',
      }),
      NEW_DRAFT,
      "f6",
      [account],
    );
    expect(toHtml(d.body)).toBe("<div>Hi Bea</div>");
    expect(d.signature).toMatchObject({ id: null, name: "", edited: false });
    expect(toHtml(d.signature?.blocks ?? [])).toBe("<div><b>Ada</b></div>");
  });

  it("drops scripts, handlers and remote pictures from the stored HTML", () => {
    const d = openedDraft(
      opened({
        html:
          '<p>Hi <b>Bea</b></p><script>alert("x")</script><img src="https://evil.example/t.gif" onerror="alert(1)">' +
          '<a href="javascript:alert(2)">link</a><style>body{display:none}</style><iframe src="https://x"></iframe>',
      }),
      NEW_DRAFT,
      "f6",
      [account],
    );
    expect(d.format).toBe("rich");
    const html = toHtml(d.body);
    expect(html).toContain("Bea");
    for (const bad of [
      "<script",
      "alert",
      "onerror",
      "javascript:",
      "<img",
      "<style",
      "<iframe",
      "evil.example",
    ])
      expect(html).not.toContain(bad);
  });

  it("never lets a line break into an address, a name or the subject", () => {
    const d = openedDraft(
      opened({
        to: [
          {
            name: "Bea\r\nBcc: spy@example.com",
            address: "bea@example.net\r\nBcc: spy@example.com",
          },
        ],
        subject: "Plans\r\nBcc: spy@example.com",
      }),
      NEW_DRAFT,
      "f6",
      [account],
    );
    const [to] = d.to;
    expect(to?.address).not.toMatch(/[\r\n]/);
    expect(to?.name).not.toMatch(/[\r\n]/);
    // Not a complete address any more: shown as one to fix, never sent.
    expect(to?.bad).toBe(true);
    expect(d.subject).not.toMatch(/[\r\n]/);
  });

  it("keeps a draft of another program read-only, and a missing original as gone", () => {
    const d = openedDraft(
      opened({ draftId: null, editable: false, link: { kind: "reply", messageId: null } }),
      NEW_DRAFT,
      "f6",
      [account],
    );
    expect(d.opened).toEqual({
      messageId: "m-7",
      link: { kind: "reply", messageId: null },
      editable: false,
    });
    expect(d.server.draftId).toBeNull();
  });

  it("refuses a draft of an account that is not set up here, rather than send from another", () => {
    expect(() => openedDraft(opened({ accountId: "a9" }), NEW_DRAFT, "f6", [account])).toThrow(
      "This draft belongs to an account that is not set up here.",
    );
  });

  it("gives every draft its own id, so a save's answer reaches only that draft", () => {
    const a = openedDraft(opened(), NEW_DRAFT, "f6", [account]);
    const b = openedDraft(opened(), NEW_DRAFT, "f6", [account]);
    expect(a.uid).not.toBe(b.uid);
    expect(emptyDraft(NEW_DRAFT, "a1").uid).not.toBe(emptyDraft(NEW_DRAFT, "a1").uid);
  });
});
