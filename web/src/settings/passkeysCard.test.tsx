/**
 * Views 3, 4 and 5 of design/mockups/passkeys.html: the Passkeys And Security Keys card on
 * Sign-In Methods, adding a key after Confirm It Is You (one proof per key, D29), the first
 * key turning two-step verification on, and Rename, Remove and Replace. A fake
 * authenticator stands behind `navigator.credentials`.
 */

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ClientsContext } from "../api/clientsContext.ts";
import { FAKE_ADMIN, FakeServer, type FakeOptions } from "../api/fake.ts";
import type { PasskeyList } from "../api/passkeyTypes.ts";
import { cardModel, type CardInput } from "../passkeys/cardModel.ts";
import { keyMeta, kindTag, useTag } from "../passkeys/text.ts";
import { FakeAuthenticator, seedKey } from "../test/fakeAuthenticator.ts";
import { SignInMethodsPage } from "./SignInMethodsPage.tsx";

const ADMIN = FAKE_ADMIN.email;
let authenticator: FakeAuthenticator;

beforeEach(() => {
  authenticator = new FakeAuthenticator();
});

afterEach(() => {
  authenticator.uninstall();
  vi.restoreAllMocks();
});

async function renderPage(
  options: FakeOptions = {},
  seed?: (fake: FakeServer) => void,
  install = true,
) {
  const fake = new FakeServer({ start: "signedIn", ...options });
  seed?.(fake);
  await fake.auth.getSession();
  if (install) authenticator.install({ autofill: false });
  const toast = vi.fn<(message: string) => void>();
  render(
    <ClientsContext.Provider value={fake}>
      <SignInMethodsPage toast={toast} navigate={vi.fn()} returned={null} />
    </ClientsContext.Provider>,
  );
  const region = await screen.findByRole("region", {
    name: /^(Passkeys And Security Keys|Security Keys)/,
  });
  await waitFor(() => {
    expect(within(region).queryByText("Loading your passkeys…")).toBeNull();
  });
  return {
    fake,
    toast,
    region: () =>
      screen.getByRole("region", { name: /^(Passkeys And Security Keys|Security Keys)/ }),
  };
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
  return dialog;
}

const LIST: PasskeyList = {
  keys: [],
  maxKeys: 10,
  addUse: "sign_in",
  addBlocked: null,
  signInAllowed: true,
  secondStepAllowed: true,
  twoStepOn: false,
  recoveryCodesLeft: 0,
};
const INPUT: CardInput = {
  list: LIST,
  method: "local_accounts",
  recoverySession: false,
  hasPassword: true,
  ssoName: null,
  browserCan: true,
};

