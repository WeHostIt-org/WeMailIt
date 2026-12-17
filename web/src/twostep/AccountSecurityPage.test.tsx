import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_USER, FakeServer, type FakeOptions } from "../api/fake.ts";
import { engineOk } from "../test/renderApp.tsx";

const ADMIN = FAKE_ADMIN.email;

/** Signed in as the administrator, on the page chosen from the account menu. */
async function openPage(name: "Account Security" | "Administration", options: FakeOptions = {}) {
  const fake = new FakeServer({ start: "signedIn", ...options });
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
  const menu = screen.getByRole("menu", { name: "Account" });
  fireEvent.click(within(menu).getByRole("menuitem", { name }));
  if (name === "Administration") {
    // Administration opens on People; these tests are about Two-Step Verification.
    await screen.findByRole("heading", { level: 1, name: "People" });
    const nav = screen.getByRole("navigation", { name: "Administration" });
    fireEvent.click(within(nav).getByRole("button", { name: "Two-Step Verification" }));
  }
  return fake;
}

/** The page's title, once the page has loaded (the title shows while it loads). */
async function pageTitle(name: string) {
  const title = await screen.findByRole("heading", { level: 1, name });
  await waitFor(() => {
    expect(screen.queryByText("Loading…")).not.toBeInTheDocument();
  });
  return title;
}
const click = (name: string | RegExp) => {
  fireEvent.click(screen.getByRole("button", { name }));
};
const card = (name: string) => screen.getByRole("region", { name });

