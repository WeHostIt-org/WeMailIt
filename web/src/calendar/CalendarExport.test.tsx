import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { mondayOf } from "../api/fakeCalendar.ts";
import type { CalendarExportWire, CalendarWire } from "../api/types.ts";
import { ExportDialog, type ExportCalendar } from "./CalendarExport.tsx";
import { calendarClient, type CalendarClient } from "./calendarClient.ts";
import { CalendarView } from "./CalendarView.tsx";
import { exportedText, plannedExportName, syncedWords } from "./feedWords.ts";

const ZONE = Intl.DateTimeFormat().resolvedOptions().timeZone;

async function signedIn() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  fake.calendar.syncedAt(FAKE_MAILBOX.email, "a1", Math.floor(Date.now() / 1000) - 60);
  const client = calendarClient(fake.mail);
  if (!client) throw new Error("the fake has calendars");
  const monday = new Date(mondayOf(fake.now) * 1000);
  const now = new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + 2, 10, 20);
  return { fake, client, now };
}

function show(client: CalendarClient, now: Date, online = true) {
  render(
    <CalendarView
      client={client}
      phone={false}
      online={online}
      now={() => now}
      weekStart={1}
      hour12={false}
      zone={ZONE}
      pollMs={5}
    />,
  );
}

const loaded = () => screen.findByRole("checkbox", { name: "Personal Calendar" });
const toast = (text: string | RegExp) => screen.findByText(text, { selector: ".cal-toast > span" });
const menuOf = (name: string) => {
  fireEvent.click(screen.getByRole("button", { name: `More For ${name}` }));
  return screen.getByRole("menu");
};

/** What the browser was handed to download. */
let downloads: { name: string; blob: Blob }[] = [];

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

beforeEach(() => {
  localStorage.clear();
  downloads = [];
  const blobs = new Map<string, Blob>();
  let n = 0;
  vi.spyOn(URL, "createObjectURL").mockImplementation((b) => {
    n += 1;
    const url = `blob:test/${String(n)}`;
    blobs.set(url, b as Blob);
    return url;
  });
  vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => undefined);
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
    this: HTMLAnchorElement,
  ) {
    const blob = blobs.get(this.href);
    if (blob) downloads.push({ name: this.download, blob });
  });
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("Export As Calendar File: the words", () => {
  it("names the file after the calendar and the dates", () => {
    expect(plannedExportName("Work", null)).toBe("Work.ics");
    expect(plannedExportName("Work: Plans", { from: "2026-01-01", to: "2026-12-31" })).toBe(
      "Work_ Plans 2026-01-01 to 2026-12-31.ics",
    );
    expect(plannedExportName("  ", null)).toBe("calendar.ics");
  });

  it("says how many events, and how many were left out", () => {
    expect(exportedText("Work.ics", "downloaded", 412, 0)).toBe("Work.ics downloaded: 412 events.");
    expect(exportedText("Work.ics", "saved", 1, 2)).toBe(
      "Work.ics saved: 1 event. 2 events could not be read and were left out.",
    );
    expect(exportedText("Work.ics", "saved", 3, 1)).toBe(
      "Work.ics saved: 3 events. 1 event could not be read and was left out.",
    );
    // The desktop app names the folder it saved in.
    expect(exportedText("Work.ics", "saved", 412, 0, "Downloads")).toBe(
      "Work.ics saved in Downloads: 412 events.",
    );
  });

  it("says when the copy was synced", () => {
    const now = new Date(2026, 11, 4, 15, 0);
    const clock = (d: Date) => `${String(d.getHours())}:${String(d.getMinutes()).padStart(2, "0")}`;
    expect(syncedWords(new Date(2026, 11, 4, 9, 12).getTime() / 1000, clock, now)).toBe(
      "today at 9:12",
    );
    expect(syncedWords(null, clock, now)).toBeNull();
    expect(syncedWords(new Date(2026, 10, 29, 9, 12).getTime() / 1000, clock, now)).toMatch(
      /^on .+ at 9:12$/,
    );
  });
});

