/**
 * The vacation reply in the whole mail window (design/mockups/vacation-reply.html, views 2
 * and 5): the bar across the list and the reading pane, the status bar line, the Settings
 * tag, and Edit opening Settings → Vacation Reply, on a fake server, wide and on a phone.
 */
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer, type FakeVacationReadTrouble } from "../api/fake.ts";
import { fakeWindow, restoreWindow } from "../test/media.ts";
import { renderApp } from "../test/renderApp.tsx";

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

afterEach(() => {
  restoreWindow();
  window.history.replaceState(null, "");
});

const BAR = `Vacation Reply For ${FAKE_MAILBOX.email}`;

/**
 * Mailbox Login on a fake server whose reply is on (no days), then the mail window.
 * `reads`: what the window's first vacation reads meet (`FakeServer.nextVacationReads`).
 */
async function mailWithReply(width: number, reads: FakeVacationReadTrouble[] = []) {
  fakeWindow({ width, coarse: width < 720 });
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  const mail = fake.mail;
  if (!mail.vacation || !mail.saveVacation) throw new Error("no vacation reply in the fake");
  const before = await mail.vacation("a1");
  const saved = await mail.saveVacation("a1", {
    version: before.version ?? "",
    timeZone: null,
    vacation: {
      enabled: true,
      startDate: null,
      endDate: null,
      subject: "Out Of Office",
      message: "Back soon.",
      days: 7,
      addresses: [before.mainAddress],
    },
  });
  expect(saved.outcome).toBe("saved");
  fake.nextVacationReads.push(...reads);
  const spy = vi.spyOn(mail, "vacation");
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("listbox", { name: "Conversations" });
  return { reads: spy };
}

describe("the vacation reply in the mail window", () => {
  it("wide: the bar spans the list and the reading pane; status line, tag and Edit agree", async () => {
    const { reads } = await mailWithReply(1280);
    const bar = await screen.findByRole("region", { name: BAR });
    expect(bar.textContent).toContain("Vacation Reply Is On");
    expect(bar.textContent).toContain("Replies are being sent until you turn it off.");
    // Its own row of the workspace, not inside the message list.
    expect(bar.closest(".vac-bars")?.parentElement?.id).toBe("main");
    expect(bar.closest(".list-pane")).toBeNull();
    expect(
      within(bar)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Edit", "Turn Off"]);
    const status = screen.getByRole("contentinfo", { name: "Status" });
    expect(within(status).getByText("Vacation Reply On")).toBeInTheDocument();

    fireEvent.click(within(bar).getByRole("button", { name: "Edit" }));
    const sw = await screen.findByRole("switch", { name: "Send A Vacation Reply" });
    expect(sw).toHaveAttribute("aria-checked", "true");
    const nav = screen.getByRole("navigation", { name: "Settings" });
    const item = within(nav).getByRole("button", { name: /Vacation Reply/ });
    expect(item).toHaveAttribute("aria-current", "page");
    expect(within(item).getByText("On")).toHaveClass("tag-on");

    fireEvent.click(screen.getByRole("button", { name: "Back To Mail" }));
    await screen.findByRole("region", { name: BAR });
    // Read once for the bar and once by the page; Back To Mail reads nothing.
    await waitFor(() => {
      expect(reads).toHaveBeenCalledTimes(2);
    });
  });

  it("Turn Off in the bar saves at once; the status line follows", async () => {
    await mailWithReply(1280);
    const bar = await screen.findByRole("region", { name: BAR });
    fireEvent.click(within(bar).getByRole("button", { name: "Turn Off" }));
    const undo = await screen.findByRole("button", { name: "Undo" });
    await waitFor(() => {
      expect(undo).toHaveFocus();
    });
    expect(screen.queryByRole("region", { name: BAR })).toBeNull();
    const status = screen.getByRole("contentinfo", { name: "Status" });
    expect(within(status).queryByText(/Vacation Reply/)).toBeNull();
  });

  it("a rate-limited read shows Could Not Be Checked with Retry; Retry reads it again", async () => {
    const { reads } = await mailWithReply(1280, ["throttled"]);
    const bar = await screen.findByRole("region", { name: BAR }, { timeout: 5000 });
    expect(bar.textContent).toContain("Vacation Reply Could Not Be Checked");
    expect(bar.textContent).toContain("The mail server was asked too often just now.");
    const status = screen.getByRole("contentinfo", { name: "Status" });
    expect(within(status).getByText("Vacation Reply Not Checked")).toBeInTheDocument();
    fireEvent.click(within(bar).getByRole("button", { name: "Retry" }));
    await waitFor(
      () => {
        expect(within(status).getByText("Vacation Reply On")).toBeInTheDocument();
      },
      { timeout: 5000 },
    );
    expect(screen.getByRole("region", { name: BAR }).textContent).toContain("Vacation Reply Is On");
    expect(reads).toHaveBeenCalledTimes(2);
  });

  it("a filter service that fails shows Could Not Be Checked too", async () => {
    await mailWithReply(1280, ["failed"]);
    const bar = await screen.findByRole("region", { name: BAR }, { timeout: 5000 });
    expect(bar.textContent).toContain("Vacation Reply Could Not Be Checked");
    expect(within(bar).getByRole("button", { name: "Retry" })).toBeInTheDocument();
  });

  it("phone: the bar above the list, Turn Off before Edit", async () => {
    await mailWithReply(390);
    const bar = await screen.findByRole("region", { name: BAR });
    expect(bar.closest(".list-pane")).not.toBeNull();
    expect(
      within(bar)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Turn Off", "Edit"]);
    fireEvent.click(within(bar).getByRole("button", { name: "Edit" }));
    await screen.findByRole("switch", { name: "Send A Vacation Reply" });
  });
});