/** Answers "Confirm It Is You" with the administrator's password. */
async function confirmWithPassword() {
  const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
  expect(within(dialog).getByText(/enter your WeMailIt password/)).toBeInTheDocument();
  fireEvent.change(within(dialog).getByLabelText("Password"), {
    target: { value: FAKE_ADMIN.password },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
}

/** With two-step verification on, "Confirm It Is You" takes a code, never the password. */
async function confirmWithCode(fake: FakeServer) {
  const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
  expect(within(dialog).getByText(/enter a code from your authenticator app/)).toBeInTheDocument();
  expect(within(dialog).queryByLabelText("Password")).toBeNull();
  fireEvent.change(within(dialog).getByLabelText("6-Digit Code"), {
    target: { value: fake.codeFor(ADMIN) },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
}

describe("account security", () => {
  it("opens from the account menu and goes back to mail", async () => {
    await openPage("Account Security");
    const title = await pageTitle("Account Security");
    await waitFor(() => {
      expect(title).toHaveFocus();
    });
    expect(screen.getByText(`${ADMIN} · WeMailIt Account · Administrator`)).toBeInTheDocument();
    click("Back To Mail");
    expect(await screen.findByRole("heading", { name: "No Mailbox Yet" })).toBeInTheDocument();
  });

  it("turns two-step verification on after confirming it is you", async () => {
    const fake = await openPage("Account Security");
    await pageTitle("Account Security");
    expect(within(card("Two-Step Verification")).getByText("Off")).toBeInTheDocument();
    click("Turn On");

    // A wrong password first: the dialog says so and stays open.
    const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    fireEvent.change(within(dialog).getByLabelText("Password"), { target: { value: "nope" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
    expect(await within(dialog).findByText("The password is not right.")).toBeVisible();
    await confirmWithPassword();

    const setup = await screen.findByRole("dialog", { name: "Set Up Two-Step Verification" });
    expect(within(setup).getByText("Step 1 Of 2")).toBeInTheDocument();
    fireEvent.change(within(setup).getByLabelText("6-Digit Code"), {
      target: { value: fake.codeFor(ADMIN, { setup: true }) },
    });
    fireEvent.click(within(setup).getByRole("button", { name: "Verify Code" }));
    const codes = await screen.findByRole("dialog", { name: "Save Your Recovery Codes" });
    fireEvent.click(within(codes).getByLabelText("I Have Saved These Codes"));
    fireEvent.click(within(codes).getByRole("button", { name: "Done" }));
    const done = await screen.findByRole("dialog", { name: "Two-Step Verification Is On" });
    fireEvent.click(within(done).getByRole("button", { name: "Done" }));

    expect(await screen.findByText("Two-step verification is on.")).toBeInTheDocument();
    await waitFor(() => {
      expect(within(card("Two-Step Verification")).getByText("On")).toBeInTheDocument();
    });
    expect(screen.getByText(/10 of 10 left/)).toBeInTheDocument();
  });

  it("turns it off, replaces the app and makes new codes when it is optional", async () => {
    const fake = await openPage("Account Security", {
      twoStep: { policy: "optional", enabledFor: [ADMIN], recoveryCodesLeft: 2 },
    });
    await pageTitle("Account Security");
    expect(screen.getByText("Few Left")).toBeInTheDocument();

    click("Make New Codes");
    await confirmWithCode(fake);
    const renew = await screen.findByRole("dialog", { name: "Your New Recovery Codes" });
    expect(within(renew).getByText(/old recovery codes no longer work/)).toBeInTheDocument();
    fireEvent.click(within(renew).getByLabelText("I Have Saved These Codes"));
    fireEvent.click(within(renew).getByRole("button", { name: "Done" }));
    expect(
      await screen.findByText("New recovery codes made. The old ones no longer work."),
    ).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByText(/10 of 10 left/)).toBeInTheDocument();
    });

    // The proof is still fresh: no second "Confirm It Is You".
    click("Replace Authenticator App");
    const replace = await screen.findByRole("dialog", { name: "Replace Authenticator App" });
    fake.now += 30;
    fireEvent.change(within(replace).getByLabelText("6-Digit Code"), {
      target: { value: fake.codeFor(ADMIN, { setup: true }) },
    });
    fireEvent.click(within(replace).getByRole("button", { name: "Verify Code" }));
    const replaced = await screen.findByRole("dialog", { name: "Authenticator App Replaced" });
    fireEvent.click(within(replaced).getByRole("button", { name: "Done" }));
    expect(
      await screen.findByText("Authenticator app replaced. Codes from the old app no longer work."),
    ).toBeInTheDocument();

    click("Turn Off");
    const off = await screen.findByRole("alertdialog", {
      name: "Turn Off Two-Step Verification?",
    });
    expect(within(off).getByRole("button", { name: "Keep It On" })).toHaveFocus();
    fireEvent.click(within(off).getByRole("button", { name: "Turn Off" }));
    expect(await screen.findByText("Two-step verification is off.")).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Turn On" })).toBeInTheDocument();
    });
  });

  it("cannot be turned off when the server requires it", async () => {
    await openPage("Account Security", {
      twoStep: { policy: "administrators_only", enabledFor: [ADMIN] },
    });
    await pageTitle("Account Security");
    expect(screen.getByRole("button", { name: "Turn Off" })).toBeDisabled();
    expect(
      screen.getByText(/requires two-step verification for administrators, so it cannot be turned/),
    ).toBeInTheDocument();
  });

  it("signs out other sessions and changes the password", async () => {
    const fake = await openPage("Account Security");
    await pageTitle("Account Security");
    const sessions = card("Where You Are Signed In");
    expect(within(sessions).getByText("This Browser")).toBeInTheDocument();
    fireEvent.click(within(sessions).getByRole("button", { name: "Sign Out Firefox On Android" }));
    expect(await screen.findByText("Signed out that session.")).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.queryByText("Firefox On Android")).not.toBeInTheDocument();
    });
    click("Sign Out Everywhere Else");
    expect(await screen.findByText("Signed out 1 other session.")).toBeInTheDocument();

    click("Change Password");
    const dialog = await screen.findByRole("dialog", { name: "Change Password" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Change Password" }));
    expect(within(dialog).getByText("Enter your current password.")).toBeVisible();
    expect(within(dialog).getByText("Use at least 12 characters.")).toBeVisible();
    fireEvent.change(within(dialog).getByLabelText("Current Password"), {
      target: { value: "not the password" },
    });
    fireEvent.change(within(dialog).getByLabelText("New Password"), {
      target: { value: "a brand new password" },
    });
    fireEvent.change(within(dialog).getByLabelText("Confirm New Password"), {
      target: { value: "a brand new password" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Change Password" }));
    expect(await within(dialog).findByText("The current password is not right.")).toBeVisible();
    fireEvent.change(within(dialog).getByLabelText("Current Password"), {
      target: { value: FAKE_ADMIN.password },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Change Password" }));
    expect(
      await screen.findByText("Password changed. Other sessions were signed out."),
    ).toBeInTheDocument();
    expect(fake.session?.email).toBe(ADMIN);
  });
});

describe("administration: two-step verification", () => {
  it("saves the requirement after confirming it is you", async () => {
    const fake = await openPage("Administration", {
      twoStep: { policy: "administrators_only", enabledFor: [ADMIN] },
    });
    const title = await pageTitle("Two-Step Verification");
    await waitFor(() => {
      expect(title).toHaveFocus();
    });
    expect(screen.getByText("No unsaved changes.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save Changes" })).toBeDisabled();
    expect(screen.getByText(/1 of 3 people use two-step verification/)).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Everyone"));
    expect(
      screen.getByText("Unsaved changes. The table below already shows their effect."),
    ).toBeInTheDocument();
    // The preview: Test Person must now set it up.
    const people = screen.getByRole("table");
    const row = within(people).getByText(FAKE_USER.email).closest("tr");
    expect(row && within(row).getByText("Set Up At Next Sign-In")).toBeInTheDocument();

    click("Save Changes");
    await confirmWithCode(fake);
    expect(await screen.findByText(/^Saved\. People who now need/)).toBeInTheDocument();
    expect(fake.sent("/admin/two-step").at(-1)).toMatchObject({ policy: "everyone" });
    await waitFor(() => {
      expect(screen.getByText("No unsaved changes.")).toBeInTheDocument();
    });
  });

  it("resets someone's two-step verification with a reason", async () => {
    const fake = await openPage("Administration", {
      twoStep: { policy: "optional", enabledFor: [ADMIN, FAKE_USER.email] },
    });
    await pageTitle("Two-Step Verification");
    // Your own row links to Account Security instead.
    const people = screen.getByRole("table");
    const mine = within(people).getByText(ADMIN).closest("tr");
    expect(mine && within(mine).getByRole("button", { name: "Account Security" })).toBeTruthy();

    click(`Reset Two-Step Verification For ${FAKE_USER.name}`);
    await confirmWithCode(fake);
    const dialog = await screen.findByRole("alertdialog", {
      name: `Reset Two-Step Verification For ${FAKE_USER.name}?`,
    });
    expect(
      within(dialog).getByText(/stays off until they turn it on again in Account Security/),
    ).toBeInTheDocument();
    fireEvent.change(within(dialog).getByLabelText(/Reason/), {
      target: { value: "lost phone, confirmed by phone call" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Reset Two-Step Verification" }));
    expect(
      await screen.findByText(
        `Two-step verification reset for ${FAKE_USER.name}. Recorded in the audit log.`,
      ),
    ).toBeInTheDocument();
    expect(fake.sent(`/admin/two-step/people/u2/reset`)).toEqual([
      { reason: "lost phone, confirmed by phone call" },
    ]);
    await waitFor(() => {
      const row = within(screen.getByRole("table")).getByText(FAKE_USER.email).closest("tr");
      // The status line ("Reset <when> by <name>"), not the two Reset buttons.
      expect(
        row && within(row).getByText(/^Reset (?!Two-Step$|WeMailIt Password$)/),
      ).toBeInTheDocument();
    });
  });

  it("is not offered to people who are not administrators", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("local", FAKE_USER.email, FAKE_USER.password);
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_USER.name}` }));
    const menu = screen.getByRole("menu", { name: "Account" });
    expect(within(menu).getByRole("menuitem", { name: "Account Security" })).toBeInTheDocument();
    expect(within(menu).queryByRole("menuitem", { name: "Administration" })).toBeNull();
  });
});
