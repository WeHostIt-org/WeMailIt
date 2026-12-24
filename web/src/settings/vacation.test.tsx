/**
 * Settings → Vacation Reply and its bar in the mail window
 * (design/mockups/vacation-reply.html): the checks and words of the model, the page (one
 * Save, Off keeps the text, the checks before saving, the server cases) and Turn Off with
 * Undo.
 */

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useLayoutEffect, useRef } from "react";
import { describe, expect, it, vi } from "vitest";

import {
  ApiError,
  FieldsError,
  type VacationReplyWire,
  type VacationSaveRequestWire,
  type VacationSaveResultWire,
  type VacationWire,
} from "../api/types.ts";
import {
  barWords,
  CONTROL_IN_MESSAGE,
  CONTROL_IN_SUBJECT,
  countText,
  draftOf,
  inputOf,
  msToNextDay,
  navTag,
  phaseOf,
  sameReply,
  statusWords,
  suggestedSubject,
  validate,
  whenLine,
  type VacationClient,
} from "./vacationModel.ts";
import { VacationPage } from "./VacationPage.tsx";
import { VacationBars, VacationNote } from "./VacationBars.tsx";
import { useVacationSummary } from "./vacationSummary.ts";
import { WebSettings } from "./WebSettings.tsx";

const HOST = "mail.example.test";
const ME = "kim@example.test";
/** "Today" is Friday 27 November 2026, as in the mockup. */
const NOW = new Date("2026-11-27T12:00:00Z");
const now = () => NOW;
const ZONE = "Europe/Berlin";
const LIMITS = {
  maxSubjectChars: 150,
  maxMessageChars: 4000,
  minDays: 1,
  maxDays: 30,
  defaultDays: 7,
};

const REPLY: VacationReplyWire = {
  enabled: true,
  startDate: "2026-12-21",
  endDate: "2027-01-03",
  timeZone: ZONE,
  subject: "Away Until 4 January",
  message: "Hello,\n\nI am away and read mail from 4 January.\nKim",
  days: 7,
  addresses: [ME],
};

function view(over: Partial<VacationWire> = {}): VacationWire {
  return {
    accountId: "a1",
    host: HOST,
    port: 4190,
    customServer: false,
    status: "ready",
    version: "v1",
    supported: true,
    dates: true,
    editable: true,
    vacation: null,
    code: null,
    madeElsewhere: null,
    found: null,
    mainAddress: ME,
    addresses: [ME],
    limits: LIMITS,
    ...over,
  };
}

function stub(
  reads: (VacationWire | Error)[] = [view()],
  save?: (req: VacationSaveRequestWire) => Promise<VacationSaveResultWire>,
) {
  const requests: VacationSaveRequestWire[] = [];
  let read = 0;
  let version = 1;
  // Like the server: `timeZone: null` keeps the stored zone.
  let storedZone: string | null = null;
  const c: VacationClient = {
    accounts: vi.fn(() => Promise.resolve([{ id: "a1", email: ME, displayName: "Kim" }])),
    vacation: vi.fn(() => {
      const v = reads[Math.min(read, reads.length - 1)] ?? view();
      read += 1;
      if (!(v instanceof Error)) storedZone = v.vacation?.timeZone ?? null;
      return v instanceof Error ? Promise.reject(v) : Promise.resolve(v);
    }),
    saveVacation: vi.fn((_id: string, req: VacationSaveRequestWire) => {
      requests.push(req);
      if (save) return save(req);
      version += 1;
      const dated = req.vacation.startDate !== null;
      storedZone = dated ? (req.timeZone ?? storedZone) : null;
      return Promise.resolve({
        outcome: "saved" as const,
        vacation: view({
          version: `v${String(version)}`,
          vacation: {
            ...req.vacation,
            timeZone: storedZone,
          },
          code: `vacation :days ${String(req.vacation.days)}`,
        }),
        warnings: false,
        missingExtensions: [],
        overQuota: false,
      });
    }),
  };
  return { c, requests };
}

const result = (over: Partial<VacationSaveResultWire>): VacationSaveResultWire => ({
  outcome: "saved",
  vacation: null,
  warnings: false,
  missingExtensions: [],
  overQuota: false,
  ...over,
});

/**
 * With fake timers only (`vi.useFakeTimers()`, nothing advancing by itself): moves the fake
 * clock on by `ms` and lets the stub's promises settle. No real time passes, so a slow
 * machine cannot make a test late.
 */
async function settle(ms = 0) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
  for (let i = 0; i < 5; i += 1)
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
}

function renderPage(c: VacationClient, props: Partial<Parameters<typeof VacationPage>[0]> = {}) {
  return render(<VacationPage client={c} now={now} zone={ZONE} {...props} />);
}

