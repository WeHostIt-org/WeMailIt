/**
 * Views 1 and 2 of design/mockups/passkeys.html in the browser: Sign In With A Passkey on
 * the sign-in page (button and autofill, every notice) and a security key as the second
 * step, with a fake authenticator behind `navigator.credentials`.
 */

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FAKE_USER, FakeServer, type FakeOptions } from "../api/fake.ts";
import { FakeAuthenticator, seedKey } from "../test/fakeAuthenticator.ts";
import { engineOk } from "../test/renderApp.tsx";
import { SIGN_IN_TEXT } from "./text.ts";

const ADMIN = FAKE_ADMIN.email;
let authenticator: FakeAuthenticator;

beforeEach(() => {
  localStorage.removeItem("wemailit.secondStep");
  authenticator = new FakeAuthenticator();
});

afterEach(() => {
  authenticator.uninstall();
  vi.restoreAllMocks();
});

function renderApp(fake: FakeServer, path = "/") {
  render(
    <App clients={fake} runtime="web" path={path} loadEngineInfo={engineOk} initialSidebarOpen />,
  );
}

async function signInPage(
  options: FakeOptions = {},
  install: { autofill?: boolean } | false = {},
  seed?: (fake: FakeServer) => void,
) {
  const fake = new FakeServer({ start: "signedOut", ...options });
  seed?.(fake);
  if (install) authenticator.install(install);
  renderApp(fake);
  await screen.findByRole("heading", { level: 1, name: "Sign In" });
  return fake;
}

const passkeyButton = () => screen.findByRole("button", { name: "Sign In With A Passkey" });
const form = () => screen.getByRole("form", { name: "Sign In" });
const mailOpen = () => screen.findByRole("heading", { name: "No Mailbox Yet" });
const heading = (name: string) => screen.findByRole("heading", { level: 1, name });
const click = (name: string | RegExp) => {
  fireEvent.click(screen.getByRole("button", { name }));
};

async function signInWithPassword(email: string, password: string) {
  const f = form();
  fireEvent.change(within(f).getByLabelText("Email Address"), { target: { value: email } });
  fireEvent.click(screen.getByRole("button", { name: "WeMailIt Account" }));
  fireEvent.change(within(f).getByLabelText("Password"), { target: { value: password } });
  fireEvent.click(within(f).getByRole("button", { name: "Sign In" }));
  await Promise.resolve();
}

