import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { createPortal } from "react-dom";
import { describe, expect, it, vi } from "vitest";

import { App } from "../App.tsx";
import { FakeServer } from "../api/fake.ts";
import { createDesktopHost, type DesktopHost, type Invoke } from "../api/tauri.ts";
import { AccountError } from "../api/tauriAccounts.ts";
import { memoryFirstRunStore } from "../start/firstRun.ts";
import { engineOk } from "../test/renderApp.tsx";
import wire from "../api/desktopLinkWire.json";
import { LINK_COMMAND_NAMES, parseLinkState, TauriLinkClient } from "../api/tauriLink.ts";
import { DesktopLinkGate, LINK_CHANGED_EVENT } from "./DesktopLinkGate.tsx";
import { LinkStatusItem } from "./LinkStatusItem.tsx";
import { ServerLinkPage } from "./ServerLinkPage.tsx";
import { fakeLink, LINKED, locked, Refusal, SERVER, STANDALONE } from "./fakeLink.ts";
import { SERVER_BUSY } from "../api/types.ts";
import {
  SERVER_BUSY_TAG,
  SERVER_BUSY_TITLE,
  checkResult,
  isServerBusy,
  lockTexts,
  spelledCode,
  timeLeft,
} from "./linkText.ts";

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
    ["check_needed", "Checking This App With Your WeMailIt Server"],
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

  it("Try Again that finds the server busy says so, and the app stays as it was", async () => {
    const link = fakeLink({ ...locked("offline"), busy: true });
    const onUnlocked = gate(link);
    fireEvent.click(await screen.findByRole("button", { name: "Try Again" }));
    expect(
      await screen.findByText(
        "The server is busy right now. Wait a moment and try again. The app stays locked until it can check in.",
      ),
    ).toHaveAttribute("role", "status");
    expect(screen.queryByText(/could not be reached/)).not.toBeInTheDocument();
    expect(onUnlocked).not.toHaveBeenCalled();
  });

  it("a busy server during Sign In Again is said in the server's words", async () => {
    const link = fakeLink(locked("sign_in_required"));
    link.answers.link_sign_in_again = () =>
      new Refusal({
        status: 503,
        code: "server_busy",
        message: "The server is busy right now. Wait a moment and try again.",
        retryAfterSeconds: 5,
      });
    gate(link);
    fireEvent.click(await screen.findByRole("button", { name: "Sign In Again" }));
    expect(
      await screen.findByText("The server is busy right now. Wait a moment and try again."),
    ).toBeInTheDocument();
    // Still the same lock screen: busy is not a refused sign-in.
    expect(
      screen.getByRole("heading", { name: "Sign In Again To Keep Using This App" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Sign In Again" })).toBeEnabled();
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
    // Kept but hidden and inert: not seen, not reachable, not read out.
    expect(screen.getByText("The mail window")).not.toBeVisible();
    link.set(STANDALONE);
    await waitFor(() => {
      expect(screen.getByText("The mail window")).toBeVisible();
    });
    // It was never unmounted, so nothing needs loading again.
    expect(onUnlocked).not.toHaveBeenCalled();
  });

  it("keeps a message being written through a lock, hidden and inert meanwhile", async () => {
    const link = fakeLink(LINKED);
    render(
      <DesktopLinkGate client={link.client} onUnlocked={vi.fn()} pollMs={60_000} now={now}>
        <textarea aria-label="Message" />
      </DesktopLinkGate>,
    );
    const field = await screen.findByLabelText("Message");
    fireEvent.change(field, { target: { value: "Half a sentence" } });
    link.set(locked("administrator"));
    act(() => {
      window.dispatchEvent(new Event(LINK_CHANGED_EVENT));
    });
    await screen.findByRole("heading", { name: "This App Has Been Locked By Your Administrator" });
    // Not in the accessibility tree while locked.
    expect(screen.queryByRole("textbox", { name: "Message" })).not.toBeInTheDocument();
    const wrapper = field.closest(".link-mail");
    expect(wrapper).toHaveAttribute("hidden");
    expect(wrapper).toHaveAttribute("inert");
    link.set(LINKED);
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByRole("textbox", { name: "Message" })).toHaveValue("Half a sentence");
  });

  it("while locked, everything in the page body but the lock screen is hidden and inert", async () => {
    const link = fakeLink(LINKED);
    // A sheet and a note the mail window put into the body (as Sheet and SenderCard do).
    function Portals() {
      return (
        <>
          {createPortal(
            <div className="sheet-layer">
              <div role="dialog" aria-label="Move To">
                <button type="button">Archive</button>
              </div>
            </div>,
            document.body,
          )}
          {createPortal(<div role="status">Saved to Contacts</div>, document.body)}
        </>
      );
    }
    render(
      <DesktopLinkGate client={link.client} onUnlocked={vi.fn()} pollMs={60_000} now={now}>
        <p>The mail window</p>
        <Portals />
      </DesktopLinkGate>,
    );
    expect(await screen.findByRole("dialog", { name: "Move To" })).toBeVisible();
    link.set(locked("administrator"));
    act(() => {
      window.dispatchEvent(new Event(LINK_CHANGED_EVENT));
    });
    const heading = await screen.findByRole("heading", {
      name: "This App Has Been Locked By Your Administrator",
    });
    // One opened while locked is covered as well.
    const late = document.createElement("div");
    late.textContent = "Opened while locked";
    document.body.append(late);
    await waitFor(() => {
      expect(late).toHaveAttribute("inert");
    });
    let walked = 0;
    for (const child of Array.from(document.body.children)) {
      if (child.contains(heading)) continue;
      walked += 1;
      expect(child).toHaveAttribute("inert");
      expect(child).not.toBeVisible();
    }
    expect(walked).toBeGreaterThanOrEqual(3);
    // Nothing of the mail window can be reached.
    expect(screen.queryByRole("dialog", { name: "Move To" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Archive" })).not.toBeInTheDocument();
    expect(screen.getByText("The mail window")).not.toBeVisible();

    link.set(LINKED);
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(await screen.findByRole("dialog", { name: "Move To" })).toBeVisible();
    expect(late).not.toHaveAttribute("inert");
    late.remove();
  });

  it("asks at once when the app says the lock changed", async () => {
    const link = fakeLink(LINKED);
    gate(link);
    await screen.findByText("The mail window");
    link.set(locked("administrator"));
    act(() => {
      window.dispatchEvent(new Event(LINK_CHANGED_EVENT));
    });
    expect(
      await screen.findByRole("heading", {
        name: "This App Has Been Locked By Your Administrator",
      }),
    ).toBeInTheDocument();
  });

  it.each(["administrator", "person_blocked"] as const)(
    "a %s lock whose link is lost says so and offers no Link Again",
    async (reason) => {
      gate(fakeLink(locked(reason, "it@example.com", true)));
      expect(await screen.findByText(/link to webmail\.example\.com is also lost/)).toBeVisible();
      expect(screen.queryByRole("button", { name: "Link Again" })).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Sign In Again" })).not.toBeInTheDocument();
    },
  );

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

  it("counts down in the status bar while linked and too long without the server", async () => {
    const link = fakeLink({
      ...LINKED,
      unreachable: true,
      offline: {
        secondsLeft: 2 * 86400 + 4 * 3600,
        lockAt: 1_795_300_000,
        limitSeconds: 7 * 86400,
      },
    });
    render(
      <DesktopLinkGate client={link.client} onUnlocked={vi.fn()} pollMs={60_000} now={now}>
        <footer className="statusbar" aria-label="Status">
          <LinkStatusItem />
        </footer>
      </DesktopLinkGate>,
    );
    const bar = await screen.findByRole("contentinfo", { name: "Status" });
    expect(await within(bar).findByText("Locks In 2 Days And 4 Hours")).toBeInTheDocument();
    // No fixed corner note any more.
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
    fireEvent.click(within(bar).getByRole("button", { name: "Try Again" }));
    expect(
      await within(bar).findByText("The server could not be reached. Try again later."),
    ).toHaveAttribute("role", "status");
    expect(link.calls("link_check_now")).toHaveLength(1);
  });

  it("shows no countdown while the server is reached", async () => {
    render(
      <DesktopLinkGate client={fakeLink(LINKED).client} onUnlocked={vi.fn()} now={now}>
        <footer className="statusbar" aria-label="Status">
          <LinkStatusItem />
        </footer>
      </DesktopLinkGate>,
    );
    await screen.findByRole("contentinfo", { name: "Status" });
    expect(screen.queryByText(/Locks In/)).not.toBeInTheDocument();
  });
});

describe("the browser step", () => {
  it("shows the code spelled out for screen readers", async () => {
    const link = fakeLink({ ...STANDALONE, pending: { ...LINKED_PENDING } });
    render(<ServerLinkPage client={link.client} now={now} />);
    expect(await screen.findByText("K7Q-4MX")).toHaveAttribute("aria-hidden", "true");
    expect(screen.getByText("Code K 7 Q 4 M X")).toBeInTheDocument();
    expect(spelledCode("ab-1")).toBe("Code a b 1");
  });

  it("a second waiter joins the first, and a result nobody waited for is kept", async () => {
    const link = fakeLink(STANDALONE);
    await link.client.start(SERVER);
    const first = link.client.wait();
    const second = link.client.wait();
    await waitFor(() => {
      expect(link.waiting()).toBe(2);
    });
    link.finish("linked");
    const [a, b] = await Promise.all([first, second]);
    expect(a.outcome).toBe("linked");
    expect(b).toEqual(a);

    await link.client.start(SERVER);
    link.finish("denied");
    expect((await link.client.wait()).outcome).toBe("denied");
    // Told once; then there is nothing to wait for.
    await expect(link.client.wait()).rejects.toMatchObject({ status: 409 });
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
    expect(
      await screen.findByText("The server could not be reached. Try again later."),
    ).toHaveAttribute("role", "status");
    expect(link.calls("link_check_now")).toHaveLength(1);
  });

  it("says the server was not reached even before the countdown starts", async () => {
    page(fakeLink({ ...LINKED, unreachable: true }));
    expect(await screen.findByText(/has not reached the server since/)).toBeInTheDocument();
    expect(screen.getByText(/keeps trying by itself/)).toBeInTheDocument();
  });

  it("says the server is busy (503 server_busy), never that it cannot be reached", async () => {
    const link = fakeLink({ ...LINKED, busy: true });
    page(link);
    expect(await screen.findByText("Server Busy")).toHaveClass("tag", "tag-warn");
    expect(screen.getByText("The Server Is Busy.")).toBeInTheDocument();
    expect(
      screen.getByText(/The server is busy right now\. Wait a moment and try again\./),
    ).toBeInTheDocument();
    expect(screen.getByText(/tries again by itself/)).toBeInTheDocument();
    expect(screen.queryByText("Cannot Reach The Server")).not.toBeInTheDocument();
    expect(screen.queryByText(/has not reached/)).not.toBeInTheDocument();
    expect(screen.queryByText(/cannot reach/i)).not.toBeInTheDocument();
    // Still linked: no Link button, no Unlink.
    expect(screen.getByRole("heading", { name: "Linked" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /unlink/i })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    expect(
      await screen.findByText("The server is busy right now. Wait a moment and try again.", {
        selector: "[role=status]",
      }),
    ).toBeInTheDocument();
    expect(link.calls("link_check_now")).toHaveLength(1);
  });

  it("a busy server with the countdown says when the app locks, without 'cannot reach'", async () => {
    page(
      fakeLink({
        ...LINKED,
        busy: true,
        offline: { secondsLeft: 3600 * 5, lockAt: 1_795_300_000, limitSeconds: 7 * 86400 },
      }),
    );
    expect(await screen.findByText("Server Busy")).toBeInTheDocument();
    expect(
      screen.getByText(/If it cannot check in by then.*locks itself in 5 hours/),
    ).toBeVisible();
    expect(screen.queryByText(/cannot reach/i)).not.toBeInTheDocument();
  });

  it("a busy server when starting says so as a warning, not 'could not be reached'", async () => {
    const link = fakeLink(STANDALONE);
    link.answers.link_start = () =>
      new Refusal({
        status: 503,
        code: "server_busy",
        message: "The server is busy right now. Wait a moment and try again.",
        retryAfterSeconds: 5,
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
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(
      "The Server Is Busy. The server is busy right now. Wait a moment and try again.",
    );
    expect(alert).toHaveClass("callout", "warn");
    expect(alert).not.toHaveTextContent(/reach/i);
    // The warning stays, so Link And Sign In can be pressed again.
    expect(screen.getByRole("button", { name: "Link And Sign In" })).toBeEnabled();
  });

  it("Check Now says what it found", async () => {
    page(fakeLink(LINKED));
    fireEvent.click(await screen.findByRole("button", { name: "Check Now" }));
    expect(await screen.findByText("The server was reached.")).toBeInTheDocument();
  });

  it("is read-only while linked: Check Now, and Open In Your Browser for the server's pages", async () => {
    page(fakeLink(LINKED));
    expect(await screen.findByRole("heading", { name: "Linked" })).toBeInTheDocument();
    const buttons = screen.getAllByRole("button").map((b) => b.textContent);
    // The comma after each Open In Your Browser is read only (part of its name with the row).
    expect(buttons).toEqual(["Check Now", "Open In Your Browser,", "Open In Your Browser,"]);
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

  it("reads busy only from an app that says so, and never together with unreachable", () => {
    expect(parseLinkState({ ...LINKED, busy: true }).busy).toBe(true);
    expect(parseLinkState({ ...LINKED, busy: true, unreachable: true }).busy).toBe(false);
    // An older app sends no `busy` at all.
    const older = JSON.parse(JSON.stringify({ ...LINKED, busy: undefined })) as unknown;
    expect(parseLinkState(older).busy).toBe(false);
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
    // Under a day: hours, never "0 days".
    expect(
      lockTexts({ ...s, offline: { secondsLeft: 0, lockAt: 0, limitSeconds: 12 * 3600 } }).text,
    ).toContain("for 12 hours");
  });

  it("names a lost link only for an administrator's or blocked person's lock", () => {
    expect(lockTexts(locked("administrator", null, true)).text).toContain("is also lost");
    expect(lockTexts(locked("person_blocked", null, true)).text).toContain("is also lost");
    expect(lockTexts(locked("administrator")).text).not.toContain("is also lost");
  });

  it("says what Try Again found", () => {
    expect(checkResult(LINKED)).toBe("The server was reached.");
    expect(checkResult({ ...LINKED, unreachable: true })).toContain("could not be reached");
    expect(checkResult(locked("administrator"))).toBe(
      "The server answered: the app is still locked.",
    );
  });

  it("says a busy server is busy, in the web start screen's words", () => {
    expect(SERVER_BUSY_TITLE).toBe("The Server Is Busy");
    expect(SERVER_BUSY_TAG).toBe("Server Busy");
    expect(checkResult({ ...LINKED, busy: true })).toBe(SERVER_BUSY);
    expect(checkResult({ ...locked("offline"), busy: true })).toBe(
      `${SERVER_BUSY} The app stays locked until it can check in.`,
    );
    expect(checkResult({ ...LINKED, busy: true })).not.toMatch(/reach/i);
  });

  it("tells a link command's 503 server_busy apart from other errors", () => {
    expect(isServerBusy(new AccountError(SERVER_BUSY, 503, "server_busy"))).toBe(true);
    expect(isServerBusy(new AccountError("x", 502, "server_unreachable"))).toBe(false);
    expect(isServerBusy(new AccountError("x", 503, "internal"))).toBe(false);
    expect(isServerBusy(new Error("x"))).toBe(false);
  });
});
