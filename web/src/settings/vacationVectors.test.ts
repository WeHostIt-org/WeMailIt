/**
 * The form's own checks (`validate` in vacationModel.ts) over the cases the server and the
 * fake are both tested against (api/vacation-validation-vectors.json): the form marks the
 * same fields as the server, and uses the server's very words for control characters and
 * days that are not days. The time zone, the addresses and the version are not form fields
 * (the server alone answers those), and the form's other texts are the mockup's.
 */
import { describe, expect, it } from "vitest";

import vectorsText from "../../../api/vacation-validation-vectors.json?raw";
import {
  CONTROL_IN_MESSAGE,
  CONTROL_IN_SUBJECT,
  hasControl,
  lf,
  validate,
} from "./vacationModel.ts";

type Text = string | { repeat: string; times: number };

interface Case {
  name: string;
  vacation: {
    enabled: boolean;
    startDate: Text | null;
    endDate: Text | null;
    subject: Text;
    message: Text;
    days: number;
    addresses: string[];
  };
  fields: { field: string; code: string; message: string }[];
}

const vectors = JSON.parse(vectorsText) as { main: string; cases: Case[] };
const text = (t: Text) => (typeof t === "string" ? t : t.repeat.repeat(t.times));

const LIMITS = {
  maxSubjectChars: 150,
  maxMessageChars: 4000,
  minDays: 1,
  maxDays: 30,
  defaultDays: 7,
};
/** Before every day in the file, so "already passed" (the mockup's own check) never fires. */
const TODAY = "2026-01-01";

/** The form field each server field is shown on (none: not a field of the form). */
const FORM_FIELD: Record<string, string | undefined> = {
  "vacation.subject": "subject",
  "vacation.message": "message",
  "vacation.days": "days",
  "vacation.startDate": "startDate",
  "vacation.endDate": "endDate",
};

describe("the form's checks against the shared validation vectors", () => {
  it("has the cases", () => {
    expect(vectors.cases.length).toBeGreaterThan(20);
  });

  for (const c of vectors.cases)
    it(c.name, () => {
      const v = c.vacation;
      const start = v.startDate === null ? "" : text(v.startDate);
      const end = v.endDate === null ? "" : text(v.endDate);
      const found = validate(
        {
          enabled: v.enabled,
          useDates: v.startDate !== null || v.endDate !== null,
          startDate: start,
          endDate: end,
          subject: text(v.subject),
          message: text(v.message),
          days: String(v.days),
          addresses: [vectors.main],
        },
        LIMITS,
        TODAY,
      );
      // A problem with the zone, the addresses or the version is answered alone, before
      // the server looks at the text (the form never sends one: those come from the page).
      if (c.fields.every((f) => FORM_FIELD[f.field] === undefined)) return;
      // The form sends line breaks as LF (`lf`), so a lone CR is a line break by the time
      // the server sees it, never a control character.
      const loneCrOnly = !hasControl(lf(text(v.message)), true) && text(v.message).includes("\r");
      if (loneCrOnly) expect(lf(text(v.message))).not.toContain("\r");
      const expected = c.fields.flatMap((f) => {
        const k = FORM_FIELD[f.field];
        if (loneCrOnly && k === "message" && f.code === "control_character") return [];
        return k ? [k] : [];
      });
      expect(Object.keys(found).sort()).toEqual([...new Set(expected)].sort());
      for (const f of c.fields) {
        const k = FORM_FIELD[f.field];
        if (!k) continue;
        if (f.code === "control_character" && found[k] !== undefined)
          expect(found[k]).toBe(k === "subject" ? CONTROL_IN_SUBJECT : CONTROL_IN_MESSAGE);
        if (f.code === "bad_date" || f.code === "no_day") expect(found[k]).toBe(f.message);
      }
    });
});
