import { describe, expect, it } from "vitest";

import { ApiError } from "../api/types.ts";
import { addedText, anyLeftOut, lookupFailure, mergeMembers } from "./listRecipients.ts";

const none = { withoutAddress: 0, notFound: 0, nested: 0, more: 0, truncated: false };
const rules = (over: Partial<Parameters<typeof mergeMembers>[2]> = {}) => ({
  present: () => false,
  mine: () => false,
  room: Infinity,
  ...over,
});

describe("a list's members added to a message", () => {
  it("adds each address once, ignoring case, and keeps what was there", () => {
    const m = mergeMembers(
      [{ address: "Mira@Okafor.example.test" }],
      [
        { address: "mira@okafor.example.test" },
        { name: "Dan", address: "dan@x.test" },
        { address: "DAN@x.test" },
      ],
      rules(),
    );
    expect(m.next).toEqual([
      { address: "Mira@Okafor.example.test" },
      { name: "Dan", address: "dan@x.test" },
    ]);
    expect(m).toMatchObject({ added: 1, present: 2, mine: 0, overLimit: 0 });
  });

  it("leaves out addresses in another field and the person's own address", () => {
    const m = mergeMembers([], [{ address: "cc@x.test" }, { address: "me@x.test" }], {
      ...rules(),
      present: (a) => a === "cc@x.test" || a === "me@x.test",
      mine: (a) => a === "me@x.test",
    });
    expect(m.next).toEqual([]);
    expect(m).toMatchObject({ added: 0, present: 1, mine: 1 });
  });

  it("stops at the recipient limit and counts the rest", () => {
    const m = mergeMembers(
      [{ address: "a@x.test" }],
      ["b", "c", "d", "e"].map((x) => ({ address: `${x}@x.test` })),
      rules({ room: 2 }),
    );
    expect(m.next.map((r) => r.address)).toEqual(["a@x.test", "b@x.test", "c@x.test"]);
    expect(m).toMatchObject({ added: 2, overLimit: 2 });
  });
});

describe("the announcement", () => {
  const counts = { present: 0, mine: 0, overLimit: 0 };

  it("is the mockup's sentence when only members without an address were left out", () => {
    const l = { ...counts, ...none, withoutAddress: 1 };
    expect(addedText("Design Team", 3, l)).toBe(
      "Design Team added as 3 recipients; 1 without an email address left out.",
    );
    expect(anyLeftOut(l)).toBe(true);
  });

  it("says every reason, and what was not read", () => {
    expect(
      addedText("Design Team", 1, {
        present: 2,
        mine: 1,
        overLimit: 3,
        withoutAddress: 1,
        notFound: 4,
        nested: 2,
        more: 200,
        truncated: true,
      }),
    ).toBe(
      "Design Team added as 1 recipient; 2 already on the message, your own address, 3 over the recipient limit, 1 without an email address, 4 not found, 2 lists inside a list that cannot be opened here and 200 not read (past the first 1,000 members of a list) left out. WeMailIt stopped early at its limit for one request (1,000 addresses, or 5,000 list members looked at), so the contacts and lists chosen after that point were not used.",
    );
  });

  it("words a list inside a list, a list past 1,000 and a stop apart", () => {
    expect(addedText("Team", 2, { ...counts, ...none, nested: 1 })).toBe(
      "Team added as 2 recipients; 1 list inside a list that cannot be opened here left out.",
    );
    expect(addedText("Team", 2, { ...counts, ...none, more: 5 })).toBe(
      "Team added as 2 recipients; 5 not read (past the first 1,000 members of a list) left out.",
    );
    const stopped = { ...counts, ...none, truncated: true };
    expect(addedText("Team", 2, stopped)).toBe(
      "Team added as 2 recipients. WeMailIt stopped early at its limit for one request (1,000 addresses, or 5,000 list members looked at), so the contacts and lists chosen after that point were not used.",
    );
    expect(anyLeftOut({ ...counts, ...none, more: 1 })).toBe(true);
    expect(anyLeftOut(stopped)).toBe(true);
  });

  it("says plainly when the members lookup timed out", () => {
    expect(lookupFailure(new ApiError("x", 504, "mail_server_timeout"))).toBe(
      "Looking up the members took too long because the server is busy. Try again in a moment.",
    );
    expect(lookupFailure(new ApiError("Offline.", 0))).toBe("Offline.");
  });

  it("says when nothing was added", () => {
    const l = { ...counts, ...none, present: 4 };
    expect(addedText("Design Team", 0, l)).toBe(
      "No recipients added from Design Team; 4 already on the message left out.",
    );
    expect(anyLeftOut({ ...counts, ...none })).toBe(false);
    expect(addedText("Book Club", 2, { ...counts, ...none, mine: 2 })).toBe(
      "Book Club added as 2 recipients; 2 of your own addresses left out.",
    );
  });
});