describe("the vacation model", () => {
  const draft = (over: Partial<ReturnType<typeof draftOf>> = {}) => ({
    ...draftOf(view({ vacation: REPLY })),
    ...over,
  });

  it("checks what is on, and holds Off only to the limits", () => {
    expect(validate(draft(), LIMITS, "2026-11-27")).toEqual({});
    const empty = validate(draft({ subject: " ", message: "" }), LIMITS, "2026-11-27");
    expect(empty.subject).toBe("Write a subject for the reply.");
    expect(empty.message).toBe("Write the message people get. An empty reply is never sent.");
    // Off: a half-written text is kept.
    expect(
      validate(draft({ enabled: false, subject: "", message: "" }), LIMITS, "2026-11-27"),
    ).toEqual({});
    const long = validate(
      draft({ enabled: false, subject: "x".repeat(151), message: "y".repeat(4312) }),
      LIMITS,
      "2026-11-27",
    );
    expect(long.subject).toBe("The subject is 151 characters. Keep it to 150 or fewer.");
    expect(long.message).toBe(
      "The message is 4,312 characters. Keep it to 4,000 or fewer (312 too many).",
    );
    expect(validate(draft({ days: "0" }), LIMITS, "2026-11-27").days).toBe(
      "Choose a whole number of days from 1 to 30.",
    );
    expect(validate(draft({ days: "2.5" }), LIMITS, "2026-11-27").days).toBeDefined();
    expect(validate(draft({ subject: "Away\tnow" }), LIMITS, "2026-11-27").subject).toContain(
      "control characters",
    );
  });

  it("checks the days: both, in order, and not already past", () => {
    const t = "2026-11-27";
    expect(validate(draft({ endDate: "" }), LIMITS, t).endDate).toBe(
      "Choose the last day, or untick Only Between These Dates.",
    );
    expect(validate(draft({ endDate: "2026-12-14" }), LIMITS, t, "2026").endDate).toBe(
      "The last day is before the first day. Choose Monday 21 December or later.",
    );
    expect(
      validate(draft({ startDate: "2026-11-01", endDate: "2026-11-20" }), LIMITS, t, "2026")
        .endDate,
    ).toBe("The last day, Friday 20 November, has already passed. Choose a later day.");
    // Unticked: the days are not sent at all.
    const off = draft({ useDates: false, startDate: "", endDate: "" });
    expect(validate(off, LIMITS, t)).toEqual({});
    expect(inputOf(off, ME)).toMatchObject({ startDate: null, endDate: null, addresses: [ME] });
  });

  it("says in words when replies go out", () => {
    const opts = { saved: true, noDates: false, thisYear: "2026" };
    expect(whenLine(draft({ enabled: false }), "2026-11-27", opts).tag).toBe("Off");
    expect(whenLine(draft(), "2026-11-27", opts)).toMatchObject({
      tag: "On, Starts 21 Dec",
      lead: "Replies start on Monday 21 December",
    });
    expect(whenLine(draft(), "2026-12-28", opts).tag).toBe("On, Sending Now");
    expect(whenLine(draft(), "2027-01-05", opts)).toMatchObject({ tag: "Ended", tone: "warn" });
    expect(whenLine(draft({ useDates: false }), "2026-11-27", opts).lead).toBe(
      "Replies are being sent now, until you turn this off.",
    );
    expect(countText(182, 4000)).toBe("182 Of 4,000 Characters");
    expect(countText(4312, 4000)).toBe("4,312 Of 4,000 Characters, 312 Too Many");
    expect(suggestedSubject("2027-01-03")).toBe("Away Until 4 January");
  });

  it("knows the phase in the reply's own time zone, and the words of the bar", () => {
    expect(phaseOf(null, NOW)).toBe("off");
    expect(phaseOf(REPLY, NOW)).toBe("later");
    expect(phaseOf(REPLY, new Date("2026-12-28T10:00:00Z"))).toBe("now");
    // 3 January 23:30 in Berlin is still the last day there.
    expect(phaseOf(REPLY, new Date("2027-01-03T22:30:00Z"))).toBe("now");
    expect(phaseOf(REPLY, new Date("2027-01-03T23:30:00Z"))).toBe("ended");
    expect(phaseOf({ ...REPLY, startDate: null, endDate: null }, NOW)).toBe("open");
    const v = view({ vacation: REPLY });
    expect(barWords(v, new Date("2026-12-28T10:00:00Z"))?.text).toBe(
      "Replies are being sent until the end of Sunday 3 January 2027.",
    );
    expect(barWords(v, new Date("2027-01-05T10:00:00Z"))?.lead).toBe("Vacation Reply Has Ended");
    expect(barWords(view({ vacation: { ...REPLY, enabled: false } }), NOW)).toBeNull();
    const two = [v, view({ accountId: "a2", vacation: REPLY })];
    expect(statusWords(two, NOW)).toBe("Vacation Reply On For 2 Accounts");
    expect(statusWords([v], NOW)).toBe("Vacation Reply On");
    expect(statusWords([view()], NOW)).toBeNull();
    expect(navTag([v], new Date("2027-01-05T10:00:00Z"))).toBe("Ended");
    // A reply that could not be checked is never left out of the status line.
    expect(statusWords([view()], NOW, 1)).toBe("Vacation Reply Not Checked");
    expect(statusWords([v], NOW, 1)).toBe("Vacation Reply On");
  });

  it("checks as the server does: C1 control characters, every problem at once", () => {
    const t = "2026-11-27";
    // U+0085 and U+009B are control characters to the server (Rust's char::is_control).
    expect(validate(draft({ subject: "Away\u0085" }), LIMITS, t).subject).toBe(CONTROL_IN_SUBJECT);
    expect(validate(draft({ message: "Back\u009bsoon" }), LIMITS, t).message).toBe(
      CONTROL_IN_MESSAGE,
    );
    expect(validate(draft({ message: "Line one\nLine two" }), LIMITS, t)).toEqual({});
    const all = validate(
      draft({ subject: "", message: " ", days: "31", startDate: "", endDate: "" }),
      LIMITS,
      t,
    );
    expect(Object.keys(all).sort()).toEqual(
      ["days", "endDate", "message", "startDate", "subject"].sort(),
    );
    expect(validate(draft({ subject: "x".repeat(150) }), LIMITS, t)).toEqual({});
    expect(validate(draft({ days: "1" }), LIMITS, t)).toEqual({});
    expect(validate(draft({ days: "30" }), LIMITS, t)).toEqual({});
  });

  it("checks the days only while the reply is on, as the server does", () => {
    const t = "2026-11-27";
    const off = { enabled: false };
    // Off: one day only (the server drops it), or the days reversed (the server keeps them).
    expect(validate(draft({ ...off, endDate: "" }), LIMITS, t)).toEqual({});
    expect(validate(draft({ ...off, endDate: "2026-12-14" }), LIMITS, t)).toEqual({});
    expect(
      validate(draft({ ...off, startDate: "2026-11-01", endDate: "2026-11-20" }), LIMITS, t),
    ).toEqual({});
    // On: both are checked.
    expect(validate(draft({ endDate: "2026-12-14" }), LIMITS, t).endDate).toBeDefined();
  });

  it("knows when the next day starts in a zone, and which replies are the same", () => {
    // 23:59:50 in Berlin (UTC+1 in December): the next day starts 10 seconds later.
    const ms = msToNextDay("Europe/Berlin", new Date("2026-12-20T22:59:50Z"));
    expect(ms).toBeGreaterThanOrEqual(10_000);
    expect(ms).toBeLessThanOrEqual(11_000);
    expect(sameReply(REPLY, { ...REPLY, addresses: [ME.toUpperCase()] })).toBe(true);
    expect(sameReply(REPLY, { ...REPLY, subject: "Other" })).toBe(false);
    expect(sameReply(REPLY, { ...REPLY, enabled: false })).toBe(false);
    expect(sameReply(null, null)).toBe(true);
  });
});