describe("view 3: what the card says for each kind of person and state", () => {
  it("a WeMailIt-password person adds passkeys that sign in", () => {
    const m = cardModel(INPUT);
    expect(m.variant).toBe("full");
    expect(m.title).toBe("Passkeys And Security Keys");
    expect(m.addPasskey).toEqual({ label: "Add A Passkey", enabled: true });
    expect(m.addKey).toEqual({ label: "Add A Security Key", enabled: true });
    expect(m.desc).toContain("instead of your password");
    expect(m.why).toBeNull();
  });

  it("a Mail Account person gets security keys for the second step only (D11)", () => {
    const m = cardModel({
      ...INPUT,
      method: "mailbox_login",
      hasPassword: false,
      list: { ...LIST, addUse: "second_step" },
    });
    expect(m.variant).toBe("mailbox");
    expect(m.title).toBe("Security Keys");
    expect(m.secondStepOnly).toBe(true);
    expect(m.addPasskey).toBeNull();
    expect(m.addKey?.label).toBe("Add A Security Key");
    expect(m.desc).toContain("never signs you in by itself");
  });

  it("a single sign-on person gets only Add A Security Key, and the provider note (D12)", () => {
    const m = cardModel({
      ...INPUT,
      method: "single_sign_on",
      hasPassword: false,
      ssoName: "Example SSO",
      list: { ...LIST, addUse: "second_step" },
    });
    expect(m.variant).toBe("sso");
    expect(m.addPasskey).toBeNull();
    expect(m.addKey?.label).toBe("Add A Security Key");
    expect(m.footNote).toContain("Ask whether Example SSO offers passkeys");
    expect(m.desc).toContain("WeMailIt adds no passkey sign-in for you");
  });

  it("a password person in a single sign-on session adds second-step keys only", () => {
    const m = cardModel({
      ...INPUT,
      method: "single_sign_on",
      ssoName: "Example SSO",
      list: { ...LIST, addUse: "second_step" },
    });
    expect(m.variant).toBe("otherSession");
    expect(m.addPasskey).toEqual({ label: "Add A Passkey", enabled: false });
    expect(m.addKey).toEqual({ label: "Add A Second-Step Key", enabled: true });
    expect(m.why).toContain("sign in with your WeMailIt password");
  });

  it("the recovery sign-in is read-only, checked before `unavailable` (recheck note 3)", () => {
    const m = cardModel({
      ...INPUT,
      recoverySession: true,
      list: { ...LIST, addUse: "second_step", addBlocked: "unavailable" },
    });
    expect(m.variant).toBe("recovery");
    expect(m.editable).toBe(false);
    expect(m.addKey).toBeNull();
    expect(m.notOnServer).toBe(false);
    expect(m.desc).toContain("recovery sign-in, which cannot change passkeys");
  });

  it("tells `unavailable` apart from not on this server (recheck note 2)", () => {
    const off = cardModel({
      ...INPUT,
      list: { ...LIST, addBlocked: "unavailable", signInAllowed: false, secondStepAllowed: false },
    });
    expect(off.notOnServer).toBe(true);
    expect(off.addPasskey).toBeNull();
    expect(off.desc).toContain("secure https address");

    // No https address: both switches may still be on.
    const noHttps = cardModel({ ...INPUT, list: { ...LIST, addBlocked: "unavailable" } });
    expect(noHttps.notOnServer).toBe(true);
    expect(noHttps.why).toBeNull();

    const keysOffNoTwoStep = cardModel({
      ...INPUT,
      list: { ...LIST, addBlocked: "unavailable", secondStepAllowed: false },
    });
    expect(keysOffNoTwoStep.notOnServer).toBe(false);
    expect(keysOffNoTwoStep.addPasskey?.enabled).toBe(false);
    expect(keysOffNoTwoStep.why).toContain("A first key would also turn on two-step verification");

    const keysOffSecondStep = cardModel({
      ...INPUT,
      method: "mailbox_login",
      hasPassword: false,
      list: { ...LIST, addUse: "second_step", addBlocked: "unavailable", secondStepAllowed: false },
    });
    expect(keysOffSecondStep.why).toContain("turned off security keys as a second step");
  });

  it("says why adding is blocked in plain words", () => {
    const why = (addBlocked: PasskeyList["addBlocked"]) =>
      cardModel({ ...INPUT, list: { ...LIST, addUse: "second_step", addBlocked } }).why;
    expect(why("limit")).toBe("You have 10 keys, the most allowed. Remove one to add another.");
    expect(why("no_second_step_yet")).toContain("when WeMailIt asks for a second step at sign-in");
    expect(why("second_step_never_asked")).toContain(
      "does not ask for a second step after single sign-on",
    );
    expect(why("recovery_session")).toContain("The recovery sign-in cannot add passkeys");
    expect(cardModel({ ...INPUT, browserCan: false }).why).toContain(
      "This browser cannot add or use passkeys",
    );
  });

  it("never calls a key a way to sign in while passkey sign-in is off, nor a second-step key a Passkey (D27)", () => {
    const key = {
      id: "k",
      name: "YubiKey 5C",
      label: "passkey" as const,
      use: "second_step" as const,
      synced: false,
      createdAt: 1_800_000_000,
      lastUsedAt: null,
      state: "usable" as const,
    };
    expect(kindTag(key)).toBe("Security Key");
    expect(useTag(key, { signInAllowed: true })).toBe("Second Step Only");
    const passkey = { ...key, use: "sign_in" as const };
    expect(kindTag(passkey)).toBe("Passkey");
    expect(useTag(passkey, { signInAllowed: true })).toBe("Signs In");
    expect(useTag(passkey, { signInAllowed: false })).toBe("Sign-In Off");
    expect(keyMeta(passkey)).toContain("Not used yet · On one device");
  });
});

