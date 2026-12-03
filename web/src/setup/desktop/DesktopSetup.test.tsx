import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App.tsx";
import { FakeServer } from "../../api/fake.ts";
import { DesktopLinkGate } from "../../link/DesktopLinkGate.tsx";
import { fakeLink, LINKED, Refusal, SERVER, STANDALONE } from "../../link/fakeLink.ts";
import { usePreferences } from "../../preferences/usePreferences.ts";
import { memoryFirstRunStore } from "../../start/firstRun.ts";
import { engineOk } from "../../test/renderApp.tsx";
import { DesktopSetup } from "./DesktopSetup.tsx";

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

    await heading("Link To A WeMailIt Server");
    fireEvent.click(screen.getByRole("radio", { name: /Link To A WeMailIt Server/ }));
    // Without the desktop app there is nothing to link with.
    expect(screen.getByText("This app cannot be linked to a WeMailIt server.")).toBeInTheDocument();
    click("Continue");
    expect(screen.getByText(/This app is not linked yet/)).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: /Link To A WeMailIt Server/ })).toHaveFocus();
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
    expect(screen.getByText("Not linked, this computer only")).toBeInTheDocument();

    click("Open WeMailIt");
    expect(await screen.findByRole("listbox", { name: "Conversations" })).toBeInTheDocument();
    expect(firstRun.isDone()).toBe(true);
    // The desktop flow never calls the server, and never stores the password.
    expect(fake.exchanges).toEqual([]);
    for (const call of setItem.mock.calls) expect(call.join("=")).not.toContain(PASSWORD);
  });
});

