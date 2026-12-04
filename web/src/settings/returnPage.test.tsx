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
  takeReturnPage,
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

/**
 * The hostile forms as a browser would deliver them to the app: each is resolved against the
 * app's own origin as a link would be. One that leaves the origin (`//evil.example`, `/\evil…`,
 * `javascript:`) never reaches the app's page as its own address, so it is not a case here (its
 * string is refused above). A browser removes the query and fragment from the path, resolves dot
 * segments, turns `\` into `/` and drops a leading space: those addresses really are the page.
 */
type Opens = "Mail Accounts" | "the mail window";
const BROWSER_ADDRESSES: [string, string, Opens][] = HOSTILE_PATHS.flatMap(
  (raw): [string, string, Opens][] => {
    const url = new URL(raw, window.location.origin);
    if (url.origin !== window.location.origin) return [];
    const opens: Opens =
      url.pathname === "/settings/mail-accounts" ? "Mail Accounts" : "the mail window";
    return [[url.pathname + url.search + url.hash, url.pathname, opens]];
  },
);

describe("the return page: a page name from a fixed list, never an address", () => {
  it("resolves the hostile forms as a browser does", () => {
    // The cases above that a browser turns into the page itself (only these), and the ones
    // that leave the origin (never the app's own address).
    const toPage = BROWSER_ADDRESSES.filter(([, , opens]) => opens === "Mail Accounts");
    expect(toPage.map(([address]) => address)).toEqual([
      "/settings/mail-accounts",
      "/settings/mail-accounts",
      "/settings/mail-accounts",
      "/settings/mail-accounts?next=//evil.example",
      "/settings/mail-accounts#x",
      "/settings/mail-accounts",
      "/settings/mail-accounts",
    ]);
    expect(HOSTILE_PATHS.length - BROWSER_ADDRESSES.length).toBeGreaterThan(0);
  });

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
    // Taken once: the kept name is gone.
    expect(window.sessionStorage.getItem(RETURN_PAGE_KEY)).toBeNull();
  });

  it("belongs to the sign-in it was asked for: after a sign-out, the next sign-in opens Mail", async () => {
    window.history.replaceState(null, "", "/settings/mail-accounts");
    render(
      <App
        clients={new FakeServer({ start: "signedIn" })}
        runtime="web"
        loadEngineInfo={engineOk}
        initialSidebarOpen
      />,
    );
    await pageHeading("Mail Accounts");
    fireEvent.click(screen.getByRole("button", { name: "Back To Mail" }));
    fireEvent.click(await screen.findByRole("button", { name: /^Account:/ }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Sign Out" }));
    await signInWithPassword();
    expect(await screen.findByRole("heading", { name: "No Mailbox Yet" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { level: 1, name: "Mail Accounts" })).toBeNull();
  });

  it("forgets the page when a sign-in is left half-way and started again", async () => {
    // Asked for, then the second step's Sign Out starts the sign-in again: whoever signs in
    // next gets Mail.
    const fake = signedOut({
      twoStep: { policy: "administrators_only", enabledFor: [FAKE_ADMIN.email] },
    });
    renderApp(fake, "/settings/mail-accounts");
    await signInWithPassword();
    await pageHeading("Enter Your Code");
    fireEvent.click(screen.getByRole("button", { name: "Sign Out" }));
    await signInWithPassword();
    await pageHeading("Enter Your Code");
    fireEvent.change(screen.getByLabelText("6-Digit Code"), {
      target: { value: fake.codeFor(FAKE_ADMIN.email) },
    });
    fireEvent.click(screen.getByRole("button", { name: "Verify" }));
    expect(await screen.findByRole("heading", { name: "No Mailbox Yet" })).toBeInTheDocument();
    expect(window.sessionStorage.getItem(RETURN_PAGE_KEY)).toBeNull();
  });

  it("lets the page expire in memory too: a sign-in after 30 minutes opens Mail", async () => {
    const start = Date.now();
    const clock = vi.spyOn(Date, "now").mockReturnValue(start);
    renderApp(signedOut(), "/settings/mail-accounts");
    await screen.findByRole("heading", { level: 1, name: "Sign In" });
    clock.mockReturnValue(start + RETURN_PAGE_LIFETIME_MS + 1);
    await signInWithPassword();
    expect(await screen.findByRole("heading", { name: "No Mailbox Yet" })).toBeInTheDocument();
    expect(window.sessionStorage.getItem(RETURN_PAGE_KEY)).toBeNull();
  });

  it("uses the copy in memory when this tab has no storage, while it is fresh", () => {
    const now = 1_800_000_000_000;
    const memory = { page: "mail-accounts" as const, at: now };
    expect(takeReturnPage(memory, now + 1000, null)).toBe("mail-accounts");
    expect(takeReturnPage(memory, now + RETURN_PAGE_LIFETIME_MS + 1, null)).toBeNull();
    expect(takeReturnPage(memory, now - 1, null)).toBeNull();
    expect(takeReturnPage(null, now, null)).toBeNull();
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

  it.each(BROWSER_ADDRESSES)(
    "for the address %j (path %j as a browser gives it) opens %s",
    async (address, _path, opens) => {
      // Set as a real address, so the path is what a browser hands the app.
      window.history.replaceState(null, "", address);
      render(
        <App clients={signedOut()} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />,
      );
      await signInWithPassword();
      if (opens === "Mail Accounts") {
        // A query, a fragment or a dot segment is not part of the path: ignored, and the
        // address becomes `/`, so nothing in it is read or kept.
        expect(await pageHeading("Mail Accounts")).toBeInTheDocument();
        expect(window.location.href).toBe(`${window.location.origin}/`);
      } else {
        expect(await screen.findByRole("heading", { name: "No Mailbox Yet" })).toBeInTheDocument();
        expect(screen.queryByRole("heading", { level: 1, name: "Mail Accounts" })).toBeNull();
      }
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