describe("view 3 on the page", () => {
  it("shows an empty card with its add buttons", async () => {
    const { region } = await renderPage();
    expect(region()).toHaveTextContent("None");
    expect(within(region()).getByText(/You have no passkeys yet/)).toBeInTheDocument();
    expect(within(region()).getByRole("button", { name: "Add A Passkey" })).toBeEnabled();
    expect(within(region()).getByRole("button", { name: "Add A Security Key" })).toBeEnabled();
  });

  it("lists keys with Signs In or Second Step Only, Paused and For An Old Address", async () => {
    const { region } = await renderPage({}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8", synced: true });
      seedKey(f, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
      seedKey(f, authenticator, ADMIN, { name: "Copied Key", paused: true });
      seedKey(f, authenticator, ADMIN, { name: "Old Laptop", rpId: "old.example.test" });
    });
    const list = within(region()).getByRole("list", { name: "Your Passkeys And Security Keys" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows).toHaveLength(4);
    const row = (name: string) => rows.find((r) => r.textContent.includes(name)) as HTMLElement;
    expect(row("Pixel 8")).toHaveTextContent("Passkey");
    expect(row("Pixel 8")).toHaveTextContent("Signs In");
    expect(row("Pixel 8")).toHaveTextContent("Synced to your other devices");
    expect(row("YubiKey 5C")).toHaveTextContent("Security Key");
    expect(row("YubiKey 5C")).toHaveTextContent("Second Step Only");
    expect(row("YubiKey 5C")).not.toHaveTextContent(/\bPasskey\b(?! Or)/);
    expect(row("Copied Key")).toHaveTextContent("Paused");
    expect(
      within(row("Copied Key")).queryByRole("button", { name: "Rename Copied Key" }),
    ).toBeNull();
    expect(row("Old Laptop")).toHaveTextContent("For An Old Address");
    expect(region()).toHaveTextContent("4 Added");
    // View 7: what to do when a phone or key is lost.
    expect(region()).toHaveTextContent(
      "Lost a phone or key? Remove it here. Your other keys keep working.",
    );
    // No credential id is ever shown.
    for (const c of authenticator.credentials) expect(region()).not.toHaveTextContent(c.id);
  });

  it("says no key signs in while passkey sign-in is off", async () => {
    const { region } = await renderPage(
      { passkeys: { available: true, signIn: false, secondStep: true } },
      (f) => {
        seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
      },
    );
    expect(region()).toHaveTextContent("Passkey sign-in is turned off on this server");
    expect(region()).toHaveTextContent("Sign-In Off");
    expect(region()).not.toHaveTextContent("Signs In");
  });

  it("says passkeys are not available on a server without https", async () => {
    const { region } = await renderPage({
      passkeys: { available: false, signIn: true, secondStep: true },
    });
    expect(region()).toHaveTextContent("Not Available On This Server");
    expect(within(region()).queryByRole("button", { name: "Add A Passkey" })).toBeNull();
  });

  it("is read-only on the recovery sign-in", async () => {
    const { region } = await renderPage({}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
      f.sessionsFromRecovery();
    });
    expect(region()).toHaveTextContent("recovery sign-in, which cannot change passkeys");
    expect(within(region()).queryByRole("button", { name: /^Add/ })).toBeNull();
    expect(within(region()).queryByRole("button", { name: "Remove Pixel 8" })).toBeNull();
  });

  it("offers only second-step keys in a single sign-on session", async () => {
    const { region } = await renderPage({ singleSignOn: { allowAdministrators: true } }, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
      f.sessionsFromSingleSignOn();
    });
    expect(within(region()).getByRole("button", { name: "Add A Passkey" })).toBeDisabled();
    expect(within(region()).getByRole("button", { name: "Add A Second-Step Key" })).toBeEnabled();
    expect(region()).toHaveTextContent(
      "To add a passkey that signs you in, sign in with your WeMailIt password",
    );
  });

  it("waits for the first second step when single sign-on has two-step off", async () => {
    const { region } = await renderPage({ singleSignOn: { allowAdministrators: true } }, (f) => {
      f.sessionsFromSingleSignOn();
    });
    expect(within(region()).getByRole("button", { name: "Add A Second-Step Key" })).toBeDisabled();
    expect(region()).toHaveTextContent(/second step/);
  });

  it("says why it cannot add keys in a browser without passkeys", async () => {
    const { region } = await renderPage({}, undefined, false);
    expect(region()).toHaveTextContent("This browser cannot add or use passkeys");
    expect(within(region()).getByRole("button", { name: "Add A Passkey" })).toBeDisabled();
  });
});

