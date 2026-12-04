import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FakeServer, type FakeOptions } from "../api/fake.ts";
import { engineOk } from "../test/renderApp.tsx";
import {
  forgetReturnPage,
  keptReturnPage,
  rememberReturnPage,
  RETURN_PAGE_KEY,
  RETURN_PAGE_LIFETIME_MS,
  RETURN_PAGE_PATHS,
  returnPageOfPath,
} from "./returnPage.ts";

afterEach(() => {
  window.sessionStorage.clear();
  window.history.replaceState(null, "", "/");
  vi.restoreAllMocks();
});

/** Every way an address could try to point somewhere else, or nearly at a page. */
const HOSTILE_PATHS = [
  "",
  "/",
  "//evil.example",
  "//evil.example/settings/mail-accounts",
  "///evil.example",
  "/\\evil.example",
  "\\\\evil.example",
  "\\settings\\mail-accounts",
  "/settings\\mail-accounts",
  "https://evil.example/settings/mail-accounts",
  "http://webmail.example.com/settings/mail-accounts",
  "javascript:alert(1)",
  "data:text/html,x",
  "/settings/mail-accounts/",
  "/settings/mail-accounts/..",
  "/settings/mail-accounts/../../admin",
  "/settings/./mail-accounts",
  "/settings//mail-accounts",
  "/SETTINGS/MAIL-ACCOUNTS",
  "/settings/mail-accounts%2F",
  "/settings%2Fmail-accounts",
  "%2Fsettings%2Fmail-accounts",
  "/settings/%6Dail-accounts",
  "/%2F%2Fevil.example",
  "/settings/mail-accounts?next=//evil.example",
  "/settings/mail-accounts#x",
  "/settings/mail-accounts\u0000",
  " /settings/mail-accounts",
  "/settings/security",
  "/settings/admin",
  "__proto__",
  "constructor",
  "toString",
];

describe("the return page: a page name from a fixed list, never an address", () => {
  it("knows exactly the two pages, by their exact paths", () => {
    expect(returnPageOfPath("/settings/mail-accounts")).toBe("mail-accounts");
    expect(returnPageOfPath("/settings/sign-in-methods")).toBe("sign-in-methods");
    expect([...RETURN_PAGE_PATHS]).toEqual([
      ["mail-accounts", "/settings/mail-accounts"],
      ["sign-in-methods", "/settings/sign-in-methods"],
    ]);
  });

  it.each(HOSTILE_PATHS)("refuses the path %j", (path) => {
    expect(returnPageOfPath(path)).toBeNull();
  });

  it("keeps a page for the sign-in and reads back only a fresh page name", () => {
    const now = 1_800_000_000_000;
    rememberReturnPage("sign-in-methods", now);
    expect(keptReturnPage(now + 1000)).toBe("sign-in-methods");
    // Read, not removed: single sign-on may still be on its way.
    expect(keptReturnPage(now + 2000)).toBe("sign-in-methods");
    forgetReturnPage();
    expect(keptReturnPage(now)).toBeNull();

    rememberReturnPage("mail-accounts", now);
    expect(keptReturnPage(now + RETURN_PAGE_LIFETIME_MS + 1)).toBeNull();
    // A stale one is removed.
    expect(window.sessionStorage.getItem(RETURN_PAGE_KEY)).toBeNull();
  });

  it.each([
    "not json",
    "null",
    '"mail-accounts"',
    '{"page":"https://evil.example/"}',
    '{"page":"//evil.example","at":1}',
    '{"page":"/settings/mail-accounts","at":1}',
    '{"page":"security","at":1}',
    '{"page":"__proto__","at":1}',
    '{"page":"toString","at":1}',
    '{"page":"mail-accounts"}',
    '{"page":"mail-accounts","at":"1"}',
    '{"page":"mail-accounts","at":99999999999999}',
    '{"page":["mail-accounts"],"at":1}',
  ])("refuses the kept value %s and removes it", (raw) => {
    window.sessionStorage.setItem(RETURN_PAGE_KEY, raw);
    expect(keptReturnPage(1000)).toBeNull();
    expect(window.sessionStorage.getItem(RETURN_PAGE_KEY)).toBeNull();
  });
});

function renderApp(fake: FakeServer, path: string) {
  render(
    <App clients={fake} runtime="web" path={path} loadEngineInfo={engineOk} initialSidebarOpen />,
  );
}

/** Signs in with the WeMailIt password on the sign-in page. */
async function signInWithPassword() {
  await screen.findByRole("heading", { level: 1, name: "Sign In" });
  const form = screen.getByRole("form", { name: "Sign In" });
  fireEvent.change(within(form).getByLabelText("Email Address"), {
    target: { value: FAKE_ADMIN.email },
  });
  fireEvent.click(screen.getByRole("button", { name: "WeMailIt Account" }));
  fireEvent.change(within(form).getByLabelText("Password"), {
    target: { value: FAKE_ADMIN.password },
  });
  fireEvent.click(within(form).getByRole("button", { name: "Sign In" }));
}