describe("view 1: Sign In With A Passkey", () => {
  it("is not offered in a browser without passkeys", async () => {
    const fake = await signInPage({}, false);
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.queryByRole("button", { name: "Sign In With A Passkey" })).toBeNull();
    // Not even asked: the browser cannot use what the server would offer.
    expect(fake.sent("/auth/passkey/begin")).toEqual([]);
    expect(within(form()).getByLabelText("Email Address")).toHaveAttribute(
      "autocomplete",
      "username",
    );
  });

  it("is not offered when the server has passkeys off or no https address", async () => {
    const fake = await signInPage({
      passkeys: { available: false, signIn: true, secondStep: true },
    });
    await waitFor(() => {
      expect(fake.sent("/auth/passkey/begin")).toHaveLength(1);
    });
    expect(screen.queryByRole("button", { name: "Sign In With A Passkey" })).toBeNull();
  });

  it("is not offered while passkey sign-in is switched off", async () => {
    const fake = await signInPage({
      passkeys: { available: true, signIn: false, secondStep: true },
    });
    await waitFor(() => {
      expect(fake.sent("/auth/passkey/begin")).toHaveLength(1);
    });
    expect(screen.queryByRole("button", { name: "Sign In With A Passkey" })).toBeNull();
  });

  it("signs in with the button, with no address asked first", async () => {
    const fake = await signInPage({}, { autofill: false }, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
    });
    authenticator.next.push("wait");
    fireEvent.click(await passkeyButton());
    const waiting = await screen.findByRole("button", { name: "Waiting For Your Passkey…" });
    expect(waiting).toBeDisabled();
    expect(waiting).toHaveAttribute("aria-busy", "true");
    expect(screen.getByText(SIGN_IN_TEXT.waitingStatus).closest("[role=status]")).not.toBeNull();
    await act(async () => {
      authenticator.release();
      await Promise.resolve();
    });
    expect(await mailOpen()).toBeInTheDocument();
    expect(fake.session).not.toBeNull();
    // The button asks for any passkey: no list of credentials, no address typed.
    const pressed = authenticator.calls.filter(
      (c) => c.kind === "get" && c.mediation !== "conditional",
    );
    expect(pressed).toHaveLength(1);
    expect(pressed[0]?.listed).toBe(0);
  });

  it("offers passkeys in the email field's autofill list and signs in from there", async () => {
    const fake = await signInPage({}, { autofill: true }, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
    });
    await waitFor(() => {
      expect(authenticator.autofillWaiting).toBe(1);
    });
    expect(within(form()).getByLabelText("Email Address")).toHaveAttribute(
      "autocomplete",
      "username webauthn",
    );
    await act(async () => {
      authenticator.pickFromAutofill();
      await Promise.resolve();
    });
    expect(await mailOpen()).toBeInTheDocument();
    expect(fake.session).not.toBeNull();
  });

  it("says calmly that no passkey was used when the window is cancelled", async () => {
    await signInPage({}, { autofill: false });
    authenticator.next.push("cancel");
    fireEvent.click(await passkeyButton());
    const notice = await screen.findByRole("alert");
    expect(notice).toHaveTextContent(`${SIGN_IN_TEXT.cancelledLead} ${SIGN_IN_TEXT.cancelled}`);
    expect(notice).toHaveClass("signin-info");
    // Focus moves in an effect after the notice is shown, which can run a moment later.
    await waitFor(() => {
      expect(notice).toHaveFocus();
    });
    expect(await passkeyButton()).toBeEnabled();
  });

  it("says it took too long when the challenge ran out", async () => {
    const fake = await signInPage({}, { autofill: false }, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
    });
    authenticator.next.push("wait");
    fireEvent.click(await passkeyButton());
    await screen.findByRole("button", { name: "Waiting For Your Passkey…" });
    fake.now = fake.now + 600;
    await act(async () => {
      authenticator.release();
      await Promise.resolve();
    });
    const notice = await screen.findByRole("alert");
    expect(notice).toHaveTextContent(`${SIGN_IN_TEXT.expiredLead} ${SIGN_IN_TEXT.expired}`);
    expect(fake.session).toBeNull();
  });

  it("refuses a removed key and someone else's key with the one uniform message", async () => {
    const fake = await signInPage({}, { autofill: false }, (f) => {
      seedKey(f, authenticator, FAKE_USER.email, {
        name: "Second Step Key",
        use: "second_step",
        discoverable: true,
      });
    });
    fireEvent.click(await passkeyButton());
    expect(await screen.findByRole("alert")).toHaveTextContent(SIGN_IN_TEXT.refused);
    // A key the server never knew (another person's, or one removed and forgotten).
    authenticator.add({
      id: authenticator.newId(),
      userHandle: fake.userHandleOf(ADMIN),
      discoverable: true,
    });
    authenticator.choose = (all) => all[all.length - 1];
    fireEvent.click(await passkeyButton());
    await waitFor(() => {
      expect(fake.sent("/auth/passkey/finish")).toHaveLength(2);
    });
    expect(await screen.findByRole("alert")).toHaveTextContent(SIGN_IN_TEXT.refused);
    expect(fake.session).toBeNull();
  });

  it("stops the button after too many attempts", async () => {
    const fake = await signInPage({}, { autofill: false });
    authenticator.add({ id: authenticator.newId(), userHandle: "c29tZW9uZQ", discoverable: true });
    for (let i = 0; i < 6; i++) {
      fireEvent.click(await passkeyButton());
      await waitFor(() => {
        expect(fake.sent("/auth/passkey/begin").length).toBeGreaterThan(i);
      });
      await screen.findByRole("alert");
    }
    expect(await screen.findByText(/Too many sign-in attempts/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Sign In With A Passkey" })).toBeDisabled();
  });

  it("explains a page opened at another address", async () => {
    await signInPage({}, { autofill: false });
    authenticator.next.push("wrongAddress");
    fireEvent.click(await passkeyButton());
    const notice = await screen.findByRole("alert");
    expect(notice).toHaveTextContent("Passkeys work only at https://webmail.example.test.");
    expect(notice).toHaveTextContent("You opened WeMailIt at another address");
  });

  it("holds the button while an autofill pick is checked, and a late answer closes nothing (M1)", async () => {
    const fake = await signInPage({}, { autofill: true }, (f) => {
      seedKey(f, authenticator, FAKE_USER.email, {
        name: "Second Step Key",
        use: "second_step",
        discoverable: true,
      });
    });
    await waitFor(() => {
      expect(authenticator.autofillWaiting).toBe(1);
    });
    let release: () => void = () => undefined;
    const original = fake.passkeys.signInFinish.bind(fake.passkeys);
    vi.spyOn(fake.passkeys, "signInFinish").mockImplementationOnce(
      (credential) =>
        new Promise((resolve) => {
          release = () => {
            resolve(original(credential));
          };
        }),
    );
    await act(async () => {
      authenticator.pickFromAutofill();
      await Promise.resolve();
    });
    const waiting = await screen.findByRole("button", { name: "Waiting For Your Passkey…" });
    expect(waiting).toBeDisabled();
    fireEvent.click(waiting);
    const modal = authenticator.calls.filter(
      (c) => c.kind === "get" && c.mediation !== "conditional",
    );
    expect(modal).toHaveLength(0);
    await act(async () => {
      release();
      await Promise.resolve();
    });
    expect(await screen.findByRole("alert")).toHaveTextContent(SIGN_IN_TEXT.refused);
    expect(await passkeyButton()).toBeEnabled();
    // Re-armed for the next pick.
    await waitFor(() => {
      expect(authenticator.autofillWaiting).toBe(1);
    });
  });

  it("clears the passkey notice when the password form is used (L4)", async () => {
    await signInPage({}, { autofill: false });
    authenticator.next.push("cancel");
    fireEvent.click(await passkeyButton());
    expect(await screen.findByRole("alert")).toHaveTextContent(SIGN_IN_TEXT.cancelled);
    await signInWithPassword(ADMIN, "not the password");
    expect(
      await screen.findByText("The email address or WeMailIt password is not right."),
    ).toBeInTheDocument();
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(screen.queryByText(SIGN_IN_TEXT.cancelled)).toBeNull();
  });

  it("arms the autofill list again once a throttle runs out (L6)", async () => {
    const fake = await signInPage({}, { autofill: true }, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
    });
    await waitFor(() => {
      expect(authenticator.autofillWaiting).toBe(1);
    });
    const begin = vi
      .spyOn(fake.passkeys, "signInBegin")
      .mockResolvedValueOnce({ kind: "throttled", retryAfterSeconds: 1 })
      .mockResolvedValueOnce({ kind: "throttled", retryAfterSeconds: 1 });
    fireEvent.click(await passkeyButton());
    expect(await screen.findByText(/Too many sign-in attempts/)).toBeInTheDocument();
    // The press and its re-arm were both throttled: nothing is armed with a fresh challenge.
    await waitFor(() => {
      expect(begin).toHaveBeenCalledTimes(2);
    });
    // When the wait ends, a fresh challenge arms the list again.
    await waitFor(
      () => {
        expect(begin).toHaveBeenCalledTimes(3);
      },
      { timeout: 4000 },
    );
    await waitFor(() => {
      expect(authenticator.autofillWaiting).toBe(1);
    });
    expect(await passkeyButton()).toBeEnabled();
  });

  it("renews a challenge that fell due while the tab was hidden (L5)", async () => {
    const fake = await signInPage({}, { autofill: true }, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
    });
    await waitFor(() => {
      expect(authenticator.autofillWaiting).toBe(1);
    });
    const begun = fake.sent("/auth/passkey/begin").length;
    // The timer has not run (a hidden tab), but the renewal time has passed.
    const now = Date.now();
    vi.spyOn(Date, "now").mockReturnValue(now + 10 * 60_000);
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await waitFor(() => {
      expect(fake.sent("/auth/passkey/begin").length).toBe(begun + 1);
    });
  });

  it("goes on to Save Your Recovery Codes when none are left", async () => {
    await signInPage({}, { autofill: false }, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8" });
      f.useUpRecoveryCodes(ADMIN);
    });
    fireEvent.click(await passkeyButton());
    expect(await heading("Make New Recovery Codes")).toBeInTheDocument();
    expect(screen.getByText("WeMailIt Account · Passkey Accepted")).toBeInTheDocument();
  });
});

