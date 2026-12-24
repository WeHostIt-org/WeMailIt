import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import type { ContactsOutcome, ContactPageWire } from "../api/types.ts";
import { renderApp } from "../test/renderApp.tsx";
import type { Recipient } from "./ContactCard.tsx";
import { contactsClient, type ContactsClient } from "./contactsClient.ts";
import { addressLines, mapsProvider, mapsUrl, safePhoto, safeWebsite } from "./contactsModel.ts";
import { CONTACTS_PAGE, ContactsView, SORT_KEY } from "./ContactsView.tsx";

async function signedIn(setUp?: (fake: FakeServer) => void) {
  const fake = new FakeServer({ start: "signedOut" });
  setUp?.(fake);
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  const client = contactsClient(fake.mail);
  if (!client) throw new Error("the fake has contacts");
  return { fake, client };
}

type Props = Parameters<typeof ContactsView>[0];

function show(client: ContactsClient, over: Partial<Props> = {}) {
  const sent: Recipient[][] = [];
  const props: Props = {
    client,
    phone: false,
    canMail: true,
    online: true,
    onNewMessage: (to) => {
      sent.push(to);
    },
    pollMs: 5,
    searchDelayMs: 0,
    ...over,
  };
  const view = render(<ContactsView {...props} />);
  const again = (more: Partial<Props>) => {
    view.rerender(<ContactsView {...props} {...more} />);
  };
  return { sent, view, again };
}

const rows = () => screen.queryAllByRole("option");
const rowNames = () => rows().map((r) => r.querySelector(".c-row-name")?.textContent);
const rowOf = (name: string) => {
  const row = rows().find((r) => r.querySelector(".c-row-name")?.textContent === name);
  if (!row) throw new Error(`no row ${name}`);
  return row;
};
const syncs = (fake: FakeServer) =>
  fake.exchanges.filter((e) => e.method === "POST" && e.path.endsWith("/contacts/sync"));
/** "10:32" today, else "21 Apr" (the fake server's clock is not today). */
const WHEN = "([0-9]{2}:[0-9]{2}|[0-9]{1,2} [A-Z][a-z]{2})";
const nowSec = () => Math.floor(Date.now() / 1000);

let clipboard: string[] = [];

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

beforeEach(() => {
  clipboard = [];
  localStorage.clear();
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: (text: string) => {
        clipboard.push(text);
        return Promise.resolve();
      },
    },
  });
});