describe("desktop first run, step 3 with the link", () => {
  function Setup({ onFinish }: { onFinish: (added: boolean) => void }) {
    const prefs = usePreferences();
    return <DesktopSetup prefs={prefs} chip="Desktop App" onFinish={onFinish} />;
  }

  function renderSetup(link: ReturnType<typeof fakeLink>) {
    const onFinish = vi.fn();
    render(
      <DesktopLinkGate client={link.client} onUnlocked={() => undefined}>
        <Setup onFinish={onFinish} />
      </DesktopLinkGate>,
    );
    return onFinish;
  }

  /** Welcome and the mail account (checked only: no engine here), up to step 3. */
  async function toStepThree() {
    await heading("Welcome To WeMailIt");
    click("Continue");
    await heading("Add Your Mail Account");
    type("Your Name", "Ada Person");
    type("Email Address", "ada@example.test");
    type("Password", PASSWORD);
    click("Continue");
    await heading("Link To A WeMailIt Server");
  }

  it("links the app the same way as Settings, then shows it linked", async () => {
    const link = fakeLink(STANDALONE);
    const onFinish = renderSetup(link);
    await toStepThree();
    expect(screen.getByText("Step 3 Of 5 · Optional")).toBeInTheDocument();
    expect(screen.queryByLabelText("Server Address")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("radio", { name: /Link To A WeMailIt Server/ }));
    const field = screen.getByLabelText("Server Address");
    // Focus stays on the choice.
    expect(field).not.toHaveFocus();
    expect(
      screen.getByText("For example webmail.example.com. Only https is used."),
    ).toBeInTheDocument();
    fireEvent.change(field, { target: { value: "webmail.example.com" } });
    // Enter in the field checks the address; it does not continue to the next step.
    fireEvent.keyDown(field, { key: "Enter" });
    const warning = await screen.findByRole("heading", {
      name: "Linking Cannot Be Undone From This Computer",
    });
    expect(warning).toHaveFocus();
    expect(link.calls("link_check_address")[0]?.[1]).toEqual({
      serverAddress: "webmail.example.com",
    });
    expect(screen.getByText(SERVER)).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { level: 1, name: "Link To A WeMailIt Server" }),
    ).toBeVisible();

    // Cancel returns to the field; Check Server checks again.
    click("Cancel");
    fireEvent.change(screen.getByLabelText("Server Address"), {
      target: { value: "webmail.example.com" },
    });
    click("Check Server");
    await screen.findByRole("heading", { name: "Linking Cannot Be Undone From This Computer" });

    // Continue before the link is done says so and stays.
    click("Continue");
    expect(await screen.findByText(/This app is not linked yet/)).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { level: 1, name: "Link To A WeMailIt Server" }),
    ).toBeVisible();

    const go = screen.getByRole("button", { name: "Link And Sign In" });
    expect(go).toBeDisabled();
    fireEvent.click(
      screen.getByLabelText("I Understand That Only My Administrator Can Unlink This App"),
    );
    fireEvent.click(go);
    expect(await screen.findByText("K7Q-4MX")).toBeInTheDocument();
    expect(link.calls("link_start")[0]?.[1]).toEqual({ serverAddress: "webmail.example.com" });

    act(() => {
      link.finish("linked");
    });
    expect(await screen.findByRole("heading", { name: "Linked" })).toBeInTheDocument();
    expect(
      screen.getByText("This app is now linked to webmail.example.com.", { exact: false }),
    ).toBeInTheDocument();
    // Once linked, only the server unlinks: no choice and no Unlink.
    expect(screen.queryByRole("radio")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /unlink/i })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /WeMailIt Server.*Linked/ })).toBeInTheDocument();

    click("Continue");
    await heading("Choose The Look");
    click("Continue");
    await heading("WeMailIt Is Ready");
    expect(screen.getByText("webmail.example.com · Linked")).toBeInTheDocument();
    click("Open WeMailIt");
    expect(onFinish).toHaveBeenCalledWith(false);
  });

  it("a cancelled code goes back to the address, and Use On This Computer Only continues", async () => {
    const link = fakeLink(STANDALONE);
    renderSetup(link);
    await toStepThree();
    fireEvent.click(screen.getByRole("radio", { name: /Link To A WeMailIt Server/ }));
    fireEvent.change(screen.getByLabelText("Server Address"), {
      target: { value: "webmail.example.com" },
    });
    click("Check Server");
    fireEvent.click(
      await screen.findByLabelText("I Understand That Only My Administrator Can Unlink This App"),
    );
    click("Link And Sign In");
    await screen.findByText("K7Q-4MX");
    click("Cancel");
    expect(await screen.findByLabelText("Server Address")).toBeInTheDocument();
    expect(link.calls("link_cancel").length).toBe(1);

    fireEvent.click(screen.getByRole("radio", { name: /Use On This Computer Only/ }));
    expect(screen.queryByLabelText("Server Address")).not.toBeInTheDocument();
    click("Continue");
    await heading("Choose The Look");
    click("Continue");
    await heading("WeMailIt Is Ready");
    expect(screen.getByText("Not linked, this computer only")).toBeInTheDocument();
  });

  it("an address the app refuses is shown on the field", async () => {
    const link = fakeLink(STANDALONE);
    link.answers.link_check_address = () =>
      new Refusal({
        status: 422,
        code: "validation_failed",
        message: "Some fields are not valid.",
        fields: [
          { field: "serverAddress", code: "invalid", message: "Only https addresses can be used." },
        ],
      });
    renderSetup(link);
    await toStepThree();
    fireEvent.click(screen.getByRole("radio", { name: /Link To A WeMailIt Server/ }));
    const field = screen.getByLabelText("Server Address");
    fireEvent.change(field, { target: { value: "http://webmail.example.com" } });
    click("Check Server");
    expect(await screen.findByText("Only https addresses can be used.")).toBeInTheDocument();
    expect(field).toHaveAttribute("aria-invalid", "true");
    expect(field).toHaveFocus();
    expect(link.calls("link_start")).toEqual([]);
  });

  it("an app linked already shows the Linked view without the choice", async () => {
    const link = fakeLink(LINKED);
    renderSetup(link);
    await toStepThree();
    expect(await screen.findByRole("heading", { name: "Linked" })).toBeInTheDocument();
    expect(screen.queryByRole("radio")).not.toBeInTheDocument();
    click("Continue");
    await heading("Choose The Look");
  });
});
