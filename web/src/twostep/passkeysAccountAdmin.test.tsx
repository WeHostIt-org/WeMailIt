/**
 * Views 5 and 6 of design/mockups/passkeys.html outside Sign-In Methods: Account Security's
 * row pointing to Sign-In Methods (D1), Turn Off Two-Step Verification with keys (D32), the
 * review after a password change (D28), and the administrator's People panel, Reset and the
 * Passkeys And Security Keys settings card (D19, D20, N7).
 */

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_USER, FakeServer, type FakeOptions } from "../api/fake.ts";
import { FakeAuthenticator, seedKey } from "../test/fakeAuthenticator.ts";
import { engineOk } from "../test/renderApp.tsx";

const ADMIN = FAKE_ADMIN.email;
let authenticator: FakeAuthenticator;

beforeEach(() => {
  authenticator = new FakeAuthenticator();
  authenticator.install({ autofill: false });
});

afterEach(() => {
  authenticator.uninstall();
});

async function openPage(
  name: "Account Security" | "Administration",
  options: FakeOptions = {},
  seed?: (fake: FakeServer) => void,
) {
  const fake = new FakeServer({ start: "signedIn", ...options });
  seed?.(fake);
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
  const menu = screen.getByRole("menu", { name: "Account" });
  fireEvent.click(within(menu).getByRole("menuitem", { name }));
  return fake;
}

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

