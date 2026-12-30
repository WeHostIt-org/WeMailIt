import { describe, expect, it } from "vitest";

import type { MailAttachmentWire } from "../api/types.ts";
import { accountColorAt } from "./model.ts";
import { draftRowId, listed, parseDraftRowId } from "./serverSource.ts";

// The cast lets the tests leave `forwardable` out or give it a wrong type, as an older server might.
const part = (extra: object, inline = true): MailAttachmentWire =>
  ({
    index: 0,
    filename: "a.jpg",
    contentType: "image/jpeg",
    size: 1,
    inline,
    ...extra,
  }) as MailAttachmentWire;

describe("which of a message's parts are listed as files", () => {
  it("lists every attachment that is not inline", () => {
    expect(listed(part({}, false))).toBe(true);
    expect(listed(part({ forwardable: true }, false))).toBe(true);
  });

  it("leaves out only an inline part the server does not forward (a cid: image)", () => {
    expect(listed(part({ forwardable: true }))).toBe(true);
    expect(listed(part({ forwardable: false }))).toBe(false);
  });

  it("leaves out an inline part when the server does not say", () => {
    expect(listed(part({}))).toBe(false);
    expect(listed(part({ forwardable: "yes" }))).toBe(false);
  });
});

describe("the rows of the Drafts folder", () => {
  it("are one per draft message, so two drafts of one conversation are two rows", () => {
    const a = draftRowId("c-1", "m-7");
    const b = draftRowId("c-1", "m-8");
    expect(a).not.toBe(b);
    expect(parseDraftRowId(a)).toEqual({ messageId: "m-7", conversationId: "c-1" });
    expect(parseDraftRowId(b)).toEqual({ messageId: "m-8", conversationId: "c-1" });
  });

  it("leave ordinary conversation ids alone", () => {
    expect(parseDraftRowId("c-1")).toBeNull();
    expect(parseDraftRowId("42")).toBeNull();
  });
});

describe("the colours of the mail accounts", () => {
  it("are all different for twelve accounts, then start again", () => {
    const colors = Array.from({ length: 12 }, (_, i) => accountColorAt(i));
    expect(new Set(colors).size).toBe(12);
    expect(accountColorAt(0)).toBe(1);
    expect(accountColorAt(12)).toBe(1);
  });
});
