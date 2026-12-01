import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FakeServer } from "../api/fake.ts";
import { createDesktopHost, type DesktopHost, type Invoke } from "../api/tauri.ts";
import { AccountError } from "../api/tauriAccounts.ts";
import { memoryFirstRunStore } from "../start/firstRun.ts";
import { engineOk } from "../test/renderApp.tsx";
import wire from "../api/desktopLinkWire.json";
import { LINK_COMMAND_NAMES, parseLinkState, TauriLinkClient } from "../api/tauriLink.ts";
import { DesktopLinkGate } from "./DesktopLinkGate.tsx";
import { ServerLinkPage } from "./ServerLinkPage.tsx";
import { fakeLink, LINKED, locked, Refusal, SERVER, STANDALONE } from "./fakeLink.ts";
import { lockTexts, timeLeft } from "./linkText.ts";

const NOW = 1_795_100_100_000;
const now = () => NOW;

function gate(link: ReturnType<typeof fakeLink>, onUnlocked = vi.fn(), pollMs = 60_000) {
  render(
    <DesktopLinkGate client={link.client} onUnlocked={onUnlocked} pollMs={pollMs} now={now}>
      <p>The mail window</p>
    </DesktopLinkGate>,
  );
  return onUnlocked;
}

describe("DesktopLinkGate", () => {
  it("shows the app while standalone or linked", async () => {
    gate(fakeLink(STANDALONE));
    expect(await screen.findByText("The mail window")).toBeInTheDocument();
  });

  it("shows the app when the link state cannot be asked (the commands refuse mail themselves)", async () => {
    const link = fakeLink();
    link.answers.link_state = () => new Refusal("no answer");
    gate(link);
    expect(await screen.findByText("The mail window")).toBeInTheDocument();
  });

  it.each([
    ["administrator", "This App Has Been Locked By Your Administrator"],
    ["person_blocked", "Your Account Has Been Blocked"],
    ["sign_in_required", "Sign In Again To Keep Using This App"],
    ["offline", "This App Needs To Reach Your WeMailIt Server"],
    ["unknown_to_server", "Your WeMailIt Server No Longer Knows This App"],
  ] as const)("shows only the lock screen while locked (%s)", async (reason, title) => {
    gate(fakeLink(locked(reason)));
    const heading = await screen.findByRole("heading", { level: 1, name: title });
    expect(heading).toHaveFocus();
    expect(screen.queryByText("The mail window")).not.toBeInTheDocument();
    const card = screen.getByRole("alert");
    // Honest: nothing is deleted.
    expect(within(card).getByText(/locked, not deleted/)).toBeInTheDocument();
    expect(within(card).getByText(SERVER)).toBeInTheDocument();
    expect(within(card).getByText("Dana Reyes (dana@example.com)")).toBeInTheDocument();
    expect(within(card).getByRole("button", { name: "Try Again" })).toBeInTheDocument();
    // There is never an Unlink button.
    expect(screen.queryByRole("button", { name: /unlink/i })).not.toBeInTheDocument();
    // Sign In Again only where the server allows it.
    expect(screen.queryByRole("button", { name: "Sign In Again" }) !== null).toBe(
      reason === "sign_in_required",
    );
    expect(screen.queryByRole("button", { name: "Link Again" }) !== null).toBe(
      reason === "unknown_to_server",
    );
  });

  it("Contact Your Administrator shows the address the server gave, or says there is none", async () => {
    const link = fakeLink(locked("administrator"));
    gate(link);
    const button = await screen.findByRole("button", { name: "Contact Your Administrator" });
    expect(button).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(button);
    expect(button).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("it@example.com")).toBeVisible();
  });

  it("says so when the server gave no administrator address", async () => {
    gate(fakeLink(locked("administrator", null)));
    fireEvent.click(await screen.findByRole("button", { name: "Contact Your Administrator" }));
    expect(screen.getByText(/did not give an address/)).toBeVisible();
  });

  it("Try Again that still finds the app locked says so in a live region", async () => {
    const link = fakeLink(locked("administrator"));
    const onUnlocked = gate(link);
    fireEvent.click(await screen.findByRole("button", { name: "Try Again" }));
    expect(
      await screen.findByText("The server answered: the app is still locked."),
    ).toHaveAttribute("role", "status");
    expect(onUnlocked).not.toHaveBeenCalled();
  });

  it("Try Again that cannot reach the server says so", async () => {
    const link = fakeLink({ ...locked("offline"), unreachable: true });
    gate(link);
    fireEvent.click(await screen.findByRole("button", { name: "Try Again" }));
    expect(
      await screen.findByText("The server could not be reached. The app stays locked."),
    ).toBeInTheDocument();
  });

  it("unlocks after Try Again and loads the mail again", async () => {
    const link = fakeLink(locked("administrator"));
    const onUnlocked = gate(link);
    await screen.findByRole("heading", { level: 1 });
    link.set(LINKED);
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByText("The mail window")).toBeInTheDocument();
    expect(onUnlocked).toHaveBeenCalledTimes(1);
  });

  it("locks while open when the state changes, and unlocks again", async () => {
    const link = fakeLink(LINKED);
    const onUnlocked = gate(link, vi.fn(), 20);
    await screen.findByText("The mail window");
    link.set(locked("person_blocked"));
    expect(
      await screen.findByRole("heading", { name: "Your Account Has Been Blocked" }),
    ).toBeInTheDocument();
    expect(screen.queryByText("The mail window")).not.toBeInTheDocument();
    link.set(STANDALONE);
    expect(await screen.findByText("The mail window")).toBeInTheDocument();
    expect(onUnlocked).toHaveBeenCalledTimes(1);
  });

  it("Sign In Again shows the code and unlocks when the browser step is done", async () => {
    const link = fakeLink(locked("sign_in_required"));
    const onUnlocked = gate(link);
    fireEvent.click(await screen.findByRole("button", { name: "Sign In Again" }));
    expect(await screen.findByText("K7Q-4MX")).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "Finish Signing In In Your Browser" }),
    ).toHaveFocus();
    expect(screen.getByText("Waiting For The Browser…")).toHaveAttribute("role", "status");
    expect(link.calls("link_sign_in_again")).toHaveLength(1);
    act(() => {
      link.finish("linked");
    });
    expect(await screen.findByText("The mail window")).toBeInTheDocument();
    expect(onUnlocked).toHaveBeenCalledTimes(1);
  });

  it("a refused Sign In Again goes back to the lock screen and says why", async () => {
    const link = fakeLink(locked("sign_in_required"));
    gate(link);
    fireEvent.click(await screen.findByRole("button", { name: "Sign In Again" }));
    await screen.findByText("K7Q-4MX");
    act(() => {
      link.finish("denied");
    });
    expect(await screen.findByText(/refused in the browser/)).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "Sign In Again To Keep Using This App" }),
    ).toBeInTheDocument();
  });

  it("Link Again asks the same server", async () => {
    const link = fakeLink(locked("unknown_to_server"));
    gate(link);
    fireEvent.click(await screen.findByRole("button", { name: "Link Again" }));
    await screen.findByText("K7Q-4MX");
    expect(link.calls("link_start")[0]?.[1]).toEqual({ serverAddress: SERVER });
  });

  it("an error from Sign In Again is shown on the lock screen", async () => {
    const link = fakeLink(locked("sign_in_required"));
    link.answers.link_sign_in_again = () =>
      new Refusal({
        status: 502,
        code: "server_unreachable",
        message: "The server could not be reached.",
      });
    gate(link);
    fireEvent.click(await screen.findByRole("button", { name: "Sign In Again" }));
    expect(await screen.findByText("The server could not be reached.")).toBeInTheDocument();
  });

  it("counts down while linked and too long without the server", async () => {
    const link = fakeLink({
      ...LINKED,
      unreachable: true,
      offline: {
        secondsLeft: 2 * 86400 + 4 * 3600,
        lockAt: 1_795_300_000,
        limitSeconds: 7 * 86400,
      },
    });
    gate(link);
    await screen.findByText("The mail window");
    const note = screen.getByRole("complementary");
    expect(within(note).getByText(/locks itself in 2 days and 4 hours/)).toBeInTheDocument();
    fireEvent.click(within(note).getByRole("button", { name: "Try Again" }));
    await waitFor(() => {
      expect(link.calls("link_check_now")).toHaveLength(1);
    });
  });
});

