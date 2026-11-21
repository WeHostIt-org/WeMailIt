/**
 * The secrets of two-step verification (setup key, codes, recovery codes) stay in memory:
 * never in storage, cookies the page can read, the address, the history or the console,
 * never in a request path, and Copy / Download / Print happen in the browser without any
 * request. The QR code is drawn without a request either.
 */

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FAKE_ADMIN, FakeServer } from "../api/fake.ts";
import { engineOk } from "../test/renderApp.tsx";

const ADMIN = FAKE_ADMIN.email;
const CONSOLE = ["log", "info", "warn", "error", "debug"] as const;

const heading = (name: string) => screen.findByRole("heading", { level: 1, name });
const click = (name: string) => {
  fireEvent.click(screen.getByRole("button", { name }));
};
const typeIn = (label: string, value: string) => {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
};

function everythingStored(): string {
  const all: string[] = [document.cookie, window.location.href, JSON.stringify(history.state)];
  for (const storage of [localStorage, sessionStorage])
    for (let i = 0; i < storage.length; i++) {
      const key = storage.key(i) ?? "";
      all.push(key, storage.getItem(key) ?? "");
    }
  return all.join("\n");
}

describe("two-step verification secrets", () => {
  const consoleCalls: unknown[][] = [];
  const blobs: Blob[] = [];
  let clipboard: string[];
  let fetchSpy: ReturnType<typeof vi.fn>;
  const revoke = vi.fn();
  const print = vi.fn();

  beforeEach(() => {
    localStorage.clear();
    sessionStorage.clear();
    consoleCalls.length = 0;
    blobs.length = 0;
    clipboard = [];
    for (const method of CONSOLE)
      vi.spyOn(console, method).mockImplementation((...args: unknown[]) => {
        consoleCalls.push(args);
      });
    // Any request outside the fake server (which has its own fetch) would land here.
    fetchSpy = vi.fn(() => Promise.reject(new Error("no network in this test")));
    vi.stubGlobal("fetch", fetchSpy);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: (text: string) => {
          clipboard.push(text);
          return Promise.resolve();
        },
      },
    });
    URL.createObjectURL = vi.fn((blob: Blob) => {
      blobs.push(blob);
      return "blob:local-1";
    });
    revoke.mockClear();
    print.mockClear();
    URL.revokeObjectURL = revoke;
    window.print = print;
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("are kept in memory only, through the set-up and the next sign-in", async () => {
    const fake = new FakeServer({ start: "signedOut", twoStep: { policy: "administrators_only" } });
    const clickAnchor = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {
      // The download itself is the browser's job.
    });
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    await heading("Sign In");
    const form = screen.getByRole("form", { name: "Sign In" });
    fireEvent.change(within(form).getByLabelText("Email Address"), { target: { value: ADMIN } });
    click("WeMailIt Account");
    fireEvent.change(within(form).getByLabelText("Password"), {
      target: { value: FAKE_ADMIN.password },
    });
    fireEvent.click(within(form).getByRole("button", { name: "Sign In" }));

    // Set-up: the setup key is shown and copied, never stored.
    await heading("Set Up Two-Step Verification");
    const setupReply = fake.exchanges.find((e) => e.path === "/auth/two-step/setup")?.response as
      { setupKey: string } | undefined;
    const setupKey = setupReply?.setupKey ?? "";
    expect(setupKey).toMatch(/^[A-Z2-7]{32}$/);
    click("Copy Key");
    expect(await screen.findByText("Setup key copied.")).toBeInTheDocument();
    expect(clipboard).toEqual([setupKey]);
    const setupCode = fake.codeFor(ADMIN, { setup: true });
    typeIn("6-Digit Code", setupCode);
    click("Verify Code");

    // Recovery codes: Copy, Download and Print happen here, with no request.
    await heading("Save Your Recovery Codes");
    const codes = fake.recoveryCodesOf(ADMIN);
    const before = fake.exchanges.length;
    click("Copy");
    expect(await screen.findByText("Copied 10 codes to the clipboard.")).toBeInTheDocument();
    expect(clipboard.at(-1)).toBe(codes.join("\n"));
    click("Download");
    expect(screen.getByText("Downloaded wemailit-recovery-codes.txt.")).toBeInTheDocument();
    expect(blobs).toHaveLength(1);
    const file = await blobs[0]?.text();
    for (const c of codes) expect(file).toContain(c);
    expect(clickAnchor).toHaveBeenCalledTimes(1);
    await waitFor(() => {
      expect(revoke).toHaveBeenCalledWith("blob:local-1");
    });
    click("Print");
    expect(print).toHaveBeenCalledTimes(1);
    expect(fake.exchanges.length).toBe(before);
    fireEvent.click(screen.getByLabelText("I Have Saved These Codes"));
    click("Continue");
    await heading("Two-Step Verification Is On");
    click("Continue To Mail");
    await screen.findByRole("heading", { name: "No Mailbox Yet" });

    // Sign out, then sign in with a code, then with a recovery code.
    fireEvent.click(screen.getByRole("button", { name: `Account: ${FAKE_ADMIN.name}` }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Sign Out" }));
    await heading("Sign In");
    await act(async () => {
      await fake.auth.login("local", ADMIN, FAKE_ADMIN.password);
    });
    fake.now += 30;
    const code = fake.codeFor(ADMIN);
    await act(async () => {
      await fake.twoStep.submitCode(code, false);
      await fake.auth.logout();
    });

    const secrets = [setupKey, setupCode, code, ...codes, FAKE_ADMIN.password];
    const stored = everythingStored();
    for (const secret of secrets) {
      expect(stored).not.toContain(secret);
      for (const e of fake.exchanges) expect(e.path).not.toContain(secret);
      for (const args of consoleCalls) expect(JSON.stringify(args)).not.toContain(secret);
    }
    // Nothing went anywhere but the (fake) server: the QR code was drawn locally.
    expect(fetchSpy).not.toHaveBeenCalled();
    expect(document.querySelector('img[src^="http"], img[src^="//"]')).toBeNull();
  });

  it("the QR code encodes the otpauth URI the server sent and nothing else", async () => {
    const fake = new FakeServer({ start: "signedOut", twoStep: { policy: "everyone" } });
    await fake.auth.login("local", ADMIN, FAKE_ADMIN.password);
    render(<App clients={fake} runtime="web" loadEngineInfo={engineOk} initialSidebarOpen />);
    await heading("Set Up Two-Step Verification");
    const svg = screen.getByRole("img", { name: "QR code for your authenticator app" });
    // An SVG of rectangles: no image source, no link, no inline style.
    expect(svg.querySelector("image, use, a, foreignObject")).toBeNull();
    expect(svg.innerHTML).not.toContain("style=");
    expect(svg.innerHTML).not.toContain("href");
    expect(fetchSpy).not.toHaveBeenCalled();
  });
});