describe("Settings → Vacation Reply", () => {
  it("starts Off with the defaults; one Save sends the switch, the days and the text", async () => {
    const onSaved = vi.fn();
    const { c, requests } = stub();
    renderPage(c, { onSaved });
    const sw = await screen.findByRole("switch", { name: "Send A Vacation Reply" });
    expect(sw).toHaveAttribute("aria-checked", "false");
    expect(screen.getByText("Off.")).toBeInTheDocument();
    expect(screen.getByLabelText("Reply At Most Once Every")).toHaveValue(7);
    // Nothing is sent while the form changes.
    fireEvent.click(sw);
    fireEvent.change(screen.getByLabelText("First Day"), { target: { value: "2026-12-21" } });
    fireEvent.change(screen.getByLabelText("Last Day"), { target: { value: "2027-01-03" } });
    expect(screen.getByLabelText("Subject")).toHaveValue("Away Until 4 January");
    fireEvent.change(screen.getByLabelText(/^Message/), {
      target: { value: "Hello,\r\nI am away." },
    });
    expect(screen.getByText("Changes Not Saved Yet")).toBeInTheDocument();
    expect(c.saveVacation).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await screen.findByText(`Saved On ${HOST}`);
    expect(requests).toEqual([
      {
        version: "v1",
        timeZone: ZONE,
        vacation: {
          enabled: true,
          startDate: "2026-12-21",
          endDate: "2027-01-03",
          subject: "Away Until 4 January",
          message: "Hello,\nI am away.",
          days: 7,
          addresses: [ME],
        },
      },
    ]);
    expect(onSaved).toHaveBeenCalledTimes(1);
    expect(screen.getByText("Replies start on Monday 21 December")).toBeInTheDocument();
  });

  it("Off keeps the text: it is saved switched off", async () => {
    const { c, requests } = stub([view({ vacation: REPLY })]);
    renderPage(c);
    fireEvent.click(await screen.findByRole("switch", { name: "Send A Vacation Reply" }));
    expect(screen.getByText(/Your text below is kept for next time/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await screen.findByText(`Saved On ${HOST}`);
    expect(requests[0]?.vacation).toMatchObject({
      enabled: false,
      subject: REPLY.subject,
      message: REPLY.message,
      startDate: REPLY.startDate,
    });
  });

  it("checks before saving: a summary with links, each field marked, nothing sent", async () => {
    const { c } = stub([view({ vacation: REPLY })]);
    renderPage(c);
    await screen.findByRole("switch", { name: "Send A Vacation Reply" });
    fireEvent.change(screen.getByLabelText(/^Message/), { target: { value: "" } });
    fireEvent.change(screen.getByLabelText("Last Day"), { target: { value: "2026-12-14" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    const summary = await screen.findByRole("alert");
    expect(within(summary).getByText("Fix 2 Things Before Saving")).toBeInTheDocument();
    await waitFor(() => {
      expect(summary).toHaveFocus();
    });
    expect(screen.getByLabelText(/^Message/)).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByLabelText("Last Day")).toHaveAttribute("aria-invalid", "true");
    expect(c.saveVacation).not.toHaveBeenCalled();
    fireEvent.click(within(summary).getByRole("button", { name: "Message:" }));
    await waitFor(() => {
      expect(screen.getByLabelText(/^Message/)).toHaveFocus();
    });
    // Fixed fields lose their errors at once.
    fireEvent.change(screen.getByLabelText(/^Message/), { target: { value: "Back soon." } });
    expect(screen.getByLabelText(/^Message/)).not.toHaveAttribute("aria-invalid");
    expect(screen.getByText("Fix 1 Thing Before Saving")).toBeInTheDocument();
  });

  it("shows the server's own field problems where they belong", async () => {
    const { c } = stub([view({ vacation: REPLY })], () =>
      Promise.reject(
        new FieldsError("Some values need attention.", 422, "validation_failed", [
          {
            field: "vacation.subject",
            code: "control_character",
            message: "No control characters.",
          },
          {
            field: "timeZone",
            code: "unknown_zone",
            message: "Choose a time zone WeMailIt knows.",
          },
        ]),
      ),
    );
    renderPage(c);
    await screen.findByRole("switch", { name: "Send A Vacation Reply" });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    const summary = await screen.findByRole("alert");
    expect(within(summary).getByText("No control characters.")).toBeInTheDocument();
    expect(within(summary).getByText("Choose a time zone WeMailIt knows.")).toBeInTheDocument();
    expect(screen.getByLabelText("Subject")).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByText("Not Saved")).toBeInTheDocument();
  });

  it("a save refused says what still runs; changed elsewhere loads the new version and keeps the form", async () => {
    let n = 0;
    const { c, requests } = stub(
      [view({ vacation: REPLY }), view({ vacation: REPLY, version: "v7" })],
      () => {
        n += 1;
        return Promise.resolve(
          n === 1 ? result({ outcome: "not_accepted" }) : result({ outcome: "changed_elsewhere" }),
        );
      },
    );
    renderPage(c);
    await screen.findByRole("switch", { name: "Send A Vacation Reply" });
    fireEvent.change(screen.getByLabelText("Subject"), { target: { value: "Back On Monday" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    const refused = await screen.findByRole("alert");
    expect(
      within(refused).getByText("Not Saved: The Mail Server Did Not Accept The Vacation Reply"),
    ).toBeInTheDocument();
    expect(
      within(refused).getByText(/Your vacation reply is still on, as before\./),
    ).toBeInTheDocument();
    fireEvent.click(within(refused).getByRole("button", { name: "Try Again" }));
    const changed = await screen.findByText(
      "The Vacation Reply Changed On The Server While You Were Editing",
    );
    fireEvent.click(
      within(changed.closest("[role=alert]") as HTMLElement).getByRole("button", {
        name: "Load The New Version",
      }),
    );
    await waitFor(() => {
      expect(screen.queryByRole("alert")).toBeNull();
    });
    expect(screen.getByLabelText("Subject")).toHaveValue("Back On Monday");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(requests).toHaveLength(3);
    });
    expect(requests[2]?.version).toBe("v7");
  });

  it("without the date features the days are greyed with the reason", async () => {
    const { c } = stub([view({ dates: false })]);
    renderPage(c);
    await screen.findByText("This Mail Server Cannot Check Dates");
    expect(screen.getByLabelText("Only Between These Dates")).toBeDisabled();
    expect(screen.getByLabelText("First Day")).toBeDisabled();
    expect(screen.getByLabelText("Last Day")).toBeDisabled();
  });

  it("a server without vacation replies says so, with Try Again and Back To Mail only", async () => {
    const onBackToMail = vi.fn();
    const { c } = stub([view({ supported: false })]);
    renderPage(c, { onBackToMail });
    await screen.findByRole("heading", { name: "This Mail Server Cannot Send Vacation Replies" });
    expect(screen.queryByRole("switch")).toBeNull();
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
    // As in the mockup: Try Again is secondary, Back To Mail a ghost button.
    expect(screen.getByRole("button", { name: "Try Again" })).toHaveClass("btn-secondary");
    fireEvent.click(screen.getByRole("button", { name: "Back To Mail" }));
    expect(onBackToMail).toHaveBeenCalledTimes(1);
  });

  it("keeps the days in the zone the reply was saved with, not this device's", async () => {
    // 02:00 UTC on 21 December: already the first day in Berlin, still 20 December in New York.
    const at = () => new Date("2026-12-21T02:00:00Z");
    const { c, requests } = stub([view({ vacation: REPLY })]);
    renderPage(c, { now: at, zone: "America/New_York" });
    await screen.findByRole("switch", { name: "Send A Vacation Reply" });
    // The page agrees with the bar, the status line and the tag (all in Berlin).
    expect(screen.getByText("On, Sending Now")).toBeInTheDocument();
    expect(phaseOf(REPLY, at())).toBe("now");
    expect(
      screen.getByText(
        "Days in Europe/Berlin, the time zone this reply was saved with. This device uses America/New_York; the days stay in Europe/Berlin.",
      ),
    ).toBeInTheDocument();
    // A small change keeps the saved zone: no zone is named (null keeps the stored one).
    fireEvent.change(screen.getByLabelText("Subject"), { target: { value: "Back On Monday" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(requests).toHaveLength(1);
    });
    expect(requests[0]?.timeZone).toBeNull();
    // New days in a known stored zone stay in it too.
    fireEvent.change(screen.getByLabelText("Last Day"), { target: { value: "2027-01-10" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(requests).toHaveLength(2);
    });
    expect(requests[1]?.timeZone).toBeNull();
  });

  it("a stored zone this version does not know is kept, said in words, and blocks nothing", async () => {
    const mars = { ...REPLY, timeZone: "Mars/Olympus", timeZoneKnown: false };
    const { c, requests } = stub([view({ vacation: mars })]);
    renderPage(c, { zone: "America/New_York" });
    await screen.findByText("The Time Zone Of These Days Is Not Known Here");
    expect(
      screen.getByText(
        "The days were saved in the time zone Mars/Olympus, which this version of WeMailIt does not know. They are kept as saved: you can still change the text or turn the reply off. Days you choose anew are saved in your time zone, America/New_York.",
      ),
    ).toBeInTheDocument();
    // Turning it off is a save like any other: no zone named, so the server keeps it.
    fireEvent.click(screen.getByRole("switch", { name: "Send A Vacation Reply" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(requests).toHaveLength(1);
    });
    expect(requests[0]).toMatchObject({ timeZone: null, vacation: { enabled: false } });
  });

  it("new days for a stored zone this version does not know go into this device's zone", async () => {
    const mars = { ...REPLY, timeZone: "Mars/Olympus", timeZoneKnown: false };
    const { c, requests } = stub([view({ vacation: mars })]);
    renderPage(c, { zone: "America/New_York" });
    await screen.findByText("The Time Zone Of These Days Is Not Known Here");
    fireEvent.change(screen.getByLabelText("Last Day"), { target: { value: "2027-01-10" } });
    expect(
      screen.getByText(
        "The days were saved in the time zone Mars/Olympus, which this version of WeMailIt does not know. The days you choose now are saved in your time zone, America/New_York.",
      ),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(requests).toHaveLength(1);
    });
    expect(requests[0]?.timeZone).toBe("America/New_York");
  });

  it("a reply never saved uses this device's zone", async () => {
    const { c, requests } = stub();
    renderPage(c, { zone: "America/New_York" });
    fireEvent.click(await screen.findByRole("switch", { name: "Send A Vacation Reply" }));
    fireEvent.change(screen.getByLabelText("First Day"), { target: { value: "2026-12-21" } });
    fireEvent.change(screen.getByLabelText("Last Day"), { target: { value: "2027-01-03" } });
    fireEvent.change(screen.getByLabelText(/^Message/), { target: { value: "Away." } });
    expect(screen.getByText("Days in your time zone, America/New_York.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(requests).toHaveLength(1);
    });
    expect(requests[0]?.timeZone).toBe("America/New_York");
  });

  it("Off saves a half-chosen pair of days, as the server allows", async () => {
    const { c, requests } = stub([view({ vacation: REPLY })]);
    renderPage(c);
    fireEvent.click(await screen.findByRole("switch", { name: "Send A Vacation Reply" }));
    fireEvent.change(screen.getByLabelText("Last Day"), { target: { value: "" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(requests).toHaveLength(1);
    });
    expect(screen.queryByRole("alert")).toBeNull();
    expect(requests[0]?.vacation).toMatchObject({ enabled: false, endDate: null });
  });

  it("the summary's Answer Mail Sent To link moves focus to the addresses", async () => {
    const { c } = stub([view({ vacation: REPLY })], () =>
      Promise.reject(
        new FieldsError("Some values need attention.", 422, "validation_failed", [
          {
            field: "vacation.addresses",
            code: "unknown_address",
            message: "WeMailIt only answers for this account's own addresses.",
          },
        ]),
      ),
    );
    renderPage(c);
    await screen.findByRole("switch", { name: "Send A Vacation Reply" });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    const summary = await screen.findByRole("alert");
    fireEvent.click(within(summary).getByRole("button", { name: "Answer Mail Sent To:" }));
    await waitFor(() => {
      expect(screen.getByRole("group", { name: "Answer Mail Sent To" })).toHaveFocus();
    });
  });

  it("the preview's From line names the account's owner", async () => {
    const { c } = stub([view({ vacation: REPLY })]);
    renderPage(c);
    await screen.findByRole("switch", { name: "Send A Vacation Reply" });
    expect(screen.getByText("Kim <the address the mail was sent to>")).toBeInTheDocument();
  });

  it("the when line moves on at midnight without a click", async () => {
    vi.useFakeTimers();
    try {
      // 23:59:50 on 20 December in Berlin; the reply starts on the 21st.
      vi.setSystemTime(new Date("2026-12-20T22:59:50Z"));
      const { c } = stub([view({ vacation: REPLY })]);
      render(<VacationPage client={c} zone={ZONE} />);
      await settle();
      expect(screen.getByText("On, Starts 21 Dec")).toBeInTheDocument();
      await settle(15_000);
      expect(screen.getByText("On, Sending Now")).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("a reply made elsewhere is only shown", async () => {
    const { c } = stub([
      view({
        editable: false,
        madeElsewhere: {
          scriptName: "sogo",
          reason: "not_wemailit",
          forwardsMail: false,
          text: 'require ["vacation"];\r\nvacation :days 5 "Back soon.";',
        },
        found: {
          readable: true,
          subject: "Out Of Office",
          days: 5,
          addresses: [],
          message: "Back soon.",
        },
      }),
    ]);
    renderPage(c);
    await screen.findByText("This Vacation Reply Was Made Elsewhere");
    const block = screen.getByRole("region", { name: "Vacation Reply In Script “sogo”" });
    expect(within(block).getByText("On")).toHaveClass("tag-on");
    expect(within(block).getByText("Read Only")).toBeInTheDocument();
    expect(screen.getByText("Out Of Office")).toBeInTheDocument();
    expect(screen.getByText("5 days to the same sender")).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Send A Vacation Reply" })).toBeDisabled();
    expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Show Script Text" }));
    expect(screen.getByLabelText("Script text, read-only").textContent).toContain(":days 5");
  });

  it("a single sign-on session without a mailbox gets Sign Out and Back To Mail", async () => {
    const onSignInWithMail = vi.fn();
    const onBackToMail = vi.fn();
    const { c } = stub([new ApiError("No.", 403, "forbidden")]);
    renderPage(c, { session: "single_sign_on", onSignInWithMail, onBackToMail });
    await screen.findByRole("heading", { name: "Vacation Reply Needs Your Mail Account" });
    expect(screen.getByText(/no mailbox is connected to your account/)).toBeInTheDocument();
    // Mailbox Login refuses someone linked to single sign-on, so it is not suggested.
    expect(screen.queryByText(/Mailbox Login/)).toBeNull();
    const signIn = screen.getByRole("button", { name: "Sign Out" });
    expect(signIn).toHaveClass("btn-primary");
    fireEvent.click(signIn);
    expect(onSignInWithMail).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "Back To Mail" }));
    expect(onBackToMail).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("switch")).toBeNull();
  });

  it("is in the web Settings menu with its On tag, and opens for the account asked for", async () => {
    const sync = {
      syncSettings: vi.fn(() => new Promise<never>(() => {})),
      setSyncSettings: vi.fn(() => new Promise<never>(() => {})),
    };
    const { c } = stub([view({ vacation: REPLY })]);
    render(
      <WebSettings
        client={sync}
        vacation={c}
        vacationTag="On"
        startPage="vacation"
        startAccountId="a1"
        onBack={() => {}}
      />,
    );
    const nav = screen.getByRole("navigation", { name: "Settings" });
    const item = within(nav).getByRole("button", { name: /Vacation Reply/ });
    expect(item.textContent).toBe("Vacation ReplyOn");
    expect(item).toHaveAttribute("aria-current", "page");
    await screen.findByRole("switch", { name: "Send A Vacation Reply" });
    expect(c.vacation).toHaveBeenCalledWith("a1");
  });
});

const SENDING = new Date("2026-12-28T10:00:00Z");

function Bars({
  client,
  at = () => SENDING,
  phone,
}: {
  client: VacationClient;
  at?: () => Date;
  phone?: boolean;
}) {
  const summary = useVacationSummary(client, [{ id: "a1", address: ME }], at);
  return (
    <>
      <p data-testid="status">{summary.status ?? "none"}</p>
      <VacationBars summary={summary} accountId="a1" onEdit={() => {}} phone={phone} />
      <VacationNote summary={summary} />
    </>
  );
}

const barRegion = () => screen.findByRole("region", { name: `Vacation Reply For ${ME}` });

describe("the vacation bar in the mail window", () => {
  it("Turn Off saves at once, keeps the text, and Undo turns it on again", async () => {
    const { c, requests } = stub([view({ vacation: REPLY })]);
    render(<Bars client={c} />);
    const bar = await screen.findByRole("region", { name: `Vacation Reply For ${ME}` });
    expect(bar.textContent).toContain("Replies are being sent until the end of Sunday 3 January");
    expect(screen.getByTestId("status").textContent).toBe("Vacation Reply On");
    // It cannot be closed: only Edit and Turn Off.
    expect(
      within(bar)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Edit", "Turn Off"]);
    fireEvent.click(within(bar).getByRole("button", { name: "Turn Off" }));
    await screen.findByText("Vacation Reply Turned Off. Your text is kept for next time.");
    expect(requests[0]).toMatchObject({
      version: "v1",
      vacation: { enabled: false, message: REPLY.message, subject: REPLY.subject },
    });
    expect(screen.queryByRole("region", { name: `Vacation Reply For ${ME}` })).toBeNull();
    expect(screen.getByTestId("status").textContent).toBe("none");
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    await screen.findByRole("region", { name: `Vacation Reply For ${ME}` });
    expect(requests[1]).toMatchObject({ version: "v2", vacation: { enabled: true } });
  });

  it("Turn Off at the very moment the bar appears (before React's effects) is not lost", async () => {
    const { c, requests } = stub([view({ vacation: REPLY })]);
    function Eager() {
      const summary = useVacationSummary(c, [{ id: "a1", address: ME }], () => SENDING);
      const done = useRef(false);
      const shown = summary.views.length > 0;
      // A layout effect runs in the commit that first shows the reply, before any passive
      // effect: the same moment as a click that comes right after the bar is painted.
      useLayoutEffect(() => {
        if (!shown || done.current) return;
        done.current = true;
        summary.turnOff("a1");
      });
      return <VacationNote summary={summary} />;
    }
    render(<Eager />);
    await screen.findByText("Vacation Reply Turned Off. Your text is kept for next time.");
    expect(requests).toHaveLength(1);
    expect(requests[0]).toMatchObject({ version: "v1", vacation: { enabled: false } });
  });

  it("focus goes to Undo after Turn Off and back to Turn Off after Undo; the note's words stand alone", async () => {
    const { c } = stub([view({ vacation: REPLY })]);
    render(<Bars client={c} />);
    const bar = await barRegion();
    const turnOff = within(bar).getByRole("button", { name: "Turn Off" });
    turnOff.focus();
    fireEvent.click(turnOff);
    const undo = await screen.findByRole("button", { name: "Undo" });
    await waitFor(() => {
      expect(undo).toHaveFocus();
    });
    // The live region holds the words only, never the buttons.
    const live = screen
      .getAllByRole("status")
      .find((s) => s.textContent === "Vacation Reply Turned Off. Your text is kept for next time.");
    expect(live).toBeDefined();
    expect(within(live as HTMLElement).queryAllByRole("button")).toHaveLength(0);
    fireEvent.click(undo);
    const again = await barRegion();
    await waitFor(() => {
      expect(within(again).getByRole("button", { name: "Turn Off" })).toHaveFocus();
    });
  });

  it("Undo is there until 10 seconds have passed, and gone after", async () => {
    // Fake timers throughout: only the fake clock moves, so machine load cannot matter.
    vi.useFakeTimers();
    try {
      const { c } = stub([view({ vacation: REPLY })]);
      render(<Bars client={c} />);
      await settle();
      const bar = screen.getByRole("region", { name: `Vacation Reply For ${ME}` });
      fireEvent.click(within(bar).getByRole("button", { name: "Turn Off" }));
      await settle();
      expect(screen.getByRole("button", { name: "Undo" })).toBeInTheDocument();
      await settle(9_900);
      expect(screen.getByRole("button", { name: "Undo" })).toBeInTheDocument();
      await settle(200);
      expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("an ended reply says so and is never turned off unasked", async () => {
    const ended = { ...REPLY, startDate: "2026-12-01", endDate: "2026-12-20" };
    const { c } = stub([view({ vacation: ended })]);
    render(<Bars client={c} />);
    const bar = await barRegion();
    expect(bar.textContent).toContain("Vacation Reply Has Ended");
    expect(screen.getByTestId("status").textContent).toBe("Vacation Reply Ended");
    expect(c.saveVacation).not.toHaveBeenCalled();
  });

  it("Turn Off after a change elsewhere reads the reply again and tries once more", async () => {
    let n = 0;
    const { c, requests } = stub(
      [view({ vacation: REPLY }), view({ vacation: REPLY, version: "v5" })],
      (req) => {
        n += 1;
        if (n === 1) return Promise.resolve(result({ outcome: "changed_elsewhere" }));
        return Promise.resolve(
          result({
            vacation: view({
              version: "v6",
              vacation: { ...REPLY, ...req.vacation, timeZone: req.timeZone },
            }),
          }),
        );
      },
    );
    render(<Bars client={c} />);
    const bar = await barRegion();
    fireEvent.click(within(bar).getByRole("button", { name: "Turn Off" }));
    await screen.findByRole("button", { name: "Undo" });
    expect(c.vacation).toHaveBeenCalledTimes(2);
    expect(requests.map((r) => r.version)).toEqual(["v1", "v5"]);
    expect(screen.queryByRole("region", { name: `Vacation Reply For ${ME}` })).toBeNull();
  });

  it("Turn Off after the reply itself changed elsewhere says so in the bar's own words", async () => {
    const changed = { ...REPLY, subject: "Changed In SOGo" };
    const { c, requests } = stub(
      [view({ vacation: REPLY }), view({ vacation: changed, version: "v5" })],
      () => Promise.resolve(result({ outcome: "changed_elsewhere" })),
    );
    render(<Bars client={c} />);
    const bar = await barRegion();
    fireEvent.click(within(bar).getByRole("button", { name: "Turn Off" }));
    await screen.findByText(
      "Not turned off: The vacation reply was changed on the server in the meantime. It was read again; check it in the bar and try again.",
    );
    // Nothing about editing, no second save, and the bar shows what is there now.
    expect(screen.queryByText(/While You Were Editing/)).toBeNull();
    expect(requests).toHaveLength(1);
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    expect(await barRegion()).toBeInTheDocument();
  });

  it("Turn Off that fails keeps the bar, and the next Turn Off can work", async () => {
    let n = 0;
    const { c, requests } = stub([view({ vacation: REPLY })], (req) => {
      n += 1;
      if (n === 1) return Promise.reject(new Error("The server did not answer."));
      return Promise.resolve(
        result({ vacation: view({ version: "v2", vacation: { ...REPLY, ...req.vacation } }) }),
      );
    });
    render(<Bars client={c} />);
    let bar = await barRegion();
    fireEvent.click(within(bar).getByRole("button", { name: "Turn Off" }));
    await screen.findByText("Not turned off: The server did not answer.");
    bar = await barRegion();
    fireEvent.click(within(bar).getByRole("button", { name: "Turn Off" }));
    await screen.findByRole("button", { name: "Undo" });
    expect(requests).toHaveLength(2);
  });

  it("Undo that is refused says so and leaves the reply off", async () => {
    let n = 0;
    const { c } = stub([view({ vacation: REPLY })], (req) => {
      n += 1;
      if (n === 1)
        return Promise.resolve(
          result({ vacation: view({ version: "v2", vacation: { ...REPLY, ...req.vacation } }) }),
        );
      return Promise.resolve(result({ outcome: "not_accepted" }));
    });
    render(<Bars client={c} />);
    const bar = await barRegion();
    fireEvent.click(within(bar).getByRole("button", { name: "Turn Off" }));
    fireEvent.click(await screen.findByRole("button", { name: "Undo" }));
    await screen.findByText(
      "Not turned on again: The Mail Server Did Not Accept The Vacation Reply.",
    );
    expect(screen.queryByRole("region", { name: `Vacation Reply For ${ME}` })).toBeNull();
    expect(screen.getByTestId("status").textContent).toBe("none");
  });

  it("a read that fails or is rate-limited shows Could Not Be Checked with Retry, never nothing", async () => {
    const { c } = stub([
      new ApiError("Too many requests.", 429, "rate_limited"),
      view({ vacation: REPLY }),
    ]);
    render(<Bars client={c} />);
    const bar = await barRegion();
    expect(bar.textContent).toContain("Vacation Reply Could Not Be Checked");
    expect(bar.textContent).toContain("The mail server was asked too often just now.");
    expect(screen.getByTestId("status").textContent).toBe("Vacation Reply Not Checked");
    fireEvent.click(within(bar).getByRole("button", { name: "Retry" }));
    await waitFor(() => {
      expect(screen.getByTestId("status").textContent).toBe("Vacation Reply On");
    });
    expect((await barRegion()).textContent).toContain("Vacation Reply Is On");
  });

  it("a failed read is tried again by itself after a minute", async () => {
    vi.useFakeTimers();
    try {
      const { c } = stub([new Error("Network down."), view({ vacation: REPLY })]);
      render(<Bars client={c} />);
      await settle();
      expect(screen.getByText("Vacation Reply Could Not Be Checked")).toBeInTheDocument();
      await settle(59_000);
      expect(c.vacation).toHaveBeenCalledTimes(1);
      await settle(2_000);
      expect(screen.getByTestId("status").textContent).toBe("Vacation Reply On");
      expect(c.vacation).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("a filter service that is not there shows nothing for an account without a known reply", async () => {
    const { c } = stub([view({ status: "unavailable", version: null })]);
    render(<Bars client={c} />);
    await waitFor(() => {
      expect(c.vacation).toHaveBeenCalledTimes(1);
    });
    expect(screen.queryByRole("region")).toBeNull();
    expect(screen.getByTestId("status").textContent).toBe("none");
  });

  it("reads each account once, not on every render, and takes a saved reply without reading", async () => {
    const { c } = stub([view({ vacation: REPLY })]);
    function Saver() {
      const summary = useVacationSummary(c, [{ id: "a1", address: ME }], () => SENDING);
      return (
        <>
          <p data-testid="status">{summary.status ?? "none"}</p>
          <button
            type="button"
            onClick={() => {
              summary.saved(view({ version: "v9", vacation: { ...REPLY, enabled: false } }));
            }}
          >
            Saved Elsewhere
          </button>
        </>
      );
    }
    const { rerender } = render(<Saver />);
    await waitFor(() => {
      expect(screen.getByTestId("status").textContent).toBe("Vacation Reply On");
    });
    rerender(<Saver />);
    rerender(<Saver />);
    fireEvent.click(screen.getByRole("button", { name: "Saved Elsewhere" }));
    await waitFor(() => {
      expect(screen.getByTestId("status").textContent).toBe("none");
    });
    expect(c.vacation).toHaveBeenCalledTimes(1);
  });

  it("the bar's words change at midnight in the reply's zone without a re-render", async () => {
    vi.useFakeTimers();
    try {
      // 23:59:50 on 20 December in Berlin; the reply starts on the 21st.
      vi.setSystemTime(new Date("2026-12-20T22:59:50Z"));
      const { c } = stub([view({ vacation: REPLY })]);
      render(<Bars client={c} at={() => new Date()} />);
      await settle();
      const bar = () => screen.getByRole("region", { name: `Vacation Reply For ${ME}` });
      expect(bar().textContent).toContain("It starts on Monday 21 December");
      await settle(15_000);
      expect(bar().textContent).toContain(
        "Replies are being sent until the end of Sunday 3 January",
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it("on the phone: the bold line, the text below it, then Turn Off before Edit", async () => {
    const { c } = stub([view({ vacation: REPLY })]);
    render(<Bars client={c} phone />);
    const bar = await barRegion();
    expect(within(bar).getByText("Vacation Reply Is On").tagName).toBe("STRONG");
    // The account shown is plain, so its address is left out.
    expect(bar.textContent).not.toContain(ME);
    expect(
      within(bar)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Turn Off", "Edit"]);
  });
});
