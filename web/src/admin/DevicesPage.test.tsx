import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_USER, FakeServer } from "../api/fake.ts";
import { engineOk } from "../test/renderApp.tsx";

const LIMIT_TEXT = /install it again as standalone/;

async function openAdministration(fake: FakeServer) {
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
  const menu = screen.getByRole("menu", { name: "Account" });
  fireEvent.click(within(menu).getByRole("menuitem", { name: "Administration" }));
  await screen.findByRole("heading", { level: 1, name: "People" });
}

async function openDevices(
  fake = new FakeServer({ start: "signedIn", clock: () => Date.now() / 1000 }),
) {
  await openAdministration(fake);
  const nav = screen.getByRole("navigation", { name: "Administration" });
  fireEvent.click(within(nav).getByRole("button", { name: "Devices" }));
  const title = await screen.findByRole("heading", { level: 1, name: "Devices" });
  await screen.findByRole("table", { name: /^Linked Desktop Apps/ });
  return { fake, title };
}

const devices = () => screen.getByRole("table", { name: /^Linked Desktop Apps/ });
const row = (name: string) => {
  const tr = within(devices()).getByText(name).closest("tr");
  if (!tr) throw new Error(`no row for ${name}`);
  return tr;
};

describe("administration: devices", () => {
  it("lists linked desktop apps with the honest limit", async () => {
    const { title } = await openDevices();
    await waitFor(() => {
      expect(title).toHaveFocus();
    });
    expect(within(devices()).getAllByRole("row")).toHaveLength(3);
    expect(
      within(row("PERSON-LAPTOP")).getByText(/Test Person · person@example.test/),
    ).toBeVisible();
    expect(within(row("PERSON-LAPTOP")).getByText("Active")).toBeVisible();
    expect(within(row("PERSON-LAPTOP")).getByText("2")).toBeVisible();
    expect(screen.getByText(/What Lock And Unlink Can Do\./).parentElement).toHaveTextContent(
      LIMIT_TEXT,
    );
  });

  it("locks a device at its next check-in, never deleting its mail", async () => {
    const { fake } = await openDevices();
    fireEvent.click(
      within(row("PERSON-LAPTOP")).getByRole("button", { name: "Lock Device PERSON-LAPTOP" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Lock PERSON-LAPTOP?" });
    expect(within(dialog).getByText(/locked, not deleted/)).toBeVisible();
    expect(within(dialog).getByText(LIMIT_TEXT)).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Lock Device" }));
    expect(await screen.findByText("PERSON-LAPTOP Locks At Its Next Check-In.")).toBeVisible();
    expect(within(row("PERSON-LAPTOP")).getByText("Lock At Next Check-In")).toBeVisible();
    // Focus moves to the button that replaced Lock Device.
    await waitFor(() => {
      expect(
        within(row("PERSON-LAPTOP")).getByRole("button", { name: "Unlock Device PERSON-LAPTOP" }),
      ).toHaveFocus();
    });
    // After its check-in it shows as locked; Unlock Device opens it again.
    const id = fake.peopleState.devices.find((d) => d.name === "PERSON-LAPTOP")?.id ?? "";
    fake.peopleState.checkIn(id);
    fireEvent.click(
      within(row("PERSON-LAPTOP")).getByRole("button", { name: "Unlock Device PERSON-LAPTOP" }),
    );
    expect(await screen.findByText("PERSON-LAPTOP Is Unlocked.")).toBeVisible();
    expect(within(row("PERSON-LAPTOP")).getByText("Active")).toBeVisible();
  });

  it("unlinks a device at its next check-in and warns it is not a lock", async () => {
    await openDevices();
    fireEvent.click(
      within(row("ADMIN-DESK")).getByRole("button", { name: "Unlink Device ADMIN-DESK" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Unlink ADMIN-DESK?" });
    expect(within(dialog).getByText(/this is the wrong action/)).toBeVisible();
    expect(
      within(dialog).getByText(/Its mail and mail accounts stay on that computer/),
    ).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Unlink Device" }));
    expect(await screen.findByText(/^ADMIN-DESK Unlinks At Its Next Check-In\./)).toBeVisible();
    expect(within(row("ADMIN-DESK")).getByText("Unlink At Next Check-In")).toBeVisible();
    expect(within(row("ADMIN-DESK")).queryByRole("button", { name: /Unlink Device/ })).toBeNull();
  });

  it("cannot unlock a blocked person's device", async () => {
    const fake = new FakeServer({ start: "signedIn", clock: () => Date.now() / 1000 });
    await openAdministration(fake);
    // Block Test Person through the API (as the People page does).
    const result = await fake.people.block("u2", true, false);
    expect(result.kind).toBe("ok");
    cleanup();
    await openDevices(fake);
    expect(within(row("PERSON-LAPTOP")).getByText("Locked · Person Blocked")).toBeVisible();
    const unlock = within(row("PERSON-LAPTOP")).getByRole("button", {
      name: "Unlock Device PERSON-LAPTOP",
    });
    expect(unlock).toBeDisabled();
    // The reason is visible text tied to the button, not a tooltip.
    expect(unlock).toHaveAccessibleDescription("Unblock the person first.");
    expect(within(row("PERSON-LAPTOP")).getByText("Unblock the person first.")).toBeVisible();
  });

  it("shows your own linked devices read-only on Account Security", async () => {
    const fake = new FakeServer({ start: "signedIn", clock: () => Date.now() / 1000 });
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
    const menu = screen.getByRole("menu", { name: "Account" });
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Account Security" }));
    const card = await screen.findByRole("region", { name: /^Linked Devices/ });
    expect(await within(card).findByText("ADMIN-DESK")).toBeVisible();
    expect(within(card).queryByText("PERSON-LAPTOP")).toBeNull();
    expect(
      within(card).getByText(/Only your administrator can unlink or lock a device/),
    ).toBeVisible();
    expect(within(card).queryByRole("button")).toBeNull();
  });
});

describe("linking a desktop app in the browser", () => {
  afterEach(() => {
    window.history.replaceState(null, "", "/");
  });

  async function openLinkPage(fake: FakeServer, id: string) {
    window.history.replaceState(null, "", `/link-device?request=${id}`);
    render(
      <App
        clients={fake}
        runtime="web"
        loadEngineInfo={engineOk}
        initialSidebarOpen
        path="/link-device"
      />,
    );
    return screen.findByRole("heading", { level: 1, name: "Link This Desktop App?" });
  }

  it("asks for the code from the app, never shows it, and links the app", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    const id = fake.peopleState.addLinkRequest("PERSON-DESK", "K7F-29Q");
    await openLinkPage(fake, id);
    const field = await screen.findByLabelText("Code From Your App");
    expect(document.body.textContent).not.toContain("K7F");
    expect(
      screen.getByText(
        "Only continue if you started this on your own computer just now. Linking gives that app access as you.",
      ),
    ).toBeVisible();
    expect(screen.getByText(/That is what the app reported/).textContent).toContain("PERSON-DESK");
    expect(screen.getByText(/Linking cannot be undone from that computer/)).toBeVisible();
    expect(screen.getByText(new RegExp(`Signed in as`)).textContent).toContain(FAKE_ADMIN.email);
    // Nothing typed: asked for the code, nothing sent.
    fireEvent.click(screen.getByRole("button", { name: "Link This App" }));
    expect(await screen.findByText(/Enter the 6-character code/)).toBeVisible();
    expect(fake.peopleState.linkRequests[0]?.state).toBe("waiting");
    // Case, spaces and a missing dash do not matter.
    fireEvent.change(field, { target: { value: "k7f 29q" } });
    fireEvent.click(screen.getByRole("button", { name: "Link This App" }));
    expect(await screen.findByText(/^Done\. The desktop app finishes linking/)).toBeVisible();
    expect(fake.peopleState.linkRequests[0]?.state).toBe("approved");
    fireEvent.click(screen.getByRole("button", { name: "Go To Mail" }));
    await waitFor(() => {
      expect(window.location.pathname).toBe("/");
    });
  });

  it("says a wrong code does not match, and the fifth cancels the request", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    const id = fake.peopleState.addLinkRequest("FRONT-DESK", "K7F-29Q");
    await openLinkPage(fake, id);
    const field = await screen.findByLabelText("Code From Your App");
    for (let i = 1; i <= 4; i++) {
      fireEvent.change(field, { target: { value: "AAA-AAA" } });
      fireEvent.click(screen.getByRole("button", { name: "Link This App" }));
      await waitFor(() => {
        expect(fake.peopleState.linkRequests[0]?.wrongCodes).toBe(i);
      });
      expect(
        await screen.findByText("That code does not match the one in your app."),
      ).toBeVisible();
      expect(field).toHaveAttribute("aria-invalid", "true");
      expect(field).toHaveValue("");
    }
    fireEvent.change(field, { target: { value: "AAA-AAA" } });
    fireEvent.click(screen.getByRole("button", { name: "Link This App" }));
    expect(await screen.findByText("Cancelled. Nothing was linked.")).toBeVisible();
    expect(screen.getByText(/This request is cancelled/)).toBeVisible();
    expect(fake.peopleState.linkRequests[0]?.state).toBe("denied");
    expect(screen.queryByRole("button", { name: "Link This App" })).toBeNull();
  });

  it("cancels, and says an expired request is too late", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    const id = fake.peopleState.addLinkRequest();
    await openLinkPage(fake, id);
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(await screen.findByText("Cancelled. Nothing was linked.")).toBeVisible();
    cleanup();

    const late = fake.peopleState.addLinkRequest("LATE-DESK", "AAA-AAA");
    fake.now += 601;
    await openLinkPage(fake, late);
    expect(await screen.findByText(/This request has expired/)).toBeVisible();
    expect(screen.queryByRole("button", { name: "Link This App" })).toBeNull();
  });

  it("does not show another person's sign-in request", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    // A desktop app of Test Person asks to sign in again; the administrator opens it.
    const id = fake.peopleState.addLinkRequest("THEIR-LAPTOP", "AAA-AAA");
    const r = fake.peopleState.linkRequests.find((x) => x.id === id);
    if (!r) throw new Error("no request");
    r.kind = "sign_in";
    r.personId = fake.peopleState.hostPeople().find((p) => p.email === FAKE_USER.email)?.id ?? "";
    await openLinkPage(fake, id);
    expect(
      await screen.findByText(/does not exist, or it belongs to another person/),
    ).toBeVisible();
    expect(document.body.textContent).not.toContain("THEIR-LAPTOP");
    expect(screen.queryByLabelText("Code From Your App")).toBeNull();
    expect(r.state).toBe("waiting");
  });

  it("signs in your own desktop app again (Sign In This App)", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    const id = fake.peopleState.addLinkRequest("ADMIN-DESK", "K7F-29Q");
    const r = fake.peopleState.linkRequests.find((x) => x.id === id);
    if (!r) throw new Error("no request");
    r.kind = "sign_in";
    r.personId = fake.peopleState.hostPeople().find((p) => p.email === FAKE_ADMIN.email)?.id ?? "";
    window.history.replaceState(null, "", `/link-device?request=${id}`);
    render(
      <App
        clients={fake}
        runtime="web"
        loadEngineInfo={engineOk}
        initialSidebarOpen
        path="/link-device"
      />,
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Sign In This Desktop App?" }),
    ).toBeVisible();
    expect(screen.queryByText(/Linking cannot be undone/)).toBeNull();
    fireEvent.change(screen.getByLabelText("Code From Your App"), {
      target: { value: "K7F-29Q" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Sign In This App" }));
    expect(await screen.findByText(/^Done\. The desktop app signs in again/)).toBeVisible();
    expect(r.state).toBe("approved");
  });

  it("announces the outcome and moves focus to the title", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    const id = fake.peopleState.addLinkRequest("PERSON-DESK", "K7F-29Q");
    const title = await openLinkPage(fake, id);
    const field = await screen.findByLabelText("Code From Your App");
    fireEvent.change(field, { target: { value: "K7F-29Q" } });
    field.focus();
    fireEvent.click(screen.getByRole("button", { name: "Link This App" }));
    const status = await screen.findByRole("status");
    expect(status).toHaveTextContent(/^Done\./);
    await waitFor(() => {
      expect(title).toHaveFocus();
    });
  });

  it("shows a refusal at load as the page, with Go To Mail", async () => {
    const fake = new FakeServer({ start: "signedIn" });
    const id = fake.peopleState.addLinkRequest();
    vi.spyOn(fake.people, "linkRequest").mockResolvedValue({
      kind: "refused",
      message: "Sign in normally to link a desktop app.",
    });
    await openLinkPage(fake, id);
    expect(await screen.findByText("Sign in normally to link a desktop app.")).toBeVisible();
    expect(screen.queryByText("Loading…")).toBeNull();
    expect(screen.getByRole("button", { name: "Go To Mail" })).toBeVisible();
  });
});