describe("Export As Calendar File", () => {
  it("is offered for your calendars and the ones shared with you", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    await loaded();
    const own = menuOf("Personal Calendar");
    expect(
      within(own)
        .getAllByRole("menuitem")
        .map((m) => m.textContent),
    ).toEqual(["Import From File…", "Export As Calendar File…"]);
    fireEvent.keyDown(own, { key: "Escape" });
    // Read only, shared with you: a … holding only Export.
    const shared = menuOf("Company Holidays");
    expect(
      within(shared)
        .getAllByRole("menuitem")
        .map((m) => m.textContent),
    ).toEqual(["Export As Calendar File…"]);
  });

  it("downloads every event as one file, with the warning shown", async () => {
    const { client, now } = await signedIn();
    show(client, now);
    await loaded();
    fireEvent.click(
      within(menuOf("Personal Calendar")).getByRole("menuitem", {
        name: "Export As Calendar File…",
      }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Export “Personal Calendar”" });
    // The warning is read when the dialog opens; focus starts on All Events.
    const warn = document.getElementById(dialog.getAttribute("aria-describedby") ?? "");
    expect(warn?.textContent).toMatch(/^The file holds everything in these events:/);
    expect(document.activeElement).toBe(within(dialog).getByRole("radio", { name: /All Events/ }));
    expect(within(dialog).getByText("Personal Calendar.ics")).toBeTruthy();
    expect(within(dialog).getByText(/saved by your browser/)).toBeTruthy();
    expect(within(dialog).getByText(/^Made from WeMailIt’s copy/)).toBeTruthy();
    expect(within(dialog).getByLabelText<HTMLInputElement>("From").disabled).toBe(true);
    fireEvent.click(within(dialog).getByRole("button", { name: "Export" }));
    await toast(/^Personal Calendar\.ics downloaded: \d+ events?\.$/);
    expect(screen.queryByRole("dialog", { name: /^Export/ })).toBeNull();
    expect(downloads.map((d) => d.name)).toEqual(["Personal Calendar.ics"]);
    const text = await downloads[0]?.blob.text();
    expect(text?.startsWith("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n")).toBe(true);
    expect(text?.match(/BEGIN:VCALENDAR/g)?.length).toBe(1);
  });

  it("says when no event is between the dates, and when there are too many", async () => {
    const { fake, client, now } = await signedIn();
    show(client, now);
    await loaded();
    fireEvent.click(
      within(menuOf("Personal Calendar")).getByRole("menuitem", {
        name: "Export As Calendar File…",
      }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Export “Personal Calendar”" });
    fireEvent.click(within(dialog).getByRole("radio", { name: /Only These Dates/ }));
    fireEvent.change(within(dialog).getByLabelText("From"), { target: { value: "1990-01-01" } });
    fireEvent.change(within(dialog).getByLabelText("To"), { target: { value: "1990-12-31" } });
    expect(within(dialog).getByText("Personal Calendar 1990-01-01 to 1990-12-31.ics")).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "Export" }));
    const none = await within(dialog).findByText("No events between these dates.");
    expect(none.closest("[role=status]")).toBeTruthy();
    expect(downloads).toEqual([]);

    // The last day before the first: Export stays off.
    fireEvent.change(within(dialog).getByLabelText("To"), { target: { value: "1989-12-31" } });
    expect(within(dialog).getByText("Choose a last day on or after the first.")).toBeTruthy();
    expect(within(dialog).getByRole<HTMLButtonElement>("button", { name: "Export" }).disabled).toBe(
      true,
    );

    // Too large: said in the dialog, Only These Dates chosen, focus on From.
    fireEvent.click(within(dialog).getByRole("radio", { name: /All Events/ }));
    fake.calendar.exportTooLargeNext = true;
    fireEvent.click(within(dialog).getByRole("button", { name: "Export" }));
    const large = await within(dialog).findByRole("alert");
    expect(large.textContent).toMatch(/^These events are more than WeMailIt exports at once/);
    expect(
      within(dialog).getByRole<HTMLInputElement>("radio", { name: /Only These Dates/ }).checked,
    ).toBe(true);
    await waitFor(() => {
      expect(document.activeElement).toBe(within(dialog).getByLabelText("From"));
    });
    expect(downloads).toEqual([]);
  });

  it("says when every event was left out, and keeps the dates within 10 years", async () => {
    const { client, now } = await signedIn();
    vi.spyOn(client as Required<CalendarClient>, "exportCalendar").mockResolvedValue({
      kind: "file",
      fileName: "Personal Calendar.ics",
      ics: "",
      count: 0,
      skipped: 2,
    });
    show(client, now);
    await loaded();
    fireEvent.click(
      within(menuOf("Personal Calendar")).getByRole("menuitem", {
        name: "Export As Calendar File…",
      }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Export “Personal Calendar”" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Export" }));
    const none = await within(dialog).findByText("No event could be exported.");
    expect(none.closest("p")?.textContent).toBe(
      "No event could be exported. 2 events could not be read and were left out. Nothing was saved.",
    );
    expect(downloads).toEqual([]);

    // 10 years with the last day included is the most; a day more is refused.
    fireEvent.click(within(dialog).getByRole("radio", { name: /Only These Dates/ }));
    fireEvent.change(within(dialog).getByLabelText("From"), { target: { value: "2026-01-01" } });
    fireEvent.change(within(dialog).getByLabelText("To"), { target: { value: "2035-12-31" } });
    expect(within(dialog).queryByText("Choose dates at most 10 years apart.")).toBeNull();
    fireEvent.change(within(dialog).getByLabelText("To"), { target: { value: "2036-01-01" } });
    expect(within(dialog).getByText("Choose dates at most 10 years apart.")).toBeTruthy();
  });

  it("needs a connection on the web", async () => {
    const { client, now } = await signedIn();
    show(client, now, false);
    await loaded();
    const item = within(menuOf("Personal Calendar")).getByRole<HTMLButtonElement>("menuitem", {
      name: "Export As Calendar File…",
    });
    expect(item.disabled).toBe(true);
    expect(item.title).toBe("Needs A Connection");
  });
});

