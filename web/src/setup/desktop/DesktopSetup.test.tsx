import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App.tsx";
import { FakeServer } from "../../api/fake.ts";
import { memoryFirstRunStore } from "../../start/firstRun.ts";
import { engineOk } from "../../test/renderApp.tsx";

const PASSWORD = "desktop-mailbox-password";

function renderDesktop() {
  const firstRun = memoryFirstRunStore(false);
  const fake = new FakeServer();
  render(
    <App
      clients={fake}
      runtime="desktop"
      firstRun={firstRun}
      loadEngineInfo={engineOk}
      initialSidebarOpen
    />,
  );
  return { firstRun, fake };
}

const type = (label: string, value: string) => {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
};
const click = (name: string) => {
  fireEvent.click(screen.getByRole("button", { name }));
};
const heading = (name: string) => screen.findByRole("heading", { level: 1, name });

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

describe("desktop first run", () => {
  it("walks through all steps and opens the mail window", async () => {
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const { firstRun, fake } = renderDesktop();
    await heading("Welcome To WeMailIt");
    expect(screen.getByText("Desktop App · Version 9.9.9")).toBeInTheDocument();
    click("Continue");

    await heading("Add Your Mail Account");
    click("Continue");
    expect(screen.getByText("Enter your name.")).toBeInTheDocument();
    expect(screen.getByText(/Enter a full email address/)).toBeInTheDocument();
    expect(screen.getByText("Enter your mailbox password or an app password.")).toBeInTheDocument();
    expect(screen.getByLabelText("Your Name")).toHaveFocus();

    const detect = screen.getByRole("button", { name: "Detect Settings" });
    expect(detect).toHaveAttribute("aria-disabled", "true");
    expect(detect).toHaveAccessibleDescription("Not Available Yet");

    type("Your Name", "Ada Person");
    type("Email Address", "ada@example.test");
    type("Password", PASSWORD);
    expect(screen.getByLabelText("Password")).toHaveAttribute("autocomplete", "current-password");
    click("Enter Settings Manually");
    click("Continue");
    expect(screen.getByText("Enter the IMAP host name.")).toBeInTheDocument();
    click("Enter Settings Manually");
    click("Continue");

    await heading("Connect To A WeMailIt Server");
    fireEvent.click(screen.getByRole("radio", { name: /Connect To A WeMailIt Server/ }));
    click("Continue");
    expect(screen.getByText(/Enter the server address/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Check Server" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    click("Skip This Step");

    await heading("Choose The Look");
    fireEvent.click(screen.getByLabelText(/^Dark/));
    expect(document.documentElement).toHaveAttribute("data-theme", "dark");
    fireEvent.click(screen.getByLabelText(/^Compact/));
    expect(document.documentElement).toHaveAttribute("data-density", "compact");
    click("Continue");

    await heading("WeMailIt Is Ready");
    expect(screen.getByText(/the account below was checked but not saved/)).toBeInTheDocument();
    expect(screen.getByText("ada@example.test · Not connected yet")).toBeInTheDocument();
    expect(screen.getByText("Not connected, this computer only")).toBeInTheDocument();

    click("Open WeMailIt");
    expect(await screen.findByRole("listbox", { name: "Conversations" })).toBeInTheDocument();
    expect(firstRun.isDone()).toBe(true);
    // The desktop flow never calls the server, and never stores the password.
    expect(fake.calls.sessions).toEqual([]);
    for (const call of setItem.mock.calls) expect(call.join("=")).not.toContain(PASSWORD);
  });
});
