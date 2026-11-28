import { describe, expect, it } from "vitest";

import type { MailClient, SendRequestWire, SendResult } from "../api/types.ts";
import type { Message, Person } from "../mail/model.ts";
import { isCompleteAddress, parseRecipient, splitRecipients } from "./addresses.ts";
import { type AttachedFile, checkAttachments, requestFits } from "./limits.ts";
import { defaultRecipients, quoteBlocks, replySubject, targetMessage } from "./replyDefaults.ts";
import { mayHaveBeenSent, MAX_ATTEMPTS, newIdempotencyKey, sendWithRetries } from "./sendFlow.ts";
import { toHtml, toText } from "./editorModel.ts";

const MIB = 1024 * 1024;
const LIMITS = {
  maxMessageBytes: 10 * MIB,
  maxAttachmentBytes: 4 * MIB,
  maxAttachments: 3,
  maxRecipients: 5,
  maxRequestBytes: 21 * MIB,
  maxActionMessages: 1000,
};

describe("recipients", () => {
  it("parses addresses with and without names", () => {
    expect(parseRecipient("ada@example.org")).toEqual({ address: "ada@example.org" });
    expect(parseRecipient('"Ada Lovelace" <ada@example.org>')).toEqual({
      name: "Ada Lovelace",
      address: "ada@example.org",
    });
    expect(parseRecipient("  ")).toBeNull();
  });

  it("marks incomplete addresses as bad instead of dropping them", () => {
    expect(parseRecipient("ada@example")).toEqual({ address: "ada@example", bad: true });
    expect(parseRecipient("Ada <nope>")).toEqual({ name: "Ada", address: "nope", bad: true });
    expect(isCompleteAddress("a b@example.org")).toBe(false);
    expect(isCompleteAddress("ada@-example.org")).toBe(false);
  });

  it("splits at commas, semicolons and line breaks, not inside names", () => {
    expect(splitRecipients('a@example.org; "Doe, Jane" <j@example.org>\nb@example.org,')).toEqual([
      "a@example.org",
      '"Doe, Jane" <j@example.org>',
      "b@example.org",
    ]);
  });
});

describe("attachment limits from the server", () => {
  const file = (name: string, size: number): AttachedFile => ({
    id: name,
    file: new File([new Uint8Array(size)], name),
  });

  it("passes files within every limit", () => {
    const check = checkAttachments([file("a.pdf", MIB)], 100, LIMITS);
    expect(check.problems).toEqual([]);
    expect(check.totalBytes).toBe(MIB + 100);
  });

  it("names a file over the per-file limit", () => {
    const check = checkAttachments([file("big.zip", 5 * MIB)], 0, LIMITS);
    expect(check.tooLarge).toHaveLength(1);
    expect(check.problems[0]).toBe("big.zip is 5 MB. Each file can be up to 4 MB.");
  });

  it("counts the text against the message total", () => {
    const files = [file("a", 4 * MIB), file("b", 4 * MIB)];
    expect(checkAttachments(files, 2 * MIB - 1, LIMITS).overTotal).toBe(false);
    const over = checkAttachments(files, 2 * MIB + 1, LIMITS);
    expect(over.overTotal).toBe(true);
    expect(over.problems[0]).toMatch(/^Together the files and the text are 10 MB/);
  });

  it("limits the number of files", () => {
    const files = ["a", "b", "c", "d"].map((n) => file(n, 1));
    expect(checkAttachments(files, 0, LIMITS).problems).toEqual([
      "A message can carry up to 3 files.",
    ]);
  });

  it("counts a forward's files of the original like attached ones", () => {
    const fwd = (id: string, size: number) => ({ id, name: `f${id}.pdf`, size });
    // Counted in the total and the number of files, though never uploaded.
    const both = checkAttachments([file("a", MIB)], 0, LIMITS, [fwd("0", 2 * MIB)]);
    expect(both.problems).toEqual([]);
    expect(both.totalBytes).toBe(3 * MIB);
    expect(
      checkAttachments([file("a", 1), file("b", 1)], 0, LIMITS, [fwd("0", 1), fwd("1", 1)])
        .problems,
    ).toEqual(["A message can carry up to 3 files."]);
    const large = checkAttachments([], 0, LIMITS, [fwd("2", 5 * MIB)]);
    expect(large.forwardedTooLarge.map((f) => f.id)).toEqual(["2"]);
    expect(large.tooLarge).toEqual([]);
    expect(large.problems[0]).toBe("f2.pdf is 5 MB. Each file can be up to 4 MB.");
    const total = checkAttachments([], 3 * MIB, LIMITS, [fwd("0", 4 * MIB), fwd("1", 4 * MIB)]);
    expect(total.overTotal).toBe(true);
  });

  it("checks the request size with encoding overhead", () => {
    expect(requestFits("x".repeat(21 * MIB), LIMITS)).toBe(true);
    expect(requestFits("x".repeat(21 * MIB + 1), LIMITS)).toBe(false);
  });
});

const person = (name: string, address: string): Person => ({ name, address, avatarColor: 1 });
const ME = person("Me", "me@example.org");
const ADA = person("Ada", "ada@example.org");
const BEA = person("Bea", "bea@example.org");
const CY = person("Cy", "cy@example.org");
const mine = (a: string) => a === ME.address;

function message(id: string, from: Person, to: Person[], cc: Person[] = []): Message {
  return {
    id,
    conversationId: "c1",
    from,
    to,
    cc,
    date: new Date("2026-11-18T09:00:00Z"),
    unread: false,
    bodyText: null,
    attachments: [],
  };
}