const TWO_STEP = { policy: "administrators_only", enabledFor: [ADMIN] } as const;

describe("view 2: a security key as the second step", () => {
  it("offers the key first beside the code and the recovery code", async () => {
    const fake = await signInPage(
      { twoStep: { ...TWO_STEP, enabledFor: [ADMIN] } },
      { autofill: false },
      (f) => {
        seedKey(f, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
      },
    );
    await signInWithPassword(ADMIN, FAKE_ADMIN.password);
    expect(await heading("Use Your Security Key")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Use A Code Instead" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Use A Recovery Code" })).toBeInTheDocument();
    click(/Use Security Key/);
    expect(await mailOpen()).toBeInTheDocument();
    expect(fake.session).not.toBeNull();
    expect(localStorage.getItem("wemailit.secondStep")).toBe("key");
  });

  it("asks for the code in a browser without passkeys, even when keys exist", async () => {
    await signInPage({ twoStep: { ...TWO_STEP, enabledFor: [ADMIN] } }, false, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
    });
    await signInWithPassword(ADMIN, FAKE_ADMIN.password);
    expect(await heading("Enter Your Code")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Use Your Security Key Instead" })).toBeNull();
  });

  it("switches to the code and remembers it for next time", async () => {
    const fake = await signInPage(
      { twoStep: { ...TWO_STEP, enabledFor: [ADMIN] } },
      { autofill: false },
      (f) => {
        seedKey(f, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
      },
    );
    await signInWithPassword(ADMIN, FAKE_ADMIN.password);
    await heading("Use Your Security Key");
    click("Use A Code Instead");
    expect(await heading("Enter Your Code")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Use Your Security Key Instead" }),
    ).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("6-Digit Code"), {
      target: { value: fake.codeFor(ADMIN) },
    });
    click("Verify");
    expect(await mailOpen()).toBeInTheDocument();
    expect(localStorage.getItem("wemailit.secondStep")).toBe("code");
  });

  it("says no key was used, and refuses a key that is not on the account", async () => {
    const fake = await signInPage(
      { twoStep: { ...TWO_STEP, enabledFor: [ADMIN] } },
      { autofill: false },
      (f) => {
        seedKey(f, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
      },
    );
    await signInWithPassword(ADMIN, FAKE_ADMIN.password);
    await heading("Use Your Security Key");
    authenticator.next.push("cancel");
    click(/Use Security Key/);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "No key was used. Try again, or use a code.",
    );
    // The page lists the person's keys; a foreign one answering is refused by the server.
    const foreign = authenticator.add({
      id: authenticator.newId(),
      userHandle: "c29tZW9uZQ",
      discoverable: true,
    });
    authenticator.choose = () => foreign;
    click(/Use Security Key/);
    expect(
      await screen.findByText("This key is not on your account. Try another, or use a code."),
    ).toBeInTheDocument();
    expect(fake.session).toBeNull();
  });

  it("asks for a recovery code when no key can be used and there is no app", async () => {
    const fake = await signInPage(
      { twoStep: { policy: "administrators_only" } },
      { autofill: false },
      (f) => {
        seedKey(f, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
        f.passkeyState.secondStep = false;
      },
    );
    await signInWithPassword(ADMIN, FAKE_ADMIN.password);
    expect(await heading("Use A Recovery Code")).toBeInTheDocument();
    expect(screen.getByText("None of your keys can be used right now.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Use A Code Instead" })).toBeNull();
    expect(fake.session).toBeNull();
  });

  it("adds the first key at sign-in, then shows the recovery codes (D30)", async () => {
    const fake = await signInPage(
      { twoStep: { policy: "administrators_only" } },
      { autofill: false },
    );
    await signInWithPassword(ADMIN, FAKE_ADMIN.password);
    expect(await heading("Set Up A Second Step")).toBeInTheDocument();
    click("Use A Security Key Or Passkey");
    expect(await heading("Add A Security Key")).toBeInTheDocument();
    const name = screen.getByLabelText("Name");
    fireEvent.change(name, { target: { value: "" } });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(await screen.findByText("Give the key a name.")).toBeInTheDocument();
    fireEvent.change(name, { target: { value: "YubiKey 5C" } });
    authenticator.next.push("cancel");
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(await screen.findByRole("button", { name: "Try Again" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await heading("Save Your Recovery Codes")).toBeInTheDocument();
    expect(screen.getByText("Security key added.")).toBeInTheDocument();
    expect(fake.session).toBeNull();
  });

  it("names the right address when the first key is added at the wrong one (L10)", async () => {
    await signInPage({ twoStep: { policy: "administrators_only" } }, { autofill: false });
    await signInWithPassword(ADMIN, FAKE_ADMIN.password);
    await heading("Set Up A Second Step");
    click("Use A Security Key Or Passkey");
    await heading("Add A Security Key");
    authenticator.next.push("wrongAddress");
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(
      await screen.findByText(/Passkeys work only at https:\/\/webmail\.example\.test/),
    ).toBeInTheDocument();
    // Add A Security Key hints the browser to show a key first (L2).
    expect(authenticator.calls.at(-1)?.hints).toEqual(["security-key"]);
  });

  it("explains, without a code field, when only the key can turn two-step on here (M4)", async () => {
    const fake = await signInPage({ twoStep: { policy: "administrators_only" } }, false, (f) => {
      seedKey(f, authenticator, ADMIN, { name: "Pixel 8", leaveTwoStep: true });
    });
    await signInWithPassword(ADMIN, FAKE_ADMIN.password);
    expect(await heading("This Browser Cannot Use Your Key")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("Sign in from a browser that has them");
    expect(screen.queryByLabelText("Recovery Code")).toBeNull();
    expect(screen.queryByLabelText("6-Digit Code")).toBeNull();
    click("Back To Sign In");
    expect(await heading("Sign In")).toBeInTheDocument();
    expect(fake.session).toBeNull();
  });

  it("lets the set-up stage go back to the authenticator app", async () => {
    await signInPage({ twoStep: { policy: "administrators_only" } }, { autofill: false });
    await signInWithPassword(ADMIN, FAKE_ADMIN.password);
    await heading("Set Up A Second Step");
    click("Use A Security Key Or Passkey");
    await heading("Add A Security Key");
    click("Choose Another Way");
    expect(await heading("Set Up A Second Step")).toBeInTheDocument();
    click("Set Up Authenticator App");
    expect(await heading("Set Up Two-Step Verification")).toBeInTheDocument();
  });

  it("accepts a key on the recovery sign-in", async () => {
    const fake = new FakeServer({
      start: "signedOut",
      twoStep: { ...TWO_STEP, enabledFor: [ADMIN] },
    });
    seedKey(fake, authenticator, ADMIN, { name: "YubiKey 5C", use: "second_step" });
    authenticator.install({ autofill: false });
    renderApp(fake, "/recovery");
    await screen.findByRole("heading", { level: 1 });
    const f = screen.getByRole("form");
    fireEvent.change(within(f).getByLabelText("Email Address"), { target: { value: ADMIN } });
    fireEvent.change(within(f).getByLabelText("Password"), {
      target: { value: FAKE_ADMIN.password },
    });
    fireEvent.submit(f);
    expect(await heading("Use Your Security Key")).toBeInTheDocument();
    click(/Use Security Key/);
    await waitFor(() => {
      expect(fake.session).not.toBeNull();
    });
  });
});