describe("view 4: adding a key", () => {
  it("confirms first, names the key, and the first key turns two-step on with codes", async () => {
    const { fake } = await renderPage();
    click("Add A Passkey");
    const confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    expect(confirm).toHaveTextContent("each key you add needs its own confirmation");
    await confirmWithPassword();
    const add = await screen.findByRole("dialog", { name: "Add A Passkey" });
    // View 8: at phone width this dialog is a sheet at the bottom (passkeys.css).
    expect(add).toHaveClass("pk-sheet");
    const name = within(add).getByLabelText("Name");
    fireEvent.change(name, { target: { value: "  " } });
    fireEvent.click(within(add).getByRole("button", { name: "Continue" }));
    expect(await within(add).findByText("Give the key a name.")).toBeInTheDocument();
    fireEvent.change(name, { target: { value: "Pixel 8" } });
    fireEvent.click(within(add).getByRole("button", { name: "Continue" }));
    const codes = await screen.findByRole("dialog", { name: "Save Your Recovery Codes" });
    expect(codes).toHaveTextContent("Two-step verification is now on");
    expect(codes).toHaveTextContent("“Pixel 8”");
    // The list behind reloads with the new key, and the focus stays in the codes (M3).
    await within(
      await screen.findByRole("list", { name: "Your Passkeys And Security Keys" }),
    ).findByText("Pixel 8");
    expect(codes.contains(document.activeElement)).toBe(true);
    // Add A Passkey hints this device or a phone first (L2).
    expect(authenticator.calls.at(-1)?.hints).toEqual(["client-device", "hybrid"]);
    fireEvent.click(within(codes).getByLabelText("I Have Saved These Codes"));
    fireEvent.click(within(codes).getByRole("button", { name: "Done" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(await screen.findByText("Pixel 8")).toBeInTheDocument();
    // Only then the new key's row takes the focus.
    await waitFor(() => {
      expect(document.activeElement).toHaveTextContent("Pixel 8");
    });
    expect(fake.sent("/account/passkeys/register/begin")).toEqual([{ name: "Pixel 8" }]);
  });

  it("keeps a proof the server did not use: a refused start asks no second proof (L1)", async () => {
    const { fake } = await renderPage();
    vi.spyOn(fake.passkeys, "registerBegin").mockResolvedValueOnce({
      kind: "throttled",
      retryAfterSeconds: 30,
    });
    click("Add A Passkey");
    await confirmWithPassword();
    const add = await screen.findByRole("dialog", { name: "Add A Passkey" });
    fireEvent.change(within(add).getByLabelText("Name"), { target: { value: "Pixel 8" } });
    fireEvent.click(within(add).getByRole("button", { name: "Continue" }));
    expect(await within(add).findByText(/Too many/)).toBeInTheDocument();
    fireEvent.click(within(add).getByRole("button", { name: "Continue" }));
    expect(await screen.findByRole("dialog", { name: "Save Your Recovery Codes" })).toBeVisible();
    expect(fake.sent("/account/confirm")).toHaveLength(1);
  });

  it("asks for a new proof on Try Again after a cancel (D29)", async () => {
    const { fake } = await renderPage();
    click("Add A Passkey");
    await confirmWithPassword();
    const add = await screen.findByRole("dialog", { name: "Add A Passkey" });
    authenticator.next.push("cancel");
    fireEvent.click(within(add).getByRole("button", { name: "Continue" }));
    fireEvent.click(await within(add).findByRole("button", { name: "Try Again" }));
    await confirmWithPassword();
    expect(await screen.findByRole("dialog", { name: "Save Your Recovery Codes" })).toBeVisible();
    expect(fake.sent("/account/confirm")).toHaveLength(2);
  });

  it("asks again for the next key (one proof per key, D29)", async () => {
    const { toast } = await renderPage({}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
    });
    click("Add A Security Key");
    const confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    // Two-step is on with keys only (no app): a key answers first, or a recovery code.
    expect(within(confirm).queryByLabelText("Password")).toBeNull();
    expect(
      within(confirm).getByRole("button", { name: "Use A Recovery Code Instead" }),
    ).toBeInTheDocument();
    click("Use A Passkey Or Security Key");
    const add = await screen.findByRole("dialog", { name: "Add A Security Key" });
    authenticator.device = "usb";
    fireEvent.change(within(add).getByLabelText("Name"), { target: { value: "YubiKey 5C" } });
    fireEvent.click(within(add).getByRole("button", { name: "Continue" }));
    await waitFor(() => {
      expect(toast).toHaveBeenCalledWith("YubiKey 5C Added.");
    });
    click("Add A Passkey");
    expect(await screen.findByRole("dialog", { name: "Confirm It Is You" })).toBeInTheDocument();
  });

  it("says nothing was added when the window is cancelled or the key is already there", async () => {
    await renderPage();
    click("Add A Passkey");
    await confirmWithPassword();
    const add = await screen.findByRole("dialog", { name: "Add A Passkey" });
    authenticator.next.push("cancel");
    fireEvent.click(within(add).getByRole("button", { name: "Continue" }));
    expect(await within(add).findByText(/Nothing was added/)).toBeInTheDocument();
    expect(within(add).getByRole("button", { name: "Try Again" })).toBeInTheDocument();
  });

  it("confirms with a recovery code and shows how many are left", async () => {
    await renderPage({}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8", use: "second_step" });
      f.passkeyState.secondStep = false;
    });
    click("Add A Passkey");
    const dialog = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    expect(dialog).toHaveTextContent("Each confirmation uses up one code.");
    expect(dialog).toHaveTextContent("You have 10 recovery codes left.");
  });
});

describe("view 5: rename, remove and replace", () => {
  it("renames a key without a proof", async () => {
    const { fake, toast } = await renderPage({}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
    });
    click("Rename Pixel 8");
    const dialog = await screen.findByRole("dialog", { name: "Rename Pixel 8" });
    fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "Work Phone" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(toast).toHaveBeenCalledWith("Renamed to Work Phone.");
    });
    expect(await screen.findByText("Work Phone")).toBeInTheDocument();
    expect(fake.sent("/account/confirm")).toEqual([]);
  });

  it("removes a key after Confirm It Is You", async () => {
    const { fake, toast } = await renderPage({}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
      seedKey(f, authenticator, ADMIN, { name: "Work Laptop" });
    });
    click("Remove Pixel 8");
    const dialog = await screen.findByRole("alertdialog", { name: "Remove Pixel 8?" });
    expect(dialog).toHaveTextContent("It no longer signs you in to WeMailIt");
    expect(dialog).toHaveTextContent("You keep your password, your other keys and your mail.");
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove Pixel 8" }));
    const confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Use A Recovery Code Instead" }));
    fireEvent.change(within(confirm).getByLabelText("Recovery Code"), {
      target: { value: fake.recoveryCodesOf(ADMIN)[0] },
    });
    fireEvent.click(within(confirm).getByRole("button", { name: "Continue" }));
    await waitFor(() => {
      expect(toast).toHaveBeenCalledWith("Pixel 8 Removed.");
    });
    await waitFor(() => {
      expect(screen.queryByText("Pixel 8")).toBeNull();
    });
  });

  it("warns that the last second step leaves only recovery codes, and offers Replace", async () => {
    await renderPage({}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
    });
    click("Remove YubiKey 5C");
    const dialog = await screen.findByRole("alertdialog", { name: "Remove YubiKey 5C?" });
    expect(dialog).toHaveTextContent("This is your only second step.");
    expect(dialog).toHaveTextContent("You have 10 recovery codes left.");
    expect(
      within(dialog).getByRole("button", { name: "Replace With A New Key" }),
    ).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Replace With A New Key" }));
    await screen.findByRole("dialog", { name: "Confirm It Is You" });
    click("Use A Passkey Or Security Key");
    expect(await screen.findByRole("dialog", { name: "Replace YubiKey 5C" })).toBeInTheDocument();
  });

  it("finishes a Replace: the new key is saved and the old one removed", async () => {
    const { fake, toast } = await renderPage({}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
    });
    click("Remove YubiKey 5C");
    const dialog = await screen.findByRole("alertdialog", { name: "Remove YubiKey 5C?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Replace With A New Key" }));
    await screen.findByRole("dialog", { name: "Confirm It Is You" });
    click("Use A Passkey Or Security Key");
    const replace = await screen.findByRole("dialog", { name: "Replace YubiKey 5C" });
    authenticator.device = "usb";
    fireEvent.change(within(replace).getByLabelText("Name"), {
      target: { value: "YubiKey 5 NFC" },
    });
    fireEvent.click(within(replace).getByRole("button", { name: "Continue" }));
    await waitFor(() => {
      expect(toast).toHaveBeenCalledWith("YubiKey 5 NFC Added. YubiKey 5C Removed.");
    });
    // The old key was a security key: the new one hints a key too (L7, L2).
    expect(authenticator.calls.at(-1)?.hints).toEqual(["security-key"]);
    expect(fake.sent("/account/passkeys/register/begin").at(-1)).toMatchObject({
      name: "YubiKey 5 NFC",
    });
    expect(await screen.findByText("YubiKey 5 NFC")).toBeInTheDocument();
    expect(screen.queryByText("YubiKey 5C")).toBeNull();
  });

  it("offers Replace at the 10-key limit, since a replace adds nothing (L7)", async () => {
    await renderPage({}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
      for (let i = 1; i <= 9; i++)
        seedKey(f, authenticator, ADMIN, { name: `Paused ${String(i)}`, paused: true });
    });
    click("Remove YubiKey 5C");
    const dialog = await screen.findByRole("alertdialog", { name: "Remove YubiKey 5C?" });
    expect(dialog).toHaveTextContent("This is your only second step.");
    expect(
      within(dialog).getByRole("button", { name: "Replace With A New Key" }),
    ).toBeInTheDocument();
  });

  it("removes the key this session signed in with, and says this browser is signed out", async () => {
    const { fake } = await renderPage({}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
      seedKey(f, authenticator, ADMIN, { name: "Work Laptop" });
      const key = f.passkeyState.keys.find((k) => k.name === "Pixel 8");
      if (key) f.sessionsFromPasskey(key.id);
    });
    click("Remove Pixel 8");
    const dialog = await screen.findByRole("alertdialog", { name: "Remove Pixel 8?" });
    expect(dialog).toHaveTextContent(
      "If you signed in with it here, this browser is signed out too.",
    );
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove Pixel 8" }));
    const confirm = await screen.findByRole("dialog", { name: "Confirm It Is You" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Use A Recovery Code Instead" }));
    fireEvent.change(within(confirm).getByLabelText("Recovery Code"), {
      target: { value: fake.recoveryCodesOf(ADMIN)[0] },
    });
    fireEvent.click(within(confirm).getByRole("button", { name: "Continue" }));
    await waitFor(() => {
      expect(fake.session).toBeNull();
    });
  });

  it("refuses to remove the only second step when no recovery codes are left", async () => {
    await renderPage({}, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
      f.useUpRecoveryCodes(ADMIN);
    });
    click("Remove YubiKey 5C");
    const dialog = await screen.findByRole("alertdialog", { name: "Remove YubiKey 5C?" });
    expect(dialog).toHaveTextContent("you have no recovery codes left");
    expect(within(dialog).queryByRole("button", { name: "Remove YubiKey 5C" })).toBeNull();
    expect(
      within(dialog).getByRole("button", { name: "Replace With A New Key" }),
    ).toBeInTheDocument();
  });
});