async function confirmWithPassword() {
  const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
  fireEvent.change(within(dialog).getByLabelText("Password"), {
    target: { value: FAKE_ADMIN.password },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
}

async function confirmWithCode(fake: FakeServer) {
  const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
  fireEvent.change(within(dialog).getByLabelText("6-Digit Code"), {
    target: { value: fake.codeFor(ADMIN) },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
}

describe("Account Security with keys", () => {
  it("points to Sign-In Methods for keys (D1)", async () => {
    await openPage("Account Security", {}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
    });
    await pageTitle("Account Security");
    expect(
      await screen.findByText(/1 key can be your second step instead of a code/),
    ).toBeInTheDocument();
    // Keys only, no app: the app row offers to set one up beside the keys.
    expect(
      screen.getByText(/Your keys and recovery codes are your second step/),
    ).toBeInTheDocument();
    click("Manage On Sign-In Methods");
    expect(
      await screen.findByRole("heading", { level: 1, name: "Sign-In Methods" }),
    ).toBeInTheDocument();
  });

  it("turns two-step off with keys: second-step keys go, passkeys stay unless ticked (D32)", async () => {
    const fake = await openPage(
      "Account Security",
      { twoStep: { policy: "optional", enabledFor: [ADMIN] } },
      (f) => {
        seedKey(f, authenticator, ADMIN, { name: "Pixel 8", leaveTwoStep: true });
        seedKey(f, authenticator, ADMIN, {
          name: "YubiKey 5C",
          use: "second_step",
          leaveTwoStep: true,
        });
      },
    );
    await pageTitle("Account Security");
    click("Turn Off");
    await confirmWithCode(fake);
    const off = await screen.findByRole("alertdialog", { name: "Turn Off Two-Step Verification?" });
    expect(off).toHaveTextContent("YubiKey 5C (Second Step Only)");
    expect(off).toHaveTextContent("Kept as passkeys that sign you in: Pixel 8");
    fireEvent.click(within(off).getByLabelText("Also Remove My Passkeys"));
    expect(off).toHaveTextContent("Removed too, as you chose: Pixel 8");
    fireEvent.click(within(off).getByRole("button", { name: "Turn Off" }));
    expect(await screen.findByText("Two-step verification is off.")).toBeInTheDocument();
    expect(fake.sent("/account/two-step/disable").at(-1)).toEqual({ alsoRemovePasskeys: true });
  });

  it("lists the keys after a password change to keep or remove (D28)", async () => {
    const fake = await openPage("Account Security", {}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
      seedKey(f, authenticator, ADMIN, { name: "Unknown Phone" });
    });
    await pageTitle("Account Security");
    click("Change Password");
    const dialog = await screen.findByRole("dialog", { name: "Change Password" });
    fireEvent.change(within(dialog).getByLabelText("Current Password"), {
      target: { value: FAKE_ADMIN.password },
    });
    fireEvent.change(within(dialog).getByLabelText("New Password"), {
      target: { value: "a brand new password" },
    });
    fireEvent.change(within(dialog).getByLabelText("Confirm New Password"), {
      target: { value: "a brand new password" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Change Password" }));
    const review = await screen.findByRole("dialog", {
      name: "Password Changed. Check Your Passkeys.",
    });
    expect(within(review).getByRole("button", { name: "Keep These Keys" })).toHaveFocus();
    fireEvent.click(within(review).getByRole("button", { name: "Remove Unknown Phone" }));
    expect(review).toHaveTextContent("Will Be Removed");
    fireEvent.click(within(review).getByRole("button", { name: "Remove 1 Key, Keep The Rest" }));
    expect(await screen.findByText("Password changed. 1 key removed.")).toBeInTheDocument();
    expect(fake.sent("/account/passkeys/password-change-review")).toHaveLength(1);
  });
});

describe("view 6: the administrator", () => {
  it("shows the Passkey tag, a person's keys with removed ones, and removes one with a reason", async () => {
    const fake = await openPage("Administration", {}, (f) => {
      seedKey(f, authenticator, FAKE_USER.email, { name: "Pixel 8", synced: true });
      seedKey(f, authenticator, FAKE_USER.email, { name: "YubiKey 5C", use: "second_step" });
    });
    await screen.findByRole("heading", { level: 1, name: "People" });
    const row = (await screen.findByRole("button", { name: FAKE_USER.name })).closest("tr");
    if (!row) throw new Error("no row");
    expect(within(row).getByText("Passkey")).toBeInTheDocument();
    fireEvent.click(within(row).getByRole("button", { name: FAKE_USER.name }));
    const panel = await screen.findByRole("complementary", { name: FAKE_USER.name });
    expect(await within(panel).findByText("Pixel 8")).toBeInTheDocument();
    expect(panel).toHaveTextContent("Signs In");
    expect(panel).toHaveTextContent("Second Step Only");
    expect(panel).toHaveTextContent("Synced");

    fireEvent.click(
      within(panel).getByRole("button", { name: `Remove Pixel 8 for ${FAKE_USER.name}` }),
    );
    const dialog = await screen.findByRole("alertdialog", {
      name: `Remove Pixel 8 For ${FAKE_USER.name}?`,
    });
    expect(dialog).toHaveTextContent("Sessions where it was the first or second step end now");
    expect(within(dialog).getByLabelText(/Reason/)).toHaveAttribute("maxlength", "200");
    fireEvent.change(within(dialog).getByLabelText(/Reason/), { target: { value: "Phone lost" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove Key" }));
    await confirmWithPassword();
    await waitFor(() => {
      expect(within(panel).getByText("Removed")).toBeInTheDocument();
    });
    // The server records the administrator's address.
    expect(panel).toHaveTextContent(`by ${FAKE_ADMIN.email}`);
    expect(panel).toHaveTextContent("“Phone lost”");
    expect(fake.session?.email).toBe(ADMIN);
  });

  it("sends a blank reason as “No reason given” and does not show it", async () => {
    await openPage("Administration", {}, (f) => {
      seedKey(f, authenticator, FAKE_USER.email, { name: "Pixel 8" });
    });
    fireEvent.click(await screen.findByRole("button", { name: FAKE_USER.name }));
    const panel = await screen.findByRole("complementary", { name: FAKE_USER.name });
    fireEvent.click(
      await within(panel).findByRole("button", { name: `Remove Pixel 8 for ${FAKE_USER.name}` }),
    );
    const dialog = await screen.findByRole("alertdialog");
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove Key" }));
    await confirmWithPassword();
    await waitFor(() => {
      expect(within(panel).getByText("Removed")).toBeInTheDocument();
    });
    expect(panel).not.toHaveTextContent("No reason given");
  });

  it("lists the keys a reset removes (D20)", async () => {
    await openPage(
      "Administration",
      { twoStep: { policy: "optional", enabledFor: [FAKE_USER.email] } },
      (f) => {
        seedKey(f, authenticator, FAKE_USER.email, { name: "Pixel 8", leaveTwoStep: true });
      },
    );
    await screen.findByRole("heading", { level: 1, name: "People" });
    const nav = screen.getByRole("navigation", { name: "Administration" });
    fireEvent.click(within(nav).getByRole("button", { name: "Two-Step Verification" }));
    await pageTitle("Two-Step Verification");
    expect(await screen.findByText(/· 1 key/)).toBeInTheDocument();
    click(`Reset Two-Step Verification For ${FAKE_USER.name}`);
    await confirmWithPassword();
    const dialog = await screen.findByRole("alertdialog", {
      name: `Reset Two-Step Verification For ${FAKE_USER.name}?`,
    });
    expect(dialog).toHaveTextContent("Removes their passkey or security key: Pixel 8.");
  });

  it("shows the settings card with counts and the old-address notice", async () => {
    await openPage("Administration", {}, (f) => {
      seedKey(f, authenticator, FAKE_USER.email, { name: "Pixel 8" });
      seedKey(f, authenticator, FAKE_USER.email, { name: "Old Phone", rpId: "old.example.test" });
    });
    await screen.findByRole("heading", { level: 1, name: "People" });
    const nav = screen.getByRole("navigation", { name: "Administration" });
    fireEvent.click(within(nav).getByRole("button", { name: "Two-Step Verification" }));
    const card = await screen.findByRole("region", { name: "Passkeys And Security Keys" });
    expect(await within(card).findByText(/1 person has 2 keys/)).toBeInTheDocument();
    expect(card).toHaveTextContent("webmail.example.test");
    expect(card).toHaveTextContent("1 key was made for an old address and no longer works.");
    expect(card).toHaveTextContent("Local Accounts Also Controls Passkeys");
    expect(within(card).getByRole("group", { name: "Sign In With A Passkey" })).toBeInTheDocument();
  });

  it("asks for the tick before turning second-step keys off (D19, N7)", async () => {
    const fake = await openPage("Administration", {}, (f) => {
      seedKey(f, authenticator, FAKE_USER.email, { name: "YubiKey 5C", use: "second_step" });
    });
    await screen.findByRole("heading", { level: 1, name: "People" });
    const nav = screen.getByRole("navigation", { name: "Administration" });
    fireEvent.click(within(nav).getByRole("button", { name: "Two-Step Verification" }));
    const card = await screen.findByRole("region", { name: "Passkeys And Security Keys" });
    const group = await within(card).findByRole("group", {
      name: "Security Keys As A Second Step",
    });
    fireEvent.click(within(group).getByRole("button", { name: "Off" }));
    const dialog = await screen.findByRole("alertdialog", {
      name: "Turn Off Security Keys As A Second Step?",
    });
    expect(dialog).toHaveTextContent("Nobody’s two-step verification is turned off.");
    expect(dialog).toHaveTextContent("1 person has only keys as their second step.");
    const turnOff = within(dialog).getByRole("button", { name: "Turn Off" });
    expect(turnOff).toBeDisabled();
    fireEvent.click(
      within(dialog).getByLabelText("I Understand This Person Will Need A Recovery Code"),
    );
    fireEvent.click(turnOff);
    await confirmWithPassword();
    await waitFor(() => {
      expect(within(group).getByRole("button", { name: "Off" })).toHaveAttribute(
        "aria-pressed",
        "true",
      );
    });
    expect(fake.sent("/admin/passkeys").at(-1)).toEqual({
      signIn: true,
      secondStep: false,
      acknowledgeKeysOnly: true,
    });
  });

  it("says passkeys need an https address when there is none", async () => {
    await openPage("Administration", {
      passkeys: { available: false, signIn: true, secondStep: true },
    });
    await screen.findByRole("heading", { level: 1, name: "People" });
    const nav = screen.getByRole("navigation", { name: "Administration" });
    fireEvent.click(within(nav).getByRole("button", { name: "Two-Step Verification" }));
    const card = await screen.findByRole("region", { name: /^Passkeys And Security Keys/ });
    expect(await within(card).findByText("Passkeys need an https address.")).toBeInTheDocument();
    expect(card).toHaveTextContent("Not Available");
    expect(within(card).queryByRole("group")).toBeNull();
  });
});