describe("Export As Calendar File on a phone", () => {
  const WORK: CalendarWire = {
    id: "c-work",
    accountId: "a1",
    name: "Work",
    colorIndex: 1,
    readOnly: false,
    shown: true,
    events: 3,
    lastSyncedAt: null,
  };

  function phoneForm(
    exportCalendar: ExportCalendar,
    opts: { online?: boolean; name?: string } = {},
  ) {
    const onClose = vi.fn();
    const onDone = vi.fn();
    const opener = document.createElement("button");
    opener.textContent = "More For Work";
    document.body.append(opener);
    opener.focus();
    const view = render(
      <ExportDialog
        cal={{ ...WORK, name: opts.name ?? WORK.name }}
        exportCalendar={exportCalendar}
        desktop={false}
        online={opts.online ?? true}
        phone
        zone={ZONE}
        hour12={false}
        onClose={onClose}
        onDone={onDone}
      />,
    );
    return { onClose, onDone, opener, view };
  }
  const bar = (dialog: HTMLElement) => {
    const header = dialog.querySelector<HTMLElement>("header.appbar");
    if (!header) throw new Error("no app bar");
    return header;
  };

  afterEach(() => {
    for (const b of document.querySelectorAll("body > button")) b.remove();
  });

  it("has Cancel, the title and Export in the bar at the top, as the mockup", () => {
    const file = vi.fn<ExportCalendar>();
    phoneForm(file);
    const dialog = screen.getByRole("dialog", { name: "Export “Work”" });
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    // A full-screen page, not a sheet: no handle, no Close (X).
    expect(dialog.classList.contains("ev-page")).toBe(true);
    expect(dialog.querySelector(".sheet-handle")).toBeNull();
    expect(within(dialog).queryByRole("button", { name: "Close" })).toBeNull();
    const header = bar(dialog);
    expect(header.classList.contains("ev-bar")).toBe(true);
    // Left to right: Cancel, the title (a heading), Export.
    expect(Array.from(header.children).map((c) => c.textContent)).toEqual([
      "Cancel",
      "Export “Work”",
      "Export",
    ]);
    const heading = within(header).getByRole("heading", { level: 2, name: "Export “Work”" });
    expect(heading.classList.contains("appbar-name")).toBe(true);
    expect(heading.classList.contains("export-bar-title")).toBe(true);
    expect(dialog.getAttribute("aria-labelledby")).toBe(heading.id);
    // Cancel and Export appear once each: none at the bottom of the form.
    expect(within(dialog).getAllByRole("button", { name: "Cancel" })).toHaveLength(1);
    expect(within(dialog).getAllByRole("button", { name: "Export" })).toHaveLength(1);
    expect(dialog.querySelector(".acts")).toBeNull();
    // The warning is the description; the focus starts on All Events.
    const warn = document.getElementById(dialog.getAttribute("aria-describedby") ?? "");
    expect(warn?.textContent).toMatch(/^The file holds everything in these events:/);
    expect(document.activeElement).toBe(within(dialog).getByRole("radio", { name: /All Events/ }));
  });

  it("exports from the bar's Export, and says Exporting… while it works", async () => {
    let finish: (v: CalendarExportWire) => void = () => undefined;
    const file = vi.fn<ExportCalendar>(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    const { onDone } = phoneForm(file);
    const dialog = screen.getByRole("dialog", { name: "Export “Work”" });
    const action = within(bar(dialog)).getByRole<HTMLButtonElement>("button", { name: "Export" });
    expect(action.type).toBe("submit");
    fireEvent.click(action);
    expect(file).toHaveBeenCalledWith("c-work", {});
    const busy = within(bar(dialog)).getByRole("button", { name: "Exporting…" });
    expect(busy.getAttribute("aria-busy")).toBe("true");
    expect(busy.getAttribute("aria-disabled")).toBe("true");
    finish({
      kind: "file",
      fileName: "Work.ics",
      ics: "BEGIN:VCALENDAR\r\n",
      count: 3,
      skipped: 0,
    });
    await waitFor(() => {
      expect(onDone).toHaveBeenCalledWith("Work.ics downloaded: 3 events.");
    });
    expect(downloads.map((d) => d.name)).toEqual(["Work.ics"]);
  });

  it("keeps Export off in the bar while offline or the dates are wrong", () => {
    const file = vi.fn<ExportCalendar>();
    phoneForm(file, { online: false });
    const dialog = screen.getByRole("dialog", { name: "Export “Work”" });
    const action = within(bar(dialog)).getByRole<HTMLButtonElement>("button", { name: "Export" });
    expect(action.disabled).toBe(true);
    expect(action.title).toBe("Needs A Connection");
    fireEvent.click(action);
    expect(file).not.toHaveBeenCalled();
  });

  it("closes with Cancel and with Escape, and gives the focus back", () => {
    const file = vi.fn<ExportCalendar>();
    const first = phoneForm(file);
    fireEvent.click(
      within(bar(screen.getByRole("dialog"))).getByRole("button", { name: "Cancel" }),
    );
    expect(first.onClose).toHaveBeenCalledTimes(1);
    first.view.unmount();
    expect(document.activeElement).toBe(first.opener);

    const second = phoneForm(file);
    const outside = vi.fn();
    document.addEventListener("keydown", outside);
    fireEvent.keyDown(within(screen.getByRole("dialog")).getByRole("radio", { name: /All/ }), {
      key: "Escape",
    });
    document.removeEventListener("keydown", outside);
    expect(second.onClose).toHaveBeenCalledTimes(1);
    // The calendar's own shortcuts never see the key.
    expect(outside).not.toHaveBeenCalled();
    expect(file).not.toHaveBeenCalled();
  });

  it("keeps Tab inside the page", () => {
    phoneForm(vi.fn<ExportCalendar>());
    const dialog = screen.getByRole("dialog", { name: "Export “Work”" });
    const cancel = within(bar(dialog)).getByRole("button", { name: "Cancel" });
    const focusable = dialog.querySelectorAll<HTMLElement>(
      "button:not(:disabled), input:not(:disabled)",
    );
    const last = focusable[focusable.length - 1];
    if (!last) throw new Error("nothing to focus");
    // Shift+Tab from Cancel (the first) goes round to the last, and Tab from the last back.
    cancel.focus();
    fireEvent.keyDown(cancel, { key: "Tab", shiftKey: true });
    expect(document.activeElement).toBe(last);
    fireEvent.keyDown(last, { key: "Tab" });
    expect(document.activeElement).toBe(cancel);
  });

  it("shortens a long name with … and keeps both buttons", () => {
    const long = "A Very Long Calendar Name That Will Never Fit On One Phone Line";
    phoneForm(vi.fn<ExportCalendar>(), { name: long });
    const dialog = screen.getByRole("dialog", { name: `Export “${long}”` });
    const header = bar(dialog);
    // The title is the shrinking part (min-width 0, one line, "…" from .appbar-name).
    expect(within(header).getByRole("heading").classList.contains("export-bar-title")).toBe(true);
    expect(within(header).getByRole("button", { name: "Cancel" })).toBeTruthy();
    expect(within(header).getByRole("button", { name: "Export" })).toBeTruthy();
  });
});