describe("Contacts window", () => {
  it("syncs on opening when never synced, then lists the books and contacts in letter groups", async () => {
    const { fake, client } = await signedIn();
    show(client);
    expect(await screen.findByText("Mira Okafor")).toBeTruthy();
    // Synced once, by the window opening (never synced before).
    expect(syncs(fake)).toHaveLength(1);
    const books = screen.getByRole("navigation", { name: "Address Books" });
    expect(within(books).getByRole("button", { name: /Personal/ })).toBeTruthy();
    const team = within(books).getByRole("button", { name: /Team \(Shared With You\)/ });
    expect(within(team).getByText(", Read Only")).toBeTruthy();
    expect(within(books).getByText(FAKE_MAILBOX.email)).toBeTruthy();
    const listbox = screen.getByRole("listbox");
    expect(listbox).toHaveAttribute("aria-multiselectable", "true");
    expect(
      within(listbox)
        .getAllByRole("group")
        .map((g) => g.textContent.charAt(0)),
    ).toEqual(["#", "A", "D", "E", "L", "M", "Z"]);
    expect(screen.getByText(new RegExp(`^7 Contacts · Synced · ${WHEN}$`))).toBeTruthy();
    // One book.
    fireEvent.click(team);
    await waitFor(() => {
      expect(rowNames()).toEqual(["8th Floor Reception", "Ana Souza"]);
    });
  });

  it("does not sync on opening when the last sync is recent, and says when it was", async () => {
    const { fake, client } = await signedIn((f) => {
      f.contacts.syncedAt(FAKE_MAILBOX.email, nowSec() - 60);
    });
    show(client);
    expect(await screen.findByText("Mira Okafor")).toBeTruthy();
    expect(screen.getByText(/^7 Contacts · Synced · \d\d:\d\d$/)).toBeTruthy();
    // Wait a little: no sync starts by itself.
    await act(() => new Promise((r) => setTimeout(r, 30)));
    expect(syncs(fake)).toHaveLength(0);
    // Sync is the manual way.
    fireEvent.click(screen.getByRole("button", { name: "Sync" }));
    await waitFor(() => {
      expect(syncs(fake)).toHaveLength(1);
    });
  });

  it("syncs on opening when the last sync is older than 15 minutes", async () => {
    const { fake, client } = await signedIn((f) => {
      f.contacts.syncedAt(FAKE_MAILBOX.email, nowSec() - 16 * 60);
    });
    show(client);
    await screen.findByText("Mira Okafor");
    await waitFor(() => {
      expect(syncs(fake)).toHaveLength(1);
    });
  });

  it("follows a background sync that runs, instead of starting another", async () => {
    const { fake, client } = await signedIn((f) => {
      f.contacts.syncedAt(FAKE_MAILBOX.email, nowSec() - 60);
      f.contacts.holdRunning = true;
    });
    fake.contacts.startBackgroundSync(FAKE_MAILBOX.email);
    show(client);
    expect(await screen.findByText(/Syncing Contacts…/)).toBeTruthy();
    fake.contacts.holdRunning = false;
    expect(await screen.findByText(new RegExp(`Synced · ${WHEN}`))).toBeTruthy();
    expect(syncs(fake)).toHaveLength(0);
    const polls = fake.exchanges.filter(
      (e) => e.method === "GET" && e.path.endsWith("/contacts/sync"),
    );
    expect(polls.length).toBeGreaterThan(0);
    expect(polls.every((e) => e.byItself)).toBe(true);
  });

  it("searches as you type, says when nothing matches, and sorts by last name (remembered)", async () => {
    const { client } = await signedIn();
    const { view } = show(client);
    await screen.findByText("Mira Okafor");
    const search = screen.getByLabelText("Search Contacts");
    fireEvent.change(search, { target: { value: "zoe" } });
    await waitFor(() => {
      expect(rowNames()).toEqual(["Zoë Müller"]);
    });
    fireEvent.change(search, { target: { value: "nobody" } });
    expect(await screen.findByText("No Contacts Match “nobody”")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Clear Search" }));
    await screen.findByText("Mira Okafor");
    fireEvent.click(screen.getByRole("button", { name: /Sort: First Name/ }));
    expect(await screen.findByText("Berg, Daniel")).toBeTruthy();
    expect(screen.getByText("Okafor, Mira")).toBeTruthy();
    expect(screen.getByRole("button", { name: /Sort: Last Name/ })).toBeTruthy();
    expect(localStorage.getItem(SORT_KEY)).toBe("last_name");
    view.unmount();
    show(client);
    expect(await screen.findByText("Okafor, Mira")).toBeTruthy();
    expect(screen.getByRole("button", { name: /Sort: Last Name/ })).toBeTruthy();
  });

  it("shows a card as text, with Copy, safe links, the photo and New Message", async () => {
    const { fake, client } = await signedIn();
    await client.syncContacts("a1");
    fake.contacts.addContact(FAKE_MAILBOX.email, {
      formattedName: "<b>Bold</b> Person",
      emails: [{ label: { kind: "work" }, address: "bold@example.test" }],
      websites: ["javascript:alert(1)", "https://bold.example.test/"],
      note: "<img src=x onerror=alert(1)>",
    });
    const { sent } = show(client);
    fireEvent.click(await screen.findByText("Mira Okafor"));
    const card = await screen.findByRole("article", { name: "Mira Okafor" });
    expect(within(card).getByText("Founder · Okafor Design")).toBeTruthy();
    // Its address book and account; a card of your own can be changed.
    expect(card.querySelector(".c-card-book")).toHaveTextContent(
      `Personal · ${FAKE_MAILBOX.email}`,
    );
    expect(card.querySelector(".c-card-book")).not.toHaveTextContent(/Read Only/);
    expect(within(card).getByRole("button", { name: "Edit" })).toBeEnabled();
    const photo = card.querySelector("img");
    expect(photo?.getAttribute("src")).toMatch(/^data:image\/png;base64,/);
    expect(within(card).getByText("21 April 1988")).toBeTruthy();
    const site = within(card).getByRole("link", { name: /okafor\.example\.test/ });
    expect(site.getAttribute("href")).toBe("https://okafor.example.test/");
    expect(site.getAttribute("target")).toBe("_blank");
    expect(site.getAttribute("rel")).toContain("noopener");
    const [, copyHome] = within(card).getAllByRole("button", { name: "Copy Email Address" });
    const [copyMobile] = within(card).getAllByRole("button", { name: "Copy Phone Number" });
    if (!copyHome || !copyMobile) throw new Error("Copy buttons are missing");
    fireEvent.click(copyHome);
    fireEvent.click(copyMobile);
    fireEvent.click(within(card).getByRole("button", { name: "Copy Address" }));
    await waitFor(() => {
      expect(clipboard).toEqual([
        "mira.okafor@home.example.test",
        "+44 7700 900123",
        "12 Example Street, EC1A 1AA London, United Kingdom",
      ]);
    });
    expect(await screen.findByText("Address copied.")).toBeTruthy();
    // No tel: links on the desktop card: numbers are text with Copy.
    expect(card.querySelector('a[href^="tel:"]')).toBeNull();
    fireEvent.click(within(card).getByRole("button", { name: "New Message" }));
    fireEvent.click(within(card).getByRole("button", { name: "mira.okafor@home.example.test" }));
    expect(sent).toEqual([
      [{ name: "Mira Okafor", address: "mira@okafor.example.test" }],
      [{ name: "Mira Okafor", address: "mira.okafor@home.example.test" }],
    ]);

    // Hostile text stays text; only http/https websites become links.
    fireEvent.click(screen.getByText("<b>Bold</b> Person"));
    const bold = await screen.findByRole("article", { name: "<b>Bold</b> Person" });
    expect(bold.querySelector("b, img")).toBeNull();
    expect(within(bold).getByText("<img src=x onerror=alert(1)>")).toBeTruthy();
    const links = Array.from(bold.querySelectorAll("a")).map((a) => a.getAttribute("href"));
    expect(links).toEqual(["https://bold.example.test/"]);
  });

  it("says Copied again each time", async () => {
    const { client } = await signedIn();
    show(client);
    fireEvent.click(await screen.findByText("Mira Okafor"));
    const card = await screen.findByRole("article", { name: "Mira Okafor" });
    const live = document.querySelector('.contacts [role="status"][aria-live="polite"]');
    const [copy] = within(card).getAllByRole("button", { name: "Copy Email Address" });
    if (!copy || !live) throw new Error("missing");
    fireEvent.click(copy);
    await waitFor(() => {
      expect(live.textContent).toBe("Email Address copied.");
    });
    fireEvent.click(copy);
    await waitFor(() => {
      expect(live.textContent).toBe("Email Address copied.\u00a0");
    });
  });

  it("names a shared book's cards plainly, and a company card only once", async () => {
    const { fake, client } = await signedIn();
    await client.syncContacts("a1");
    fake.contacts.addContact(FAKE_MAILBOX.email, {
      formattedName: "Acme Ltd",
      company: "Acme Ltd",
      emails: [{ label: { kind: "work" }, address: "office@acme.example.test" }],
    });
    show(client);
    fireEvent.click(await screen.findByText("Ana Souza"));
    const ana = await screen.findByRole("article", { name: "Ana Souza" });
    expect(ana.querySelector(".c-card-book")).toHaveTextContent(
      `Team (Shared With You) · ${FAKE_MAILBOX.email}Read Only`,
    );
    expect(ana.querySelector(".c-card-book")).not.toHaveTextContent("In This Version");
    fireEvent.click(screen.getByText("Acme Ltd"));
    const acme = await screen.findByRole("article", { name: "Acme Ltd" });
    expect(acme.querySelector(".c-card-sub")).toBeNull();
    expect(within(acme).getAllByText("Acme Ltd")).toHaveLength(1);
    // Nor in its row.
    expect(rowOf("Acme Ltd").querySelector(".c-row-sub")?.textContent).toBe(
      "office@acme.example.test",
    );
  });

  it("says which fields it cannot show, by example", async () => {
    const { fake, client } = await signedIn();
    await client.syncContacts("a1");
    fake.contacts.addContact(FAKE_MAILBOX.email, {
      formattedName: "Many Fields",
      unknownCount: 5,
      unknown: ["IMPP", "X-SOCIALPROFILE", "KEY", "GEO", "X-CUSTOM"],
    });
    show(client);
    fireEvent.click(await screen.findByText("Zoë Müller"));
    const zoe = await screen.findByRole("article", { name: "Zoë Müller" });
    expect(zoe.querySelector(".c-kept")?.textContent).toBe(
      "2 more fields that WeMailIt cannot show (for example related people and a social profile). They stay unchanged on the server.",
    );
    // Only a few: nothing more to show.
    expect(within(zoe).queryByRole("button", { name: "Show What They Are" })).toBeNull();
    fireEvent.click(screen.getByText("Many Fields"));
    const many = await screen.findByRole("article", { name: "Many Fields" });
    expect(many.querySelector(".c-kept span")?.textContent).toBe(
      "5 more fields that WeMailIt cannot show (for example an instant messaging address, a social profile and a key). They stay unchanged on the server.",
    );
    const button = within(many).getByRole("button", { name: "Show What They Are" });
    expect(button).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(button);
    const list = within(many).getByRole("list", { name: "Fields WeMailIt Cannot Show" });
    expect(
      within(list)
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual(["IMPP", "X-SOCIALPROFILE", "KEY", "GEO", "X-CUSTOM"]);
  });

  it("chooses several contacts with Ctrl+click and the round box, and writes to them", async () => {
    const { client } = await signedIn();
    const { sent } = show(client);
    await screen.findByText("Mira Okafor");
    fireEvent.click(rowOf("Mira Okafor"));
    fireEvent.click(rowOf("Daniel Berg"), { ctrlKey: true });
    const bar = screen.getByRole("region", { name: "Chosen Contacts" });
    expect(within(bar).getByText("2 Chosen")).toBeTruthy();
    expect(screen.getByRole("heading", { name: "2 Contacts Chosen" })).toBeTruthy();
    // The round box chooses too.
    const box = rowOf("Ana Souza").querySelector(".c-check");
    if (!box) throw new Error("no box");
    fireEvent.click(box);
    expect(within(bar).getByText("3 Chosen")).toBeTruthy();
    fireEvent.click(box);
    expect(rowOf("Ana Souza")).toHaveAttribute("aria-selected", "false");
    fireEvent.click(screen.getByRole("button", { name: "New Message To All 2" }));
    expect(sent).toEqual([
      [
        { name: "Mira Okafor", address: "mira@okafor.example.test" },
        { name: "Daniel Berg", address: "daniel@berg.example.test" },
      ],
    ]);
    fireEvent.click(within(bar).getByRole("button", { name: "End Choosing" }));
    expect(screen.queryByRole("region", { name: "Chosen Contacts" })).toBeNull();
  });

  it("is worked with the keyboard: arrows, Shift, Space, Ctrl+A and Escape", async () => {
    const { client } = await signedIn();
    show(client);
    await screen.findByText("Mira Okafor");
    const all = rows();
    const [first, second, third] = all;
    if (!first || !second || !third) throw new Error("rows");
    // One Tab stop.
    expect(all.filter((r) => r.tabIndex === 0)).toHaveLength(1);
    // From the search box, ArrowDown goes to the list.
    fireEvent.keyDown(screen.getByLabelText("Search Contacts"), { key: "ArrowDown" });
    await waitFor(() => {
      expect(first).toHaveFocus();
    });
    fireEvent.keyDown(first, { key: "ArrowDown" });
    await waitFor(() => {
      expect(second).toHaveFocus();
    });
    expect(second).toHaveAttribute("aria-selected", "true");
    expect(second.tabIndex).toBe(0);
    const name = second.querySelector(".c-row-name")?.textContent ?? "";
    expect(await screen.findByRole("article", { name })).toBeTruthy();
    fireEvent.keyDown(second, { key: "ArrowDown", shiftKey: true });
    expect(screen.getByText("2 Chosen")).toBeTruthy();
    fireEvent.keyDown(third, { key: " " });
    expect(third).toHaveAttribute("aria-selected", "false");
    expect(screen.queryByText("2 Chosen")).toBeNull();
    fireEvent.keyDown(third, { key: "a", ctrlKey: true });
    expect(screen.getByText(`${String(all.length)} Chosen`)).toBeTruthy();
    fireEvent.keyDown(third, { key: "Escape" });
    expect(screen.queryByRole("region", { name: "Chosen Contacts" })).toBeNull();
    fireEvent.keyDown(third, { key: "End" });
    await waitFor(() => {
      expect(all.at(-1)).toHaveFocus();
    });
    fireEvent.keyDown(all.at(-1) as HTMLElement, { key: "Home" });
    await waitFor(() => {
      expect(first).toHaveFocus();
    });
  });

  it("has no New Message without an account to send from", async () => {
    const { client } = await signedIn();
    show(client, { canMail: false });
    fireEvent.click(await screen.findByText("Mira Okafor"));
    const card = await screen.findByRole("article", { name: "Mira Okafor" });
    expect(within(card).queryByRole("button", { name: "New Message" })).toBeNull();
    expect(within(card).getAllByRole("button", { name: "Copy Email Address" })).toHaveLength(2);
  });

  it("opens the contact asked for (Open Contact), also when it opens with it", async () => {
    const { client } = await signedIn();
    const { again, view } = show(client);
    await screen.findByText("Mira Okafor");
    again({ show: { contactId: "c2", n: 1 } });
    expect(await screen.findByRole("article", { name: "Daniel Berg" })).toBeTruthy();
    view.unmount();
    // The window opens with the request (Open Contact from a message).
    show(client, { show: { contactId: "c1", n: 2 } });
    expect(await screen.findByRole("article", { name: "Mira Okafor" })).toBeTruthy();
  });

  it("drops a Show More answer for a list that changed meanwhile", async () => {
    const { fake, client } = await signedIn();
    await client.syncContacts("a1");
    for (let i = 0; i < CONTACTS_PAGE + 5; i++)
      fake.contacts.addContact(FAKE_MAILBOX.email, {
        formattedName: `Person ${String(i).padStart(3, "0")}`,
      });
    const held: { release?: () => void } = {};
    const slow: ContactsClient = {
      ...client,
      queryContacts: (q) => {
        const answer = client.queryContacts(q);
        if ((q.offset ?? 0) === 0) return answer;
        return new Promise<ContactPageWire>((resolve) => {
          held.release = () => {
            void answer.then(resolve);
          };
        });
      },
    };
    show(slow);
    await waitFor(() => {
      expect(rows()).toHaveLength(CONTACTS_PAGE);
    });
    fireEvent.click(screen.getByRole("button", { name: /Show More/ }));
    fireEvent.change(screen.getByLabelText("Search Contacts"), { target: { value: "zoe" } });
    await waitFor(() => {
      expect(rowNames()).toEqual(["Zoë Müller"]);
    });
    await act(async () => {
      held.release?.();
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(rowNames()).toEqual(["Zoë Müller"]);
  });
});

describe("Contacts sync states", () => {
  it("shows the first sync while it runs, then the contacts", async () => {
    const { fake, client } = await signedIn((f) => {
      f.contacts.holdRunning = true;
    });
    show(client);
    // Held running: shown for as long as it runs (no race with the poll timing).
    expect(await screen.findByRole("heading", { name: "Finding Your Address Books" })).toBeTruthy();
    fake.contacts.holdRunning = false;
    expect(await screen.findByText("Mira Okafor")).toBeTruthy();
    const polls = fake.exchanges.filter(
      (e) => e.method === "GET" && e.path.endsWith("/contacts/sync"),
    );
    expect(polls.length).toBeGreaterThan(0);
    expect(polls.every((e) => e.byItself)).toBe(true);
  });

  it("stops waiting for a sync that does not end, and says so", async () => {
    const { client } = await signedIn((f) => {
      f.contacts.holdRunning = true;
    });
    show(client, { giveUpMs: 25 });
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(
      `The contacts sync of ${FAKE_MAILBOX.email} is taking a long time, so WeMailIt stopped waiting for it.`,
    );
    expect(screen.queryByRole("heading", { name: "Finding Your Address Books" })).toBeNull();
  });

  const cases: [ContactsOutcome, string, string][] = [
    ["none_found", "No Address Books Found", "What Was Tried"],
    ["sign_in_refused", "The Mail Server Refused The Sign-In For Contacts", "tick DAV"],
    ["unavailable", "The Contacts Service Cannot Be Reached", "could not be reached"],
    ["failed", "Contacts Could Not Be Synced", "The address books could not be synced."],
    ["too_large_to_keep", "Too Many Contacts To Keep", "larger than WeMailIt keeps"],
  ];
  for (const [outcome, title, detail] of cases)
    it(`shows ${outcome} before any address book was found`, async () => {
      const { fake, client } = await signedIn((f) => {
        f.contacts.nextOutcomes.push(outcome);
      });
      show(client);
      const heading = await screen.findByRole("heading", { name: title, level: 2 });
      // The explanation is in the same box as its title.
      expect(heading.closest(".c-emptybox")).toHaveTextContent(detail);
      if (outcome === "none_found")
        expect(screen.getByText("https://mail.example.test/.well-known/carddav")).toBeTruthy();
      // Look Again syncs again (and this time finds the books).
      fireEvent.click(screen.getByRole("button", { name: "Look Again" }));
      expect(await screen.findByText("Mira Okafor")).toBeTruthy();
      expect(syncs(fake)).toHaveLength(2);
    });

  it("keeps the contacts and says so when a later sync fails", async () => {
    const { fake, client } = await signedIn();
    show(client);
    await screen.findByText("Mira Okafor");
    fake.contacts.nextOutcomes.push("sign_in_refused");
    fireEvent.click(screen.getByRole("button", { name: "Sync" }));
    expect(
      await screen.findByText("The Mail Server Refused The Sign-In For Contacts."),
    ).toBeTruthy();
    expect(screen.getByText("Mira Okafor")).toBeTruthy();
  });

  it("says when the server has no address books at all", async () => {
    const { client } = await signedIn((f) => {
      f.contacts.empty = true;
    });
    show(client);
    expect(await screen.findByText("No Address Books Found")).toBeTruthy();
  });

  it("refuses a single sign-on or recovery session in plain words", async () => {
    const { client } = await signedIn((f) => {
      f.contacts.forbidden = true;
    });
    show(client);
    expect(await screen.findByText("Contacts Need Your Mail Account")).toBeTruthy();
    expect(
      screen.getByText(/Contacts come from your mailbox, and this sign-in has none/),
    ).toBeTruthy();
  });

  it("does not sync while offline, and syncs once the connection is back", async () => {
    const { fake, client } = await signedIn();
    const { again } = show(client, { online: false, recentlyUsed: () => true });
    expect(await screen.findByText("You Are Offline")).toBeTruthy();
    expect(fake.exchanges.some((e) => e.path.endsWith("/contacts/sync"))).toBe(false);
    again({ online: true, recentlyUsed: () => true });
    expect(await screen.findByText("Mira Okafor")).toBeTruthy();
    expect(syncs(fake)).toHaveLength(1);
  });

  it("does not sync when the connection is back if nobody used the window lately", async () => {
    const { fake, client } = await signedIn();
    const { again } = show(client, { online: false, recentlyUsed: () => false });
    expect(await screen.findByText("You Are Offline")).toBeTruthy();
    again({ online: true, recentlyUsed: () => false });
    await act(() => new Promise((r) => setTimeout(r, 30)));
    expect(syncs(fake)).toHaveLength(0);
  });

  it("shows the contacts as of the last sync while offline", async () => {
    const { fake, client } = await signedIn();
    await client.syncContacts("a1");
    const n = fake.exchanges.length;
    show(client, { online: false });
    expect(await screen.findByText("Mira Okafor")).toBeTruthy();
    expect(screen.getByText(/These are your contacts as of the last sync/)).toBeTruthy();
    expect(
      screen.getByText(new RegExp(`^7 Contacts · Offline · Contacts From ${WHEN}$`)),
    ).toBeTruthy();
    expect(fake.exchanges.slice(n).some((e) => e.path.endsWith("/contacts/sync"))).toBe(false);
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Sync" }).disabled).toBe(true);
  });

  it("says when syncing was refused for too many requests", async () => {
    const { fake, client } = await signedIn();
    show(client);
    await screen.findByText("Mira Okafor");
    fake.contacts.throttleNext = 1;
    fireEvent.click(screen.getByRole("button", { name: "Sync" }));
    const alert = await screen.findByRole("alert");
    expect(alert.closest(".c-banners")).not.toBeNull();
    expect(alert.textContent).not.toBe("");
    // The contacts stay.
    expect(screen.getByText("Mira Okafor")).toBeTruthy();
  });
});

describe("Contacts on a phone", () => {
  it("shows the list, then the card as a page with Back, focus and place kept", async () => {
    const { client } = await signedIn();
    show(client, { phone: true });
    fireEvent.click(await screen.findByText("Mira Okafor"));
    const card = await screen.findByRole("article", { name: "Mira Okafor" });
    // The card's heading has the focus (moved in an effect after the card is shown, which
    // can run a moment later); the list is hidden (kept for Back).
    await waitFor(() => {
      expect(within(card).getByRole("heading", { level: 2, name: "Mira Okafor" })).toHaveFocus();
    });
    expect(screen.queryByRole("searchbox", { name: "Search Contacts" })).toBeNull();
    // A browser on a phone hands numbers to the phone (not the desktop app).
    expect(within(card).getByRole("link", { name: "Call" }).getAttribute("href")).toBe(
      "tel:+447700900123",
    );
    expect(within(card).getByRole("link", { name: "Text" }).getAttribute("href")).toBe(
      "sms:+447700900123",
    );
    fireEvent.click(within(card).getByRole("button", { name: "Back" }));
    expect(await screen.findByRole("searchbox", { name: "Search Contacts" })).toBeTruthy();
    await waitFor(() => {
      expect(rowOf("Mira Okafor")).toHaveFocus();
    });
  });

  it("offers Call, Send Text Message and Copy Number for a number", async () => {
    const { client } = await signedIn();
    show(client, { phone: true });
    fireEvent.click(await screen.findByText("Mira Okafor"));
    const card = await screen.findByRole("article", { name: "Mira Okafor" });
    fireEvent.click(within(card).getByRole("button", { name: "+44 7700 900123" }));
    let sheet = screen.getByRole("dialog", { name: "+44 7700 900123" });
    expect(within(sheet).getByRole("link", { name: "Call" }).getAttribute("href")).toBe(
      "tel:+447700900123",
    );
    expect(
      within(sheet).getByRole("link", { name: "Send Text Message" }).getAttribute("href"),
    ).toBe("sms:+447700900123");
    fireEvent.click(within(sheet).getByRole("button", { name: "Copy Number" }));
    await waitFor(() => {
      expect(clipboard).toEqual(["+44 7700 900123"]);
    });
    expect(screen.queryByRole("dialog")).toBeNull();
    // A number that is not plain digits cannot be called from here: Copy only.
    fireEvent.click(within(card).getByRole("button", { name: "020 7946 0018 ext. 4" }));
    sheet = screen.getByRole("dialog", { name: "020 7946 0018 ext. 4" });
    expect(within(sheet).queryByRole("link")).toBeNull();
    expect(within(sheet).getByRole("button", { name: "Copy Number" })).toBeTruthy();
  });

  it("offers Copy Address and Open In Maps for an address, naming the maps", async () => {
    const { client } = await signedIn();
    show(client, { phone: true });
    fireEvent.click(await screen.findByText("Mira Okafor"));
    const card = await screen.findByRole("article", { name: "Mira Okafor" });
    fireEvent.click(within(card).getByRole("button", { name: /Address Options/ }));
    const sheet = screen.getByRole("dialog", { name: "Postal Address" });
    const maps = within(sheet).getByRole("link", { name: /Open In Maps/ });
    expect(maps.getAttribute("href")).toBe(
      "https://maps.apple.com/?q=12%20Example%20Street%2C%20EC1A%201AA%20London%2C%20United%20Kingdom",
    );
    expect(sheet).toHaveTextContent(mapsProvider(navigator.userAgent));
    fireEvent.click(within(sheet).getByRole("button", { name: "Copy Address" }));
    await waitFor(() => {
      expect(clipboard).toEqual(["12 Example Street, EC1A 1AA London, United Kingdom"]);
    });
  });

  it("chooses the address book from a sheet when there is no drawer slot", async () => {
    const { client } = await signedIn();
    const drawer = { open: false, onOpen: vi.fn() };
    show(client, { phone: true, drawer });
    await screen.findByText("Mira Okafor");
    fireEvent.click(screen.getByRole("button", { name: "Menu" }));
    expect(drawer.onOpen).toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Address Books" }));
    const sheet = screen.getByRole("dialog", { name: "Address Books" });
    fireEvent.click(within(sheet).getByRole("button", { name: /Team/ }));
    await waitFor(() => {
      expect(rowNames()).toEqual(["8th Floor Reception", "Ana Souza"]);
    });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("puts the address books in the drawer, which is called Address Books", async () => {
    const { client } = await signedIn();
    const slot = document.createElement("div");
    document.body.append(slot);
    const drawer = { open: false, onOpen: vi.fn() };
    const chosen = vi.fn();
    show(client, { phone: true, drawer, folderSlot: slot, onBookChosen: chosen });
    await screen.findByText("Mira Okafor");
    expect(screen.getByRole("button", { name: "Address Books" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );
    expect(screen.queryByRole("button", { name: "Folders" })).toBeNull();
    const books = within(slot).getByRole("navigation", { name: "Address Books" });
    fireEvent.click(within(books).getByRole("button", { name: /Team/ }));
    expect(chosen).toHaveBeenCalled();
    await waitFor(() => {
      expect(rowNames()).toEqual(["8th Floor Reception", "Ana Souza"]);
    });
    slot.remove();
  });
});

describe("Contacts in the app", () => {
  async function app(prepare: (fake: FakeServer) => Promise<void> = () => Promise.resolve()) {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await fake.mail.syncAccount("a1");
    await prepare(fake);
    await renderApp({ source: "server", clients: fake });
    await screen.findByRole("listbox", { name: "Conversations" });
    return fake;
  }

  it("opens from the rail, and New Message goes to the mail window with the address", async () => {
    await app();
    fireEvent.click(screen.getByRole("button", { name: "Contacts" }));
    fireEvent.click(await screen.findByText("Mira Okafor"));
    const card = await screen.findByRole("article", { name: "Mira Okafor" });
    fireEvent.click(within(card).getByRole("button", { name: "New Message" }));
    const composer = await screen.findByRole("region", { name: "New Message" });
    expect(within(composer).getByText("Mira Okafor")).toBeInTheDocument();
    expect(within(composer).getByText("mira@okafor.example.test")).toBeInTheDocument();
  });

  it("keeps the search and the open contact when switching to Mail and back", async () => {
    const fake = await app();
    fireEvent.click(screen.getByRole("button", { name: "Contacts" }));
    await screen.findByText("Mira Okafor");
    fireEvent.change(screen.getByLabelText("Search Contacts"), { target: { value: "zoe" } });
    fireEvent.click(await screen.findByText("Zoë Müller"));
    await screen.findByRole("article", { name: "Zoë Müller" });
    const synced = syncs(fake).length;
    fireEvent.click(screen.getByRole("button", { name: "Mail" }));
    await screen.findByRole("listbox", { name: "Conversations" });
    expect(screen.queryByRole("article", { name: "Zoë Müller" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Contacts" }));
    expect(await screen.findByRole("article", { name: "Zoë Müller" })).toBeTruthy();
    expect(screen.getByLabelText("Search Contacts")).toHaveValue("zoe");
    // Not synced again by showing it again (synced moments ago).
    await act(() => new Promise((r) => setTimeout(r, 30)));
    expect(syncs(fake)).toHaveLength(synced);
  });

  it("opens the contact from the sender card's Open Contact", async () => {
    await app(async (fake) => {
      await fake.mail.syncContacts?.("a1");
      fake.contacts.addContact(FAKE_MAILBOX.email, {
        formattedName: "Sam Sender",
        emails: [{ label: { kind: "work" }, address: "sender@example.test" }],
      });
    });
    fireEvent.click(
      (await screen.findAllByRole("option", { name: /^Sam Sender/ }))[0] as HTMLElement,
    );
    fireEvent.click(
      (await screen.findAllByRole("button", { name: "Sam Sender" }))[0] as HTMLElement,
    );
    const card = screen.getByRole("dialog", { name: "Sam Sender" });
    fireEvent.click(within(card).getByRole("button", { name: "Open Contact" }));
    expect(await screen.findByRole("article", { name: "Sam Sender" })).toBeTruthy();
  });

  it("opens the contact from the look-alike note's Open button", async () => {
    await app(async (fake) => {
      await fake.mail.syncContacts?.("a1");
      fake.deliver(FAKE_MAILBOX.email, "Clash Subject", "Mira Okafor");
    });
    fireEvent.click(await screen.findByRole("option", { name: /Clash Subject/ }));
    const note = await screen.findByRole("note");
    fireEvent.click(within(note).getByRole("button", { name: "Open Mira Okafor" }));
    expect(await screen.findByRole("article", { name: "Mira Okafor" })).toBeTruthy();
  });
});

describe("contacts links", () => {
  it("only builds safe links", () => {
    expect(safeWebsite("javascript:alert(1)")).toBeNull();
    expect(safeWebsite("data:text/html,x")).toBeNull();
    expect(safeWebsite("https://user:pw@example.test/")).toBeNull();
    expect(safeWebsite("http://example.test/a")).toBe("http://example.test/a");
    expect(safePhoto("data:image/svg+xml;base64,PHN2Zz4=")).toBeNull();
    expect(safePhoto("https://example.test/a.png")).toBeNull();
    expect(safePhoto("data:image/png;base64,iVBORw0KGgo=")).toBe(
      "data:image/png;base64,iVBORw0KGgo=",
    );
    const lines = addressLines({
      label: { kind: "home" },
      street: "1 Road & <Lane>",
      locality: "Town",
      region: "",
      code: "AB1",
      country: "",
    });
    const android = "Mozilla/5.0 (Linux; Android 14)";
    expect(mapsUrl(lines, android)).toBe("geo:0,0?q=1%20Road%20%26%20%3CLane%3E%2C%20AB1%20Town");
    expect(mapsProvider(android)).toBe("Hands the address to your maps app");
    expect(mapsProvider("Mozilla/5.0 (iPhone)")).toBe("Sends the address to Apple Maps");
  });
});
