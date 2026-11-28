import { describe, expect, it } from "vitest";

import vectorsText from "../../../api/vacation-validation-vectors.json?raw";
import { FAKE_MAILBOX, FakeServer } from "./fake.ts";
import type { VacationInputWire } from "./types.ts";

/** A string of the vectors file: as written, or `{ repeat, times }`. */
type Text = string | { repeat: string; times: number };

interface Case {
  name: string;
  version?: string;
  timeZone: Text | null;
  storedZone?: string | null;
  vacation: Omit<VacationInputWire, "subject" | "message"> & { subject: Text; message: Text };
  fields: { field: string; code: string; message: string }[];
}

const vectors = JSON.parse(vectorsText) as { main: string; cases: Case[] };

const text = (t: Text): string => (typeof t === "string" ? t : t.repeat.repeat(t.times));

/** The vectors' account address, as the fake's (in the same case). */
const own = (address: string): string =>
  address.replace(new RegExp(vectors.main.replace(/[.]/g, "\\."), "i"), (m) =>
    m === m.toLowerCase() ? FAKE_MAILBOX.email : FAKE_MAILBOX.email.toUpperCase(),
  );

/** The fields of the fake's answer: [] when it saved. */
async function fieldsOf(c: Case): Promise<unknown> {
  const fake = new FakeServer({ start: "signedOut" });
  const { auth, mail } = fake;
  await auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  const versionNow = async () => (await mail.vacation?.("a1"))?.version ?? "";
  if (c.storedZone) {
    const stored = await mail.saveVacation?.("a1", {
      version: await versionNow(),
      timeZone: c.storedZone,
      vacation: {
        enabled: true,
        startDate: "2026-07-01",
        endDate: "2026-07-14",
        subject: "Away",
        message: "I am away.",
        days: 7,
        addresses: [],
      },
    });
    expect(stored?.outcome).toBe("saved");
  }
  const vacation: VacationInputWire = {
    ...c.vacation,
    subject: text(c.vacation.subject),
    message: text(c.vacation.message),
    addresses: c.vacation.addresses.map(own),
  };
  try {
    const saved = await mail.saveVacation?.("a1", {
      version: c.version ?? (await versionNow()),
      timeZone: c.timeZone === null ? null : text(c.timeZone),
      vacation,
    });
    expect(saved?.outcome).toBe("saved");
    return [];
  } catch (e) {
    expect(e).toMatchObject({ status: 422, code: "validation_failed" });
    return (e as { fields: { field: string; code: string; message: string }[] }).fields.map(
      ({ field, code, message }) => ({ field, code, message }),
    );
  }
}

describe("the fake's vacation reply checks are the server's", () => {
  it("has cases", () => {
    expect(vectors.cases.length).toBeGreaterThan(20);
  });
  for (const c of vectors.cases)
    it(c.name, async () => {
      expect(await fieldsOf(c)).toEqual(c.fields);
    });
});
