import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { parseAccountPageResult } from "../api/tauriLink.ts";
import wire from "../api/desktopLinkWire.json";
import { ServerLinkFlow, ServerLinkPage } from "./ServerLinkPage.tsx";
import { fakeLink, LINKED, locked, Refusal, STANDALONE } from "./fakeLink.ts";

const NOW = 1_795_100_100_000;
const now = () => NOW;

// `navigator.clipboard` is replaced in some tests: put the original back after each.
const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
function stubClipboard(writeText: (text: string) => Promise<void>) {
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
}

afterEach(() => {
  vi.restoreAllMocks();
  if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
  else Reflect.deleteProperty(navigator, "clipboard");
});

function page(link: ReturnType<typeof fakeLink>) {
  render(<ServerLinkPage client={link.client} now={now} />);
}

const card = () => screen.findByRole("region", { name: "Your WeMailIt Account" });
const row = (name: string) => screen.getByRole("group", { name });
// The approved names: the button's words, a comma, then the row's title.
const openButton = (name: string) =>
  screen.getByRole("button", { name: `Open In Your Browser, ${name}` });
const tryAgain = (name: string) =>
  within(row(name)).getByRole("button", { name: `Try Again, ${name}` });

/** An answer from the app that waits until the test lets it go (no fixed waits). */
function held(link: ReturnType<typeof fakeLink>) {
  let release: (value: unknown) => void = () => undefined;
  link.answers.link_open_account_page = () =>
    new Promise((resolve) => {
      release = resolve;
    });
  return {
    answer: (value: unknown) => {
      release(value);
    },
  };
}

const FAILED_SIGN_IN = {
  page: "signInMethods",
  address: "https://webmail.example.com/settings/sign-in-methods",
  opened: false,
};