describe("reply and forward defaults", () => {
  const thread = [message("m1", ADA, [ME, BEA], [CY]), message("m2", ME, [ADA])];

  it("answers the newest message not sent by the person", () => {
    expect(targetMessage(thread, mine)?.id).toBe("m1");
  });

  it("Reply goes to the sender, Reply All adds everyone else except the person", () => {
    const target = thread[0];
    if (!target) throw new Error("no message");
    expect(defaultRecipients("reply", target, mine)).toEqual({
      to: [{ name: "Ada", address: "ada@example.org" }],
      cc: [],
    });
    expect(defaultRecipients("replyAll", target, mine)).toEqual({
      to: [{ name: "Ada", address: "ada@example.org" }],
      cc: [
        { name: "Bea", address: "bea@example.org" },
        { name: "Cy", address: "cy@example.org" },
      ],
    });
    expect(defaultRecipients("forward", target, mine)).toEqual({ to: [], cc: [] });
  });

  it("a reply to the person's own message goes to its recipients again", () => {
    expect(defaultRecipients("reply", message("m3", ME, [BEA]), mine).to).toEqual([
      { name: "Bea", address: "bea@example.org" },
    ]);
  });

  it("does not double subject prefixes", () => {
    expect(replySubject("reply", "Plans")).toBe("Re: Plans");
    expect(replySubject("reply", "RE: Plans")).toBe("RE: Plans");
    expect(replySubject("forward", "Re: Plans")).toBe("Fwd: Plans");
    expect(replySubject("forward", "Fwd: Plans")).toBe("Fwd: Plans");
  });

  it("quotes the original as plain text, even when it looks like HTML", () => {
    const target = thread[0];
    if (!target) throw new Error("no message");
    const blocks = quoteBlocks(
      "reply",
      target,
      "Plans",
      { text: "<b>not bold</b>", hasHtml: true },
      new Date("2026-11-19T09:00:00Z"),
    );
    expect(toHtml(blocks)).toContain("&lt;b&gt;not bold&lt;/b&gt;");
    expect(toText(blocks)).toContain("> <b>not bold</b>");
  });
});

describe("one key per press of Send", () => {
  const request: SendRequestWire = {
    idempotencyKey: newIdempotencyKey(),
    from: null,
    to: [{ address: "ada@example.org" }],
    cc: [],
    bcc: [],
    subject: "Hi",
    text: "Hello",
    html: null,
    attachments: [],
    link: null,
  };
  const sent: SendResult = {
    kind: "sent",
    messageId: "x",
    accepted: ["ada@example.org"],
    rejected: [],
    sentCopy: { status: "saved", folderId: null, messageId: null },
    replayed: false,
  };

  function clientAnswering(...answers: SendResult[]) {
    const keys: string[] = [];
    const client = {
      send: (_account: string, req: SendRequestWire) => {
        keys.push(req.idempotencyKey);
        return Promise.resolve(answers.shift() ?? sent);
      },
    } as unknown as MailClient;
    return { client, keys };
  }
  const noSleep = () => Promise.resolve();

  it("makes a new random key each time", () => {
    const a = newIdempotencyKey();
    expect(a).toMatch(/^[A-Za-z0-9._:-]{1,128}$/);
    expect(newIdempotencyKey()).not.toBe(a);
  });

  it("retries an answer that never arrived with the same key", async () => {
    const { client, keys } = clientAnswering({ kind: "ambiguous" }, { kind: "ambiguous" }, sent);
    const outcome = await sendWithRetries(client, "a1", request, noSleep);
    expect(outcome.result.kind).toBe("sent");
    expect(outcome.attempts).toBe(3);
    expect(new Set(keys)).toEqual(new Set([request.idempotencyKey]));
    expect(mayHaveBeenSent(outcome)).toBe(false);
  });

  it("stops after the last attempt and reports that it may have been sent", async () => {
    const { client, keys } = clientAnswering(
      ...Array.from({ length: MAX_ATTEMPTS }, (): SendResult => ({ kind: "ambiguous" })),
    );
    const outcome = await sendWithRetries(client, "a1", request, noSleep);
    expect(keys).toHaveLength(MAX_ATTEMPTS);
    expect(mayHaveBeenSent(outcome)).toBe(true);
  });

  it("never retries an unknown outcome or a final answer", async () => {
    for (const answer of [
      { kind: "unknown" },
      { kind: "signInRejected" },
      { kind: "tooLarge" },
      { kind: "throttled", retryAfterSeconds: 60 },
    ] as SendResult[]) {
      const { client, keys } = clientAnswering(answer);
      const outcome = await sendWithRetries(client, "a1", request, noSleep);
      expect(keys).toHaveLength(1);
      expect(mayHaveBeenSent(outcome)).toBe(answer.kind === "unknown");
    }
  });

  it("waits out a busy server with the same key", async () => {
    const waits: number[] = [];
    const { client, keys } = clientAnswering({ kind: "busy", retryAfterSeconds: 60 }, sent);
    const outcome = await sendWithRetries(client, "a1", request, (ms) => {
      waits.push(ms);
      return Promise.resolve();
    });
    expect(outcome.result.kind).toBe("sent");
    expect(waits).toEqual([10_000]);
    expect(keys).toEqual([request.idempotencyKey, request.idempotencyKey]);
  });
});