describe("the desktop app with the link", () => {
  /** The app's commands: the link from `link`, mail refused while locked (as the app does). */
  function host(link: ReturnType<typeof fakeLink>, isLocked: () => boolean) {
    const invoke = vi.fn<Invoke>(async (command, args) => {
      if (command.startsWith("link_")) return link.invoke(command, args);
      if (command === "startup_status") return { status: "ok", dataDir: "G:/data" };
      if (isLocked())
        // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
        return Promise.reject({ status: 403, code: "forbidden", message: "This app is locked." });
      if (command === "mail_accounts")
        return [{ id: "1", email: "dana@example.com", displayName: "Dana Reyes" }];
      if (command === "mail_folders") return [];
      // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
      return Promise.reject({ status: 404, code: "not_found", message: "Not found." });
    });
    return { host: createDesktopHost(invoke), invoke };
  }

  function renderApp(desktop: DesktopHost) {
    render(
      <App
        clients={new FakeServer({ start: "unreachable" })}
        runtime="desktop"
        desktop={desktop}
        firstRun={memoryFirstRunStore(true)}
        loadEngineInfo={engineOk}
        initialSidebarOpen
      />,
    );
  }

  it("shows only the lock screen while locked, then the mail once unlocked", async () => {
    const link = fakeLink(locked("administrator"));
    let isLocked = true;
    const { host: desktop, invoke } = host(link, () => isLocked);
    renderApp(desktop);
    expect(
      await screen.findByRole("heading", {
        level: 1,
        name: "This App Has Been Locked By Your Administrator",
      }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Settings" })).not.toBeInTheDocument();

    isLocked = false;
    link.set(LINKED);
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByRole("button", { name: "Settings" })).toBeInTheDocument();
    // The mail was asked again after unlocking.
    expect(invoke.mock.calls.filter(([c]) => c === "mail_accounts").length).toBeGreaterThan(0);
  });

  it("puts WeMailIt Server in Settings, after Accounts", async () => {
    const link = fakeLink(LINKED);
    const { host: desktop } = host(link, () => false);
    renderApp(desktop);
    fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
    const nav = await screen.findByRole("navigation", { name: "Settings" });
    const names = within(nav)
      .getAllByRole("button")
      .map((b) => b.textContent);
    expect(names.slice(0, 2)).toEqual(["Accounts", "WeMailIt Server"]);
    fireEvent.click(within(nav).getByRole("button", { name: "WeMailIt Server" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "WeMailIt Server" }),
    ).toBeInTheDocument();
    expect(await screen.findByRole("heading", { name: "Linked" })).toBeInTheDocument();
    expect(
      screen.getAllByText("Only your administrator can unlink this app.").length,
    ).toBeGreaterThan(0);
  });
});

describe("Settings → WeMailIt Server", () => {
  const page = (link: ReturnType<typeof fakeLink>) =>
    render(<ServerLinkPage client={link.client} now={now} />);

  it("links: address, warning with a tick, the code, then the read-only Linked view", async () => {
    const link = fakeLink(STANDALONE);
    page(link);
    expect(await screen.findByText("Standalone")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Link To A WeMailIt Server" }));

    const field = screen.getByLabelText("Server Address");
    expect(field).toHaveFocus();
    expect(
      screen.getByText("For example webmail.example.com. Only https is used."),
    ).toBeInTheDocument();
    fireEvent.change(field, { target: { value: "webmail.example.com" } });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));

    const warning = await screen.findByRole("heading", {
      name: "Linking Cannot Be Undone From This Computer",
    });
    expect(warning).toHaveFocus();
    // The address exactly as it will be used.
    expect(screen.getByText(SERVER)).toBeInTheDocument();
    expect(screen.getByText(/could install WeMailIt again without the link/)).toBeInTheDocument();
    const go = screen.getByRole("button", { name: "Link And Sign In" });
    expect(go).toBeDisabled();
    fireEvent.click(
      screen.getByLabelText("I Understand That Only My Administrator Can Unlink This App"),
    );
    expect(go).toBeEnabled();
    fireEvent.click(go);

    expect(await screen.findByText("K7Q-4MX")).toBeInTheDocument();
    expect(link.calls("link_start")[0]?.[1]).toEqual({ serverAddress: "webmail.example.com" });
    fireEvent.click(screen.getByRole("button", { name: "Open The Browser Again" }));
    expect(
      await screen.findByText("The page was opened again in your browser."),
    ).toBeInTheDocument();

    act(() => {
      link.finish("linked");
    });
    expect(await screen.findByRole("heading", { name: "Linked" })).toBeInTheDocument();
    expect(
      screen.getByText("This app is now linked to webmail.example.com.", { exact: false }),
    ).toBeInTheDocument();
    expect(
      screen.getAllByText("Only your administrator can unlink this app.")[0],
    ).toBeInTheDocument();
    expect(screen.getByText("Dana Reyes (dana@example.com)")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /unlink/i })).not.toBeInTheDocument();
  });

  it("shows the address problem on the field", async () => {
    const link = fakeLink(STANDALONE);
    link.answers.link_check_address = () =>
      new Refusal({
        status: 422,
        code: "validation_failed",
        message: "Some fields are not valid.",
        fields: [
          {
            field: "serverAddress",
            code: "invalid",
            message: "Only https addresses can be used.",
          },
        ],
      });
    page(link);
    fireEvent.click(await screen.findByRole("button", { name: "Link To A WeMailIt Server" }));
    fireEvent.change(screen.getByLabelText("Server Address"), {
      target: { value: "http://webmail.example.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(await screen.findByText("Only https addresses can be used.")).toBeInTheDocument();
    expect(screen.getByLabelText("Server Address")).toHaveAttribute("aria-invalid", "true");
  });

  it.each([
    ["denied", /refused in the browser/],
    ["expired", /no longer valid/],
  ] as const)(
    "says so when the browser step is %s, and nothing is linked",
    async (outcome, text) => {
      const link = fakeLink(STANDALONE);
      link.set({ ...STANDALONE, pending: { ...LINKED_PENDING } });
      page(link);
      await screen.findByText("K7Q-4MX");
      act(() => {
        link.finish(outcome);
      });
      expect(await screen.findByText(text)).toBeInTheDocument();
      expect(screen.getByText("Standalone")).toBeInTheDocument();
    },
  );

  it("Cancel stops waiting", async () => {
    const link = fakeLink({ ...STANDALONE, pending: { ...LINKED_PENDING } });
    page(link);
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(await screen.findByText("Standalone")).toBeInTheDocument();
    expect(link.calls("link_cancel")).toHaveLength(1);
  });

  it("an error from starting is shown on the warning", async () => {
    const link = fakeLink(STANDALONE);
    link.answers.link_start = () =>
      new Refusal({
        status: 502,
        code: "server_unreachable",
        message: "The server could not be reached.",
      });
    page(link);
    fireEvent.click(await screen.findByRole("button", { name: "Link To A WeMailIt Server" }));
    fireEvent.change(screen.getByLabelText("Server Address"), {
      target: { value: "webmail.example.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    fireEvent.click(
      await screen.findByLabelText("I Understand That Only My Administrator Can Unlink This App"),
    );
    fireEvent.click(screen.getByRole("button", { name: "Link And Sign In" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The server could not be reached.");
  });

  it("says when the administrator unlinked the app", async () => {
    page(fakeLink({ ...STANDALONE, unlinked: { server: SERVER, at: 1_795_200_000 } }));
    expect(await screen.findByText(/Your Administrator Unlinked This App on/)).toBeInTheDocument();
    expect(screen.getByText(/stay on this computer and keep working/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Link To A WeMailIt Server" })).toBeInTheDocument();
  });

  it("shows the countdown and Try Again while the server cannot be reached", async () => {
    const link = fakeLink({
      ...LINKED,
      unreachable: true,
      offline: { secondsLeft: 3600 * 5, lockAt: 1_795_300_000, limitSeconds: 7 * 86400 },
    });
    page(link);
    expect(await screen.findByText("Cannot Reach The Server")).toBeInTheDocument();
    expect(screen.getByText(/locks itself in 5 hours/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    await waitFor(() => {
      expect(link.calls("link_check_now")).toHaveLength(1);
    });
  });

  it("is read-only while linked: Check Now only", async () => {
    page(fakeLink(LINKED));
    expect(await screen.findByRole("heading", { name: "Linked" })).toBeInTheDocument();
    const buttons = screen.getAllByRole("button").map((b) => b.textContent);
    expect(buttons).toEqual(["Check Now"]);
  });
});

const LINKED_PENDING = {
  kind: "link" as const,
  server: SERVER,
  code: "K7Q-4MX",
  browserAddress: "https://webmail.example.com/link-device?request=abc",
  expiresAt: 1_795_000_600,
};

describe("TauriLinkClient", () => {
  it("turns a command's error into an AccountError with its fields", async () => {
    const client = new TauriLinkClient(() =>
      // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors
      Promise.reject({ status: 403, code: "forbidden", message: "This app is locked." }),
    );
    const err = await client.state().catch((e: unknown) => e);
    expect(err).toBeInstanceOf(AccountError);
    expect((err as AccountError).status).toBe(403);
  });

  it("refuses an answer it cannot read", async () => {
    const client = new TauriLinkClient(() => Promise.resolve({ state: "open" }));
    const err = await client.state().catch((e: unknown) => e);
    expect((err as AccountError).status).toBe(500);
  });

  it("keeps a locked state locked even without a reason", () => {
    expect(parseLinkState({ ...LINKED, state: "locked", lock: null }).lock?.reason).toBe(
      "administrator",
    );
  });
});

describe("the desktop link wire (desktopLinkWire.json, checked by the Rust tests too)", () => {
  it("names the same commands", () => {
    expect([...LINK_COMMAND_NAMES]).toEqual(wire.commands);
  });

  it.each(Object.entries(wire.states))("reads the %s state exactly", (_, value) => {
    expect(parseLinkState(value)).toEqual(value);
  });

  it("knows every lock reason and wait outcome", async () => {
    for (const reason of wire.lockReasons) {
      const state = parseLinkState({
        ...wire.states.locked,
        lock: { reason, administratorContact: null },
      });
      expect(state.lock?.reason).toBe(reason);
    }
    for (const outcome of wire.waitOutcomes) {
      const client = new TauriLinkClient(() =>
        Promise.resolve({ outcome, state: wire.states.linked }),
      );
      expect((await client.wait()).outcome).toBe(outcome);
    }
    const client = new TauriLinkClient(() => Promise.resolve(wire.address));
    expect(await client.checkAddress("x")).toBe(wire.address.serverAddress);
  });

  it("the fake's states have the same fields as the app's", () => {
    const keys = Object.keys(wire.states.linked).sort();
    for (const state of [STANDALONE, LINKED, locked("administrator")])
      expect(Object.keys(state).sort()).toEqual(keys);
  });
});

describe("texts", () => {
  it("counts the time left", () => {
    expect(timeLeft(86400)).toBe("1 day");
    expect(timeLeft(2 * 86400 + 3600)).toBe("2 days and 1 hour");
    expect(timeLeft(7200)).toBe("2 hours");
    expect(timeLeft(60)).toBe("less than an hour");
  });

  it("names the offline limit the server set", () => {
    const s = {
      ...locked("offline"),
      offline: { secondsLeft: 0, lockAt: 0, limitSeconds: 3 * 86400 },
    };
    expect(lockTexts(s).text).toContain("for 3 days");
  });
});