const signedOut = (options: FakeOptions = {}) => new FakeServer({ start: "signedOut", ...options });
const pageHeading = (name: string) => screen.findByRole("heading", { level: 1, name });

describe("opening your own settings pages from their addresses", () => {
  it("opens Mail Accounts after a password sign-in", async () => {
    renderApp(signedOut(), "/settings/mail-accounts");
    await signInWithPassword();
    expect(await pageHeading("Mail Accounts")).toBeInTheDocument();
    // Opened once: the kept name is gone.
    expect(window.sessionStorage.getItem(RETURN_PAGE_KEY)).toBeNull();
  });

  it("opens Sign-In Methods after the password and the two-step code", async () => {
    const fake = signedOut({
      twoStep: { policy: "administrators_only", enabledFor: [FAKE_ADMIN.email] },
    });
    renderApp(fake, "/settings/sign-in-methods");
    await signInWithPassword();
    await pageHeading("Enter Your Code");
    fireEvent.change(screen.getByLabelText("6-Digit Code"), {
      target: { value: fake.codeFor(FAKE_ADMIN.email) },
    });
    fireEvent.click(screen.getByRole("button", { name: "Verify" }));
    expect(await pageHeading("Sign-In Methods")).toBeInTheDocument();
  });

  it("opens the page at once when already signed in, and the address goes back to /", async () => {
    window.history.replaceState(null, "", "/settings/mail-accounts");
    render(
      <App
        clients={new FakeServer({ start: "signedIn" })}
        runtime="web"
        loadEngineInfo={engineOk}
        initialSidebarOpen
      />,
    );
    expect(await pageHeading("Mail Accounts")).toBeInTheDocument();
    await waitFor(() => {
      expect(window.location.pathname).toBe("/");
    });
  });

  it("keeps the page across single sign-on's round trip to the provider", async () => {
    const fake = signedOut();
    renderApp(fake, "/settings/sign-in-methods");
    await screen.findByRole("heading", { level: 1, name: "Sign In" });
    fireEvent.click(screen.getByRole("button", { name: "Sign In With Example SSO" }));
    // Off to the provider: the server's own start address, never a return address in it.
    expect(fake.navigations).toEqual(["/auth/oidc/example-sso/start"]);
    // The server sends the browser back to `/`, signed in: a new page load.
    cleanup();
    renderApp(new FakeServer({ start: "signedIn" }), "/");
    expect(await pageHeading("Sign-In Methods")).toBeInTheDocument();
    expect(window.sessionStorage.getItem(RETURN_PAGE_KEY)).toBeNull();
  });

  it.each(HOSTILE_PATHS.filter((p) => p.startsWith("/")))(
    "opens the mail window for %j",
    async (path) => {
      renderApp(signedOut(), path);
      await signInWithPassword();
      expect(await screen.findByRole("heading", { name: "No Mailbox Yet" })).toBeInTheDocument();
      expect(screen.queryByRole("heading", { level: 1, name: "Mail Accounts" })).toBeNull();
      expect(window.sessionStorage.getItem(RETURN_PAGE_KEY)).toBeNull();
    },
  );

  it("ignores a hostile kept value and opens the mail window", async () => {
    window.sessionStorage.setItem(RETURN_PAGE_KEY, '{"page":"//evil.example","at":1}');
    renderApp(new FakeServer({ start: "signedIn" }), "/");
    expect(await screen.findByRole("heading", { name: "No Mailbox Yet" })).toBeInTheDocument();
    expect(window.sessionStorage.getItem(RETURN_PAGE_KEY)).toBeNull();
  });

  it("never navigates the page anywhere itself", async () => {
    const fake = signedOut();
    renderApp(fake, "/settings/mail-accounts");
    await signInWithPassword();
    await pageHeading("Mail Accounts");
    expect(fake.navigations).toEqual([]);
  });

  it("does not change the single sign-on self-link's return", async () => {
    window.history.replaceState(null, "", "/settings/sign-in-methods?sso=link_failed&why=mismatch");
    render(
      <App
        clients={
          new FakeServer({
            start: "signedIn",
            singleSignOn: { allowAdministrators: true },
          })
        }
        runtime="web"
        loadEngineInfo={engineOk}
        initialSidebarOpen
      />,
    );
    await pageHeading("Sign-In Methods");
    expect(await screen.findByText(/Address Differs\./)).toBeVisible();
    await waitFor(() => {
      expect(window.location.pathname).toBe("/");
    });
  });
});
