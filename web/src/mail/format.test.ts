import { describe, expect, it } from "vitest";

import {
  bodyBlocks,
  dateGroupLabel,
  fileBadge,
  fileSize,
  groupByDate,
  initials,
  listTime,
  messageTime,
  storageSize,
  threadTitle,
} from "./format.ts";

// Wednesday 19 November 2025, 10:21 local time.
const now = new Date(2025, 10, 19, 10, 21);
const day = (date: number, h = 12, m = 0) => new Date(2025, 10, date, h, m);

describe("date formatting", () => {
  it("labels date groups relative to now, with weeks starting on Sunday", () => {
    expect(dateGroupLabel(day(19, 9, 42), now)).toBe("Today");
    expect(dateGroupLabel(day(18), now)).toBe("Yesterday");
    expect(dateGroupLabel(day(17), now)).toBe("Earlier This Week");
    expect(dateGroupLabel(day(16), now)).toBe("Earlier This Week");
    expect(dateGroupLabel(day(15), now)).toBe("Last Week");
    expect(dateGroupLabel(day(9), now)).toBe("Last Week");
    expect(dateGroupLabel(day(8), now)).toBe("November");
    expect(dateGroupLabel(new Date(2024, 4, 2), now)).toBe("May 2024");
  });

  it("formats the list time column like the mockup", () => {
    expect(listTime(day(19, 9, 42), now)).toBe("09:42");
    expect(listTime(day(18, 17, 20), now)).toBe("Tue 17:20");
    expect(listTime(day(17, 14, 0), now)).toBe("Mon");
    expect(listTime(day(13), now)).toBe("13 Nov");
  });

  it("formats message card times", () => {
    expect(messageTime(day(19, 9, 42), now)).toBe("Today 09:42");
    expect(messageTime(day(17, 16, 5), now)).toBe("Mon 16:05");
  });

  it("keeps sorted items in consecutive groups", () => {
    const items = [day(19), day(18), day(18, 9), day(13)];
    const groups = groupByDate(items, (d) => d, now);
    expect(groups.map((g) => [g.label, g.items.length])).toEqual([
      ["Today", 1],
      ["Yesterday", 2],
      ["Last Week", 1],
    ]);
  });
});

describe("other formatting", () => {
  it("formats sizes", () => {
    expect(fileSize(18 * 1024)).toBe("18 KB");
    expect(fileSize((612 + 18 + 804) * 1024)).toBe("1.4 MB");
    expect(storageSize(3_200_000_000)).toBe("3.2 GB");
    expect(storageSize(10_000_000_000)).toBe("10 GB");
  });

  it("derives initials from the first two words", () => {
    expect(initials("Tomas Lindqvist")).toBe("TL");
    expect(initials("Okafor & Bell Hardware")).toBe("OB");
    expect(initials("Dana")).toBe("D");
  });

  it("strips reply prefixes for the conversation title", () => {
    expect(threadTitle("Re: Mailcow Cutover Weekend")).toBe("Mailcow Cutover Weekend");
    expect(threadTitle("RE: Fwd: Hello")).toBe("Hello");
  });

  it("picks attachment badges", () => {
    expect(fileBadge("a.pdf")).toEqual({ label: "PDF", tone: "amber" });
    expect(fileBadge("a.csv")).toEqual({ label: "CSV", tone: "green" });
    expect(fileBadge("a.docx")).toEqual({ label: "DOC", tone: "blue" });
    expect(fileBadge("a.zip")).toEqual({ label: "ZIP", tone: "neutral" });
  });

  it("splits plain text into paragraphs and lists", () => {
    expect(bodyBlocks("Hi,\n\n- one\n- two\n\nBye\nnow")).toEqual([
      { kind: "paragraph", lines: ["Hi,"] },
      { kind: "list", items: ["one", "two"] },
      { kind: "paragraph", lines: ["Bye", "now"] },
    ]);
  });
});
