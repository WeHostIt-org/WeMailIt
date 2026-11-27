import { describe, expect, it } from "vitest";

import type { MailAttachmentWire } from "../api/types.ts";
import { listed } from "./serverSource.ts";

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
