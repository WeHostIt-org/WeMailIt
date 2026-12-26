import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FakeServer, type FakeOptions } from "../api/fake.ts";
import { engineOk } from "../test/renderApp.tsx";
import { ConfirmedPage } from "./ConfirmedPage.tsx";
import { announceResult, listenForResult, type ProviderResult } from "./providerWindow.ts";

/** The provider's window: where it was sent, and whether it was closed. */
let opened: { location: { replace: ReturnType<typeof vi.fn> }; close: ReturnType<typeof vi.fn> }[];
let blocked: boolean;

beforeEach(() => {
  opened = [];
  blocked = false;
  vi.spyOn(window, "open").mockImplementation(() => {
    if (blocked) return null;
    const win = { location: { replace: vi.fn() }, close: vi.fn() };
    opened.push(win);
    return win as unknown as Window;
  });
});

afterEach(() => {
  vi.restoreAllMocks();
});

/** Administration, a page of it, signed in with single sign-on over 8 hours ago. */
async function openAdministration(page: string, options: FakeOptions = {}) {
  const fake = new FakeServer({
    start: "signedIn",
    clock: () => Date.now() / 1000,
    singleSignOn: { allowAdministrators: true },
    ...options,
  });
  fake.sessionsFromSingleSignOn();
  render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
  fireEvent.click(await screen.findByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
  fireEvent.click(
    within(screen.getByRole("menu", { name: "Account" })).getByRole("menuitem", {
      name: "Administration",
    }),
  );
  const nav = await screen.findByRole("navigation", { name: "Administration" });
  fireEvent.click(within(nav).getByRole("button", { name: page }));
  await screen.findByRole("heading", { level: 1, name: page });
  return fake;
}

const dialog = () => screen.findByRole("dialog", { name: "Confirm It Is You" });

/** Reset Two-Step for the other person: asks before its own dialog opens. */
async function askToReset(options: FakeOptions = {}) {
  const fake = await openAdministration("Two-Step Verification", {
    twoStep: { enabledFor: ["person@example.test"] },
    ...options,
  });
  fireEvent.click(await screen.findByRole("button", { name: /^Reset Two-Step Verification For/ }));
  return { fake, ask: await dialog() };
}

const goOn = async (ask: HTMLElement, name: string | RegExp = "Continue To Example SSO") => {
  fireEvent.click(await within(ask).findByRole("button", { name }));
};
const cameBack = (result: ProviderResult) => {
  act(() => {
    announceResult(result);
  });
};

describe("confirm it is you at the sign-in provider", () => {
  it("opens a window at the provider and carries on by itself", async () => {
    const { fake, ask } = await askToReset();
    expect(ask).toHaveTextContent(
      /sign in at Example SSO again\. It opens in a (small window|new tab)/,
    );
    expect(ask).toHaveTextContent("After this, WeMailIt does not ask again for 8 hours.");
    // Without two-step verification or a key, there is no other way.
    expect(within(ask).queryByRole("button", { name: /Instead$/ })).toBeNull();
    await goOn(ask);
    expect(await within(ask).findByText("Waiting for Example SSO…")).toBeVisible();
    expect(ask).toHaveTextContent("Finish signing in in the Example SSO window.");
    expect(opened[0]?.location.replace).toHaveBeenCalledWith("/confirmed?result=confirmed");
    cameBack("confirmed");
    expect(
      await screen.findByRole("alertdialog", { name: /^Reset Two-Step Verification For/ }),
    ).toBeVisible();
    expect(fake.sent("/account/confirm")).toHaveLength(0);
  });

  it.each([
    ["other_person", /That was a different Example SSO account\./],
    ["not_new", /Example SSO did not ask you to sign in/],
    ["no_access", /no longer gives you the access you had here/],
    ["failed", /was not finished\. If no window opened, allow pop-ups/],
  ] as const)("says what went wrong (%s) and tries again", async (result, text) => {
    const { fake, ask } = await askToReset();
    fake.providerSignIn = result;
    await goOn(ask);
    await within(ask).findByText("Waiting for Example SSO…");
    cameBack(result);
    expect(await within(ask).findByText(text)).toBeVisible();
    fake.providerSignIn = "confirmed";
    await goOn(ask, "Sign In Again");
    await within(ask).findByText("Waiting for Example SSO…");
    cameBack("confirmed");
    expect(await screen.findByRole("alertdialog")).toBeVisible();
  });

  it("believes the server, not the message", async () => {
    const { fake, ask } = await askToReset();
    fake.providerSignIn = "other_person";
    await goOn(ask);
    await within(ask).findByText("Waiting for Example SSO…");
    cameBack("confirmed");
    expect(await within(ask).findByText(/was not finished/)).toBeVisible();
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("notices it on coming back to the page when the window could not say so", async () => {
    const { ask } = await askToReset();
    await goOn(ask);
    await within(ask).findByText("Waiting for Example SSO…");
    fireEvent.focus(window);
    expect(await screen.findByRole("alertdialog")).toBeVisible();
  });

  it("says so when the browser blocks the window, and sends nothing", async () => {
    blocked = true;
    const { fake, ask } = await askToReset();
    await goOn(ask);
    expect(await within(ask).findByText(/allow pop-ups for this site/)).toBeVisible();
    expect(fake.sent("/account/confirm/provider")).toHaveLength(0);
  });

  it("offers a code too when two-step verification is on", async () => {
    const { fake, ask } = await askToReset({
      twoStep: { enabledFor: [FAKE_ADMIN.email, "person@example.test"] },
    });
    await goOn(ask, "Use A Code Instead");
    fireEvent.change(await within(ask).findByLabelText("6-Digit Code"), {
      target: { value: fake.codeFor(FAKE_ADMIN.email) },
    });
    await goOn(ask, "Continue");
    expect(await screen.findByRole("alertdialog")).toBeVisible();
  });
});

describe("the provider's window", () => {
  it("tells the page how it ended and closes", async () => {
    const heard = vi.fn();
    const stop = listenForResult(heard);
    const close = vi.spyOn(window, "close").mockImplementation(() => undefined);
    render(<ConfirmedPage search="?result=not_new" />);
    expect(screen.getByRole("heading", { name: "Not Confirmed" })).toBeVisible();
    await waitFor(() => {
      expect(heard).toHaveBeenCalledWith("not_new");
    });
    await waitFor(() => {
      expect(close).toHaveBeenCalled();
    });
    stop();
  });
});

describe("two-step verification after the update", () => {
  it("says it is optional now, and requires it for administrators again in one press", async () => {
    const fake = await openAdministration("Two-Step Verification", {
      twoStep: { policy: "optional", madeOptionalByUpdate: true },
    });
    expect(screen.queryByLabelText("Single Sign-On")).toBeNull();
    expect(await screen.findByText("Two-Step Verification Is Now Optional.")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Require It For Administrators" }));
    // Making it stricter asks nothing.
    await waitFor(() => {
      expect(screen.queryByText("Two-Step Verification Is Now Optional.")).toBeNull();
    });
    expect(fake.twoStepPolicy).toBe("administrators_only");
    expect(screen.getByLabelText("Administrators Only")).toBeChecked();
  });
});