describe("Your WeMailIt Account (Open In Your Browser)", () => {
  it("sits under the Linked card while linked, with the two pages and nothing else", async () => {
    const link = fakeLink(LINKED);
    page(link);
    const section = await card();
    expect(
      within(section)
        .getAllByRole("group")
        .map((g) => g.getAttribute("aria-labelledby")),
    ).toHaveLength(2);
    expect(row("Mail Accounts")).toHaveTextContent(
      "Link your mailbox to WeMailIt, replace its saved password or unlink it. Opens webmail.example.com in your browser, where you may be asked to sign in.",
    );
    expect(row("Sign-In Methods")).toHaveTextContent(
      "Opens webmail.example.com in your browser, where you may be asked to sign in.",
    );
    // Named with its row, the visible words first; described by the row's line.
    const mail = openButton("Mail Accounts");
    expect(mail).toHaveTextContent("Open In Your Browser");
    expect(mail).toHaveAccessibleDescription(/Link your mailbox/);
    expect(openButton("Sign-In Methods")).toBeInTheDocument();
    // After the Linked card, in reading and focus order.
    const linked = screen.getByRole("heading", { name: "Linked" });
    expect(linked.compareDocumentPosition(section) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // No Unlink anywhere, and no account details (D8).
    expect(screen.queryByRole("button", { name: /unlink/i })).toBeNull();
    expect(link.calls("link_open_account_page")).toEqual([]);
  });

  it.each([
    ["standalone", STANDALONE],
    ["unlinked", { ...STANDALONE, unlinked: { server: LINKED.server ?? "", at: 1_795_000_000 } }],
  ] as const)("is absent while %s", async (_, state) => {
    page(fakeLink(state));
    await screen.findByRole("heading", { name: "Not Linked" });
    expect(screen.queryByRole("region", { name: "Your WeMailIt Account" })).toBeNull();
    expect(screen.queryByRole("button", { name: /Open In Your Browser/ })).toBeNull();
  });

  it("is absent while locked", async () => {
    page(fakeLink(locked("administrator")));
    await screen.findByRole("heading", { name: "Linked" });
    expect(screen.queryByRole("region", { name: "Your WeMailIt Account" })).toBeNull();
  });

  it("names only the page, and says Opened In Your Browser in the row", async () => {
    const link = fakeLink(LINKED);
    page(link);
    await card();
    const button = openButton("Mail Accounts");
    button.focus();
    fireEvent.click(button);
    const status = within(row("Mail Accounts")).getByRole("status");
    await waitFor(() => {
      expect(status).toHaveTextContent(
        "Opened In Your Browser. Sign in there if you are asked to.",
      );
    });
    expect(link.calls("link_open_account_page")).toEqual([
      ["link_open_account_page", { page: "mailAccounts" }],
    ]);
    // The focus stays on the button; the other row is untouched.
    expect(button).toHaveFocus();
    expect(within(row("Sign-In Methods")).getByRole("status")).toBeEmptyDOMElement();

    fireEvent.click(openButton("Sign-In Methods"));
    await waitFor(() => {
      expect(link.calls("link_open_account_page")).toHaveLength(2);
    });
    expect(link.calls("link_open_account_page")[1]?.[1]).toEqual({ page: "signInMethods" });
  });

  it("shows the address to open by hand when the browser could not be opened", async () => {
    const link = fakeLink(LINKED);
    link.browserOpens(false);
    page(link);
    await card();
    fireEvent.click(openButton("Sign-In Methods"));
    const problem = await within(row("Sign-In Methods")).findByRole("alert");
    expect(problem).toHaveTextContent("Your Browser Could Not Be Opened");
    const address = within(problem).getByText(
      "https://webmail.example.com/settings/sign-in-methods",
    );
    // Plain text, not a link or a field.
    expect(address.tagName).toBe("SPAN");
    expect(within(problem).queryByRole("link")).toBeNull();
    expect(within(problem).queryByRole("textbox")).toBeNull();
    const copy = within(problem).getByRole("button", { name: "Copy Address" });
    expect(copy).toHaveAccessibleDescription(
      "https://webmail.example.com/settings/sign-in-methods",
    );
    // Never a code or token near it: only the address and the fixed texts.
    expect(problem.textContent).not.toMatch(/token|code/i);

    const writeText = vi.fn(() => Promise.resolve());
    stubClipboard(writeText);
    fireEvent.click(copy);
    await waitFor(() => {
      expect(within(row("Sign-In Methods")).getByRole("status")).toHaveTextContent(
        "Address Copied. Paste it into your browser's address bar.",
      );
    });
    expect(writeText).toHaveBeenCalledWith("https://webmail.example.com/settings/sign-in-methods");
    // The address stays on screen.
    expect(within(row("Sign-In Methods")).getByRole("alert")).toBeInTheDocument();

    // Try Again: this time a browser takes it; the box goes and the focus goes back to the row.
    link.browserOpens(true);
    const again = tryAgain("Sign-In Methods");
    // Its own name and the address as its description: not the same as the other row's.
    expect(again).toHaveAccessibleDescription(
      "https://webmail.example.com/settings/sign-in-methods",
    );
    again.focus();
    fireEvent.click(again);
    await waitFor(() => {
      expect(within(row("Sign-In Methods")).queryByRole("alert")).toBeNull();
    });
    expect(within(row("Sign-In Methods")).getByRole("status")).toHaveTextContent(
      "Opened In Your Browser.",
    );
    expect(openButton("Sign-In Methods")).toHaveFocus();
  });

  it("says so when the address could not be copied", async () => {
    const link = fakeLink(LINKED);
    link.browserOpens(false);
    page(link);
    await card();
    fireEvent.click(openButton("Mail Accounts"));
    const problem = await within(row("Mail Accounts")).findByRole("alert");
    stubClipboard(() => Promise.reject(new Error("no")));
    fireEvent.click(within(problem).getByRole("button", { name: "Copy Address" }));
    await waitFor(() => {
      expect(within(row("Mail Accounts")).getByRole("status")).toHaveTextContent(
        "The address could not be copied. Select it and copy it yourself.",
      );
    });
  });

  it("keeps the buttons while the server cannot be reached, and says why it may fail", async () => {
    const link = fakeLink({ ...LINKED, unreachable: true });
    page(link);
    const section = await card();
    expect(section).toHaveTextContent(
      "This app cannot reach webmail.example.com just now, so your browser may not reach it either. You can still try.",
    );
    expect(openButton("Mail Accounts")).toBeEnabled();
  });

  it("says what the app answered when it refused", async () => {
    const link = fakeLink(LINKED);
    link.answers.link_open_account_page = () =>
      new Refusal({ status: 429, code: "rate_limited", message: "Too many requests. Wait." });
    page(link);
    await card();
    fireEvent.click(openButton("Mail Accounts"));
    expect(await within(row("Mail Accounts")).findByRole("alert")).toHaveTextContent(
      "Too many requests. Wait.",
    );
  });

  it("offers no address when the app refused before opening anything", async () => {
    // For example an address the app's own rules refuse: never offered for copying.
    const link = fakeLink(LINKED);
    link.answers.link_open_account_page = () =>
      new Refusal({
        status: 409,
        code: "conflict",
        message: "This app cannot open its server's address.",
      });
    page(link);
    await card();
    openButton("Mail Accounts").focus();
    fireEvent.click(openButton("Mail Accounts"));
    const problem = await within(row("Mail Accounts")).findByRole("alert");
    expect(problem).toHaveTextContent("This app cannot open its server's address.");
    expect(problem).not.toHaveTextContent("webmail.example.com/settings");
    expect(within(row("Mail Accounts")).queryByRole("button", { name: "Copy Address" })).toBeNull();
    expect(openButton("Mail Accounts")).toHaveFocus();
  });

  it("says it is busy while it waits, and a second press sends nothing", async () => {
    const link = fakeLink(LINKED);
    const app = held(link);
    page(link);
    await card();
    const button = openButton("Mail Accounts");
    button.focus();
    fireEvent.click(button);
    await waitFor(() => {
      expect(button).toHaveAttribute("aria-disabled", "true");
    });
    expect(button).toHaveAttribute("aria-busy", "true");
    expect(within(row("Mail Accounts")).getByRole("status")).toHaveTextContent("Opening…");
    fireEvent.click(button);
    fireEvent.click(button);
    expect(link.calls("link_open_account_page")).toHaveLength(1);
    // Not `disabled`: the focus stays on it.
    expect(button).toHaveFocus();
    act(() => {
      app.answer({
        ...FAILED_SIGN_IN,
        page: "mailAccounts",
        address: "https://webmail.example.com/settings/mail-accounts",
      });
    });
    expect(await within(row("Mail Accounts")).findByRole("alert")).toHaveTextContent(
      "Your Browser Could Not Be Opened",
    );
    expect(button).not.toHaveAttribute("aria-disabled");
    expect(button).toHaveFocus();
    // Free again: the next press is sent.
    fireEvent.click(button);
    await waitFor(() => {
      expect(link.calls("link_open_account_page")).toHaveLength(2);
    });
  });

  it("keeps the box and the focus on Try Again while it waits and when it fails again", async () => {
    const link = fakeLink(LINKED);
    link.browserOpens(false);
    page(link);
    await card();
    fireEvent.click(openButton("Sign-In Methods"));
    await within(row("Sign-In Methods")).findByRole("alert");
    const app = held(link);
    const again = tryAgain("Sign-In Methods");
    again.focus();
    fireEvent.click(again);
    // Waiting: the same box and button, still focused, marked busy.
    await waitFor(() => {
      expect(again).toHaveAttribute("aria-busy", "true");
    });
    expect(again).toBeInTheDocument();
    expect(again).toHaveFocus();
    act(() => {
      app.answer(FAILED_SIGN_IN);
    });
    await waitFor(() => {
      expect(again).not.toHaveAttribute("aria-busy");
    });
    expect(again).toBeInTheDocument();
    expect(again).toHaveFocus();
    expect(within(row("Sign-In Methods")).getByRole("alert")).toHaveTextContent(
      FAILED_SIGN_IN.address,
    );
  });

  it("keeps the address and Copy Address when Try Again is refused", async () => {
    const link = fakeLink(LINKED);
    link.browserOpens(false);
    page(link);
    await card();
    fireEvent.click(openButton("Sign-In Methods"));
    await within(row("Sign-In Methods")).findByRole("alert");
    link.answers.link_open_account_page = () =>
      new Refusal({ status: 429, code: "rate_limited", message: "Too many attempts. Wait." });
    const again = tryAgain("Sign-In Methods");
    again.focus();
    fireEvent.click(again);
    const problem = within(row("Sign-In Methods")).getByRole("alert");
    await waitFor(() => {
      expect(problem).toHaveTextContent("Too many attempts. Wait.");
    });
    expect(problem).toHaveTextContent(FAILED_SIGN_IN.address);
    expect(within(problem).getByRole("button", { name: "Copy Address" })).toBeInTheDocument();
    expect(again).toHaveFocus();
  });

  it("goes when the link is locked or ends while shown, and starts afresh after", async () => {
    const link = fakeLink(LINKED);
    page(link);
    await card();
    fireEvent.click(openButton("Mail Accounts"));
    await within(row("Mail Accounts")).findByText(/Opened In Your Browser/);

    link.set(locked("administrator"));
    fireEvent.click(screen.getByRole("button", { name: "Check Now" }));
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: "Your WeMailIt Account" })).toBeNull();
    });

    link.set(LINKED);
    fireEvent.click(screen.getByRole("button", { name: "Check Now" }));
    await card();
    expect(within(row("Mail Accounts")).getByRole("status")).toBeEmptyDOMElement();

    link.set({ ...STANDALONE, unlinked: { server: LINKED.server ?? "", at: 1_795_000_000 } });
    fireEvent.click(screen.getByRole("button", { name: "Check Now" }));
    await screen.findByRole("heading", { name: "Not Linked" });
    expect(screen.queryByRole("region", { name: "Your WeMailIt Account" })).toBeNull();
  });

  it("is absent in First Time Setup", async () => {
    const link = fakeLink(LINKED);
    // The link step of First Time Setup shows the same flow, with `inSetup`.
    render(<ServerLinkFlow client={link.client} now={now} inSetup />);
    await screen.findByRole("heading", { name: "Linked" });
    expect(screen.queryByRole("region", { name: "Your WeMailIt Account" })).toBeNull();
    expect(screen.queryByRole("button", { name: /Open In Your Browser/ })).toBeNull();
  });

  it("reads the app's answer exactly, and refuses any other page", () => {
    expect(parseAccountPageResult(wire.accountPage)).toEqual(wire.accountPage);
    expect(() => parseAccountPageResult({ ...wire.accountPage, page: "security" })).toThrow();
    expect(() => parseAccountPageResult({ ...wire.accountPage, opened: "yes" })).toThrow();
    expect(wire.accountPages).toEqual(["mailAccounts", "signInMethods"]);
  });
});
