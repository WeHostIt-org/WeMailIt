import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import { FAKE_MAILBOX, FAKE_REFUSED_PREFIX, FakeServer } from "../api/fake.ts";
import { ContactsNavContext } from "../contacts/contactsClient.ts";
import { senderLabel } from "../contacts/names.ts";
import { renderApp } from "../test/renderApp.tsx";
import { SenderLine } from "./SenderCard.tsx";

beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = () => undefined;
});

afterEach(() => {
  vi.restoreAllMocks();
});

/** A saved contact for the fake mailbox's "Test Sender" (sender@example.test). */
const SAM = {
  formattedName: "Sam Sender",
  emails: [{ label: { kind: "work" }, address: "sender@example.test" }],
};

/** Mailbox Login on a fake server whose contacts were synced, then the mail window. */
async function openMail(prepare: (fake: FakeServer) => void = () => undefined) {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  await fake.mail.syncAccount("a1");
  await fake.mail.syncContacts?.("a1");
  prepare(fake);
  await renderApp({ source: "server", clients: fake });
  await screen.findByRole("listbox", { name: "Conversations" });
  return fake;
}

const optionOf = (name: RegExp) => screen.findByRole("option", { name });

async function openNewMessage() {
  fireEvent.click(screen.getAllByRole("button", { name: "New Message" })[0] as HTMLElement);
  return screen.findByRole("region", { name: "New Message" });
}

function typeInto(field: HTMLElement, value: string) {
  fireEvent.change(field, { target: { value } });
}

describe("saved names and look-alikes in the message list", () => {
  it("shows saved names, and the real address with a warning for look-alikes", async () => {
    const fake = await openMail((f) => {
      f.contacts.addContact(FAKE_MAILBOX.email, SAM);
      f.deliver(FAKE_MAILBOX.email, "Clash Subject", "mira  OKAFOR");
      f.deliver(FAKE_MAILBOX.email, "Address Subject", "support@example.com");
      f.deliver(FAKE_MAILBOX.email, "Mixed Subject", "Pаypal Support");
      f.deliver(FAKE_MAILBOX.email, "Plain Subject", "Pat Plain");
    });
    const clash = await optionOf(/Clash Subject/);
    await waitFor(() => {
      expect(clash.getAttribute("aria-label")).toMatch(
        /^Warning, Uses the name of your contact Mira Okafor, from an address not saved for them\., new\.sender@example\.test, Clash Subject/,
      );
    });
    expect(within(clash).getByText("new.sender@example.test")).toBeInTheDocument();
    expect(within(clash).queryByText(/okafor/i)).toBeNull();
    const address = await optionOf(/Address Subject/);
    expect(address.getAttribute("aria-label")).toMatch(
      /^Warning, The sender’s name looks like a different address\., new\.sender@example\.test/,
    );
    expect(within(address).queryByText("support@example.com")).toBeNull();
    const mixed = await optionOf(/Mixed Subject/);
    expect(mixed.getAttribute("aria-label")).toMatch(/^Warning, The sender’s name mixes letters/);
    const plain = await optionOf(/Plain Subject/);
    expect(plain.getAttribute("aria-label")).toMatch(/^Pat Plain, Plain Subject/);
    // The saved name replaces the name the sender gives.
    await waitFor(() => {
      expect(screen.getAllByRole("option", { name: /^Sam Sender/ }).length).toBeGreaterThan(0);
    });
    expect(screen.queryAllByRole("option", { name: /^Test Sender/ })).toHaveLength(0);
    // The check is a read the window makes by itself, and asks about each sender once.
    const checks = fake.exchanges.filter((e) => e.path === "/mail/contacts/senders");
    expect(checks.length).toBeGreaterThan(0);
    expect(checks.every((e) => e.byItself && e.status === 200)).toBe(true);
    const asked = checks.flatMap(
      (e) => (e.request as { senders: { address: string; name?: string }[] }).senders,
    );
    const keys = asked.map((s) => `${s.address.toLowerCase()}|${s.name ?? ""}`);
    expect(new Set(keys).size).toBe(keys.length);
  });

  it("explains the warning in the reading pane, with name and address together", async () => {
    await openMail((f) => {
      f.deliver(FAKE_MAILBOX.email, "Clash Subject", "Mira Okafor");
    });
    fireEvent.click(await optionOf(/Clash Subject/));
    const note = await screen.findByRole("note");
    expect(note).toHaveTextContent("Not The Address Saved For Mira Okafor");
    expect(note).toHaveTextContent("This message gives the name Mira Okafor");
    expect(note).toHaveTextContent("new.sender@example.test");
    expect(note).toHaveTextContent("mira@okafor.example.test");
    const sender = screen.getByRole("button", { name: "Mira Okafor" });
    expect(sender).toHaveAttribute("aria-haspopup", "dialog");
    // The name never stands without the address.
    expect(sender.parentElement).toHaveTextContent("Mira Okafor <new.sender@example.test>");
    expect(within(note).getByRole("button", { name: "Open Mira Okafor" })).toBeInTheDocument();
  });

  it("checks names when the contacts cannot be read", async () => {
    const fake = new FakeServer({ start: "signedOut" });
    await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
    await fake.mail.syncAccount("a1");
    fake.contacts.forbidden = true;
    fake.deliver(FAKE_MAILBOX.email, "Address Subject", "support@example.com");
    await renderApp({ source: "server", clients: fake });
    const row = await optionOf(/Address Subject/);
    expect(row.getAttribute("aria-label")).toMatch(/^Warning, The sender’s name looks like/);
  });
});

describe("the sender card", () => {
  it("shows the saved contact, starts a new message and copies the address", async () => {
    const writeText = vi.fn(() => Promise.resolve());
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    await openMail((f) => f.contacts.addContact(FAKE_MAILBOX.email, SAM));
    fireEvent.click(
      (await screen.findAllByRole("option", { name: /^Sam Sender/ }))[0] as HTMLElement,
    );
    // One per open message from Sam.
    const sender = (await screen.findAllByRole("button", { name: "Sam Sender" }))[0] as HTMLElement;
    const lines = Array.from(document.querySelectorAll(".sender-line"));
    expect(lines.length).toBeGreaterThan(0);
    for (const line of lines) {
      expect(line.querySelector(".addr")?.textContent).toBe(" <sender@example.test>");
      expect(line).toHaveTextContent("In Contacts");
      expect(line.querySelector(".gives")?.textContent).toBe(
        "Calls themselves “Test Sender” in this message",
      );
    }
    expect(sender).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(sender);
    expect(sender).toHaveAttribute("aria-expanded", "true");
    const card = screen.getByRole("dialog", { name: "Sam Sender" });
    expect(card).toHaveTextContent("sender@example.test");
    expect(card).toHaveTextContent("In Personal");
    expect(within(card).getByRole("button", { name: "New Message" })).toHaveFocus();
    // Saved already: no Add To Contacts. Open Contact goes to the Contacts window.
    expect(within(card).queryByRole("button", { name: /Add To Contacts/ })).toBeNull();
    expect(within(card).getByRole("button", { name: "Open Contact" })).toBeInTheDocument();
    fireEvent.click(within(card).getByRole("button", { name: "Copy Address" }));
    expect(writeText).toHaveBeenCalledWith("sender@example.test");
    await waitFor(() => {
      expect(card).toHaveTextContent("Address copied.");
    });
    fireEvent.keyDown(card, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Sam Sender" })).toBeNull();
    expect(sender).toHaveFocus();
    fireEvent.click(sender);
    fireEvent.click(
      within(screen.getByRole("dialog", { name: "Sam Sender" })).getByRole("button", {
        name: "New Message",
      }),
    );
    const composer = await screen.findByRole("region", { name: "New Message" });
    expect(within(composer).getByText("Sam Sender")).toBeInTheDocument();
    expect(within(composer).getByText("sender@example.test")).toBeInTheDocument();
  });

  it("adds a sender to Personal, and the message list shows the saved name", async () => {
    const fake = await openMail();
    fireEvent.click(
      (await screen.findAllByRole("option", { name: /^Test Sender/ }))[0] as HTMLElement,
    );
    const sender = (
      await screen.findAllByRole("button", { name: "Test Sender" })
    )[0] as HTMLElement;
    fireEvent.click(sender);
    const card = screen.getByRole("dialog", { name: "Test Sender" });
    fireEvent.click(within(card).getByRole("button", { name: "Add To Contacts" }));
    const dlg = await screen.findByRole("dialog", { name: "Add To Contacts" });
    const name = within(dlg).getByLabelText("Name");
    expect(name).toHaveValue("Test Sender");
    expect(dlg).toHaveTextContent("sender@example.test");
    expect(within(dlg).getByLabelText("Save In")).toHaveValue("b1");
    // Only your own books are offered.
    expect(within(dlg).queryByRole("option", { name: /Shared With You/ })).toBeNull();
    fireEvent.change(name, { target: { value: "Sam Sender" } });
    fireEvent.click(within(dlg).getByRole("button", { name: "Add Contact" }));
    expect(
      await screen.findByText(
        "Sam Sender added to Personal. The message list now shows the saved name.",
      ),
    ).toBeInTheDocument();
    const created = fake.exchanges.find(
      (e) => e.method === "POST" && e.path === "/mail/address-books/b1/contacts",
    );
    expect(created?.request).toMatchObject({
      fields: {
        given: "Sam",
        family: "Sender",
        emails: [{ label: { kind: "other" }, value: "sender@example.test" }],
      },
    });
    await waitFor(() => {
      expect(screen.getAllByRole("option", { name: /^Sam Sender/ }).length).toBeGreaterThan(0);
    });
  });

  it("says when an added sender was saved on the mail server but not kept here yet", async () => {
    const fake = await openMail();
    fake.contacts.notKeptNext = true;
    fireEvent.click(
      (await screen.findAllByRole("option", { name: /^Test Sender/ }))[0] as HTMLElement,
    );
    fireEvent.click(
      (await screen.findAllByRole("button", { name: "Test Sender" }))[0] as HTMLElement,
    );
    fireEvent.click(
      within(screen.getByRole("dialog", { name: "Test Sender" })).getByRole("button", {
        name: "Add To Contacts",
      }),
    );
    const dlg = await screen.findByRole("dialog", { name: "Add To Contacts" });
    // The account the message came to, said beside Save In.
    expect(dlg).toHaveTextContent("The address book of the account this message came to.");
    fireEvent.click(within(dlg).getByRole("button", { name: "Add Contact" }));
    expect(
      await screen.findByText(
        "Test Sender added to Personal on the mail server. The message list shows the saved name after the next sync.",
      ),
    ).toBeInTheDocument();
    // Not a failure: the dialog closed and nothing invites a second save.
    expect(screen.queryByRole("dialog", { name: "Add To Contacts" })).toBeNull();
    expect(
      fake.exchanges.filter((e) => e.method === "POST" && e.path.endsWith("/contacts")),
    ).toHaveLength(1);
  });

  it("opens the full editor from Add To Contacts with Edit More Details…", async () => {
    await openMail();
    fireEvent.click(
      (await screen.findAllByRole("option", { name: /^Test Sender/ }))[0] as HTMLElement,
    );
    fireEvent.click(
      (await screen.findAllByRole("button", { name: "Test Sender" }))[0] as HTMLElement,
    );
    fireEvent.click(
      within(screen.getByRole("dialog", { name: "Test Sender" })).getByRole("button", {
        name: "Add To Contacts",
      }),
    );
    const dlg = await screen.findByRole("dialog", { name: "Add To Contacts" });
    fireEvent.click(within(dlg).getByRole("button", { name: "Edit More Details…" }));
    const editor = await screen.findByRole("region", { name: "Contact Editor" });
    expect(within(editor).getByLabelText("First Name")).toHaveValue("Test");
    expect(within(editor).getByLabelText("Last Name")).toHaveValue("Sender");
    expect(within(editor).getByLabelText("Email Address 1")).toHaveValue("sender@example.test");
  });

  it("asks before Settings or signing out would drop a contact being edited", async () => {
    const fake = await openMail();
    fireEvent.click(
      (await screen.findAllByRole("option", { name: /^Test Sender/ }))[0] as HTMLElement,
    );
    fireEvent.click(
      (await screen.findAllByRole("button", { name: "Test Sender" }))[0] as HTMLElement,
    );
    fireEvent.click(
      within(screen.getByRole("dialog", { name: "Test Sender" })).getByRole("button", {
        name: "Add To Contacts",
      }),
    );
    fireEvent.click(
      within(await screen.findByRole("dialog", { name: "Add To Contacts" })).getByRole("button", {
        name: "Edit More Details…",
      }),
    );
    const editor = await screen.findByRole("region", { name: "Contact Editor" });
    fireEvent.change(within(editor).getByLabelText("Job Title"), { target: { value: "Writer" } });
    // Mail keeps the window (and the draft) in the page: no question.
    const rail = screen.getByRole("navigation", { name: "Modules" });
    fireEvent.click(within(rail).getByRole("button", { name: "Mail" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    fireEvent.click(within(rail).getByRole("button", { name: "Contacts" }));
    expect(
      within(await screen.findByRole("region", { name: "Contact Editor" })).getByLabelText(
        "Job Title",
      ),
    ).toHaveValue("Writer");
    // Settings closes the window: it asks first, and Keep Editing keeps everything.
    fireEvent.click(within(rail).getByRole("button", { name: "Settings" }));
    const ask = await screen.findByRole("alertdialog", { name: "Discard Your Changes?" });
    fireEvent.click(within(ask).getByRole("button", { name: "Keep Editing" }));
    expect(
      within(screen.getByRole("region", { name: "Contact Editor" })).getByLabelText("Job Title"),
    ).toHaveValue("Writer");
    // Signing out asks too, and is not shown as a failure.
    fireEvent.click(screen.getByRole("button", { name: /^Account:/ }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Sign Out" }));
    const ask2 = await screen.findByRole("alertdialog", { name: "Discard Your Changes?" });
    expect(screen.queryByText("Could not sign out. Try again.")).toBeNull();
    fireEvent.click(within(ask2).getByRole("button", { name: "Keep Editing" }));
    expect(screen.getByRole("region", { name: "Contact Editor" })).toBeInTheDocument();
    expect(fake.exchanges.some((e) => e.path.includes("logout"))).toBe(false);
    // Discard Changes: on to Settings, the draft gone.
    fireEvent.click(within(rail).getByRole("button", { name: "Settings" }));
    fireEvent.click(
      within(await screen.findByRole("alertdialog", { name: "Discard Your Changes?" })).getByRole(
        "button",
        { name: "Discard Changes" },
      ),
    );
    expect(await screen.findByRole("button", { name: "Back To Mail" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Contact Editor" })).toBeNull();
  });

  it("offers Open Contact for a saved address when the Contacts window is there", () => {
    const openContact = vi.fn();
    const facts = { saved: { name: "Sam Sender", contactId: "c100", bookName: "Personal" } };
    const props = {
      address: "sender@example.test",
      given: "Test Sender",
      facts,
      label: senderLabel("sender@example.test", "Test Sender", facts),
    };
    const { unmount } = render(
      <ContactsNavContext value={{ openContact }}>
        <SenderLine {...props} />
      </ContactsNavContext>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Sam Sender" }));
    const card = screen.getByRole("dialog", { name: "Sam Sender" });
    // No composer here: Open Contact takes the focus.
    expect(within(card).queryByRole("button", { name: "New Message" })).toBeNull();
    const open = within(card).getByRole("button", { name: "Open Contact" });
    expect(open).toHaveFocus();
    fireEvent.click(open);
    expect(openContact).toHaveBeenCalledWith("c100");
    expect(screen.queryByRole("dialog")).toBeNull();
    unmount();
    // A sender who is not saved: no Open Contact.
    render(
      <ContactsNavContext value={{ openContact }}>
        <SenderLine
          address="new@example.test"
          given="New Person"
          facts={null}
          label={senderLabel("new@example.test", "New Person", null)}
        />
      </ContactsNavContext>,
    );
    fireEvent.click(screen.getByRole("button", { name: "New Person" }));
    const other = screen.getByRole("dialog", { name: "New Person" });
    expect(other).toHaveTextContent(
      "Not in your contacts. “New Person” is the name the sender gives.",
    );
    expect(within(other).queryByRole("button", { name: "Open Contact" })).toBeNull();
  });
});

describe("the sender card's name and address", () => {
  it("titles a warned card with the address, isolates the name, and closes when tabbed out of", () => {
    const given = "support@example.com";
    render(
      <>
        <SenderLine
          address="new.sender@example.test"
          given={given}
          facts={null}
          label={senderLabel("new.sender@example.test", given, null)}
        />
        <button type="button">Elsewhere</button>
      </>,
    );
    // The line shows the name given, with the warning mark and the real address beside it.
    const button = screen.getByRole("button", { name: "support@example.com" });
    expect(button.querySelector(".warn-i")).not.toBeNull();
    expect(document.querySelector(".sender-line .addr")?.textContent).toBe(
      " <new.sender@example.test>",
    );
    expect(button.querySelector("bdi")).not.toBeNull();
    expect(button).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(button);
    expect(button).toHaveAttribute("aria-expanded", "true");
    // The title is the address, never the name the sender gives.
    const card = screen.getByRole("dialog", { name: "new.sender@example.test" });
    expect(button).toHaveAttribute("aria-controls", card.id);
    fireEvent.blur(within(card).getByRole("button", { name: "Copy Address" }), {
      relatedTarget: screen.getByRole("button", { name: "Elsewhere" }),
    });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(button).toHaveAttribute("aria-expanded", "false");
  });

  it("says when the saved name comes from a shared address book", () => {
    const facts = {
      saved: { name: "Ana Souza", contactId: "c6", bookName: "Team", readOnly: true },
    };
    render(
      <SenderLine
        address="ana@team.example.test"
        given="Ana"
        facts={facts}
        label={senderLabel("ana@team.example.test", "Ana", facts)}
      />,
    );
    const line = document.querySelector(".sender-line");
    expect(line).toHaveTextContent("From A Shared Address Book");
    fireEvent.click(screen.getByRole("button", { name: "Ana Souza" }));
    const card = screen.getByRole("dialog", { name: "Ana Souza" });
    expect(card).toHaveTextContent("In TeamFrom A Shared Address Book");
  });

  it("cleans hidden characters out of a name before showing it", () => {
    const given = "Pat\u200b Plain\u202e";
    render(
      <SenderLine
        address="pat@example.test"
        given={given}
        facts={null}
        label={senderLabel("pat@example.test", given, null)}
      />,
    );
    expect(screen.getByRole("button", { name: "Pat Plain" })).toBeInTheDocument();
  });
});

describe("the contact sidebar", () => {
  it("uses the same name as the sender card, always shows the address, and writes to them", async () => {
    await openMail((f) => f.contacts.addContact(FAKE_MAILBOX.email, SAM));
    fireEvent.click(
      (await screen.findAllByRole("option", { name: /^Sam Sender/ }))[0] as HTMLElement,
    );
    const side = screen.getByRole("complementary", { name: "Contact and Agenda" });
    await waitFor(() => {
      expect(side.querySelector(".cname")).toHaveTextContent("Sam Sender");
    });
    expect(side.querySelector(".caddr")).toHaveTextContent("sender@example.test");
    expect(within(side).getByText("In Contacts")).toBeInTheDocument();
    fireEvent.click(within(side).getByRole("button", { name: "New Message To Sam" }));
    const composer = await screen.findByRole("region", { name: "New Message" });
    expect(within(composer).getByText("Sam Sender")).toBeInTheDocument();
    expect(within(composer).getByText("sender@example.test")).toBeInTheDocument();
  });
});

describe("address completion in To, Cc and Bcc", () => {
  it("is a combobox grouped into Contacts, worked with the keyboard", async () => {
    const fake = await openMail();
    const composer = await openNewMessage();
    const to = within(composer).getByRole("combobox", { name: "To" });
    expect(to).toHaveAttribute("aria-expanded", "false");
    typeInto(to, "mi");
    const list = await within(composer).findByRole("listbox", { name: "Suggested Recipients" });
    expect(to).toHaveAttribute("aria-expanded", "true");
    expect(to).toHaveAttribute("aria-controls", list.id);
    const group = within(list).getByRole("group", { name: "Contacts" });
    const options = within(group).getAllByRole("option");
    // Each address of a contact is its own suggestion, with its label and book.
    expect(options).toHaveLength(2);
    expect(options[0]).toHaveTextContent("Mira Okafor");
    expect(options[0]).toHaveTextContent("mira@okafor.example.test (Work)");
    expect(options[0]).toHaveTextContent("Personal");
    expect(to).toHaveAttribute("aria-activedescendant", options[0]?.id);
    expect(options[0]).toHaveAttribute("aria-selected", "true");
    fireEvent.keyDown(to, { key: "ArrowDown" });
    expect(to).toHaveAttribute("aria-activedescendant", options[1]?.id);
    fireEvent.keyDown(to, { key: "ArrowDown" });
    expect(to).toHaveAttribute("aria-activedescendant", options[0]?.id);
    fireEvent.keyDown(to, { key: "ArrowUp" });
    expect(to).toHaveAttribute("aria-activedescendant", options[1]?.id);
    fireEvent.keyDown(to, { key: "Enter" });
    expect(within(composer).getByText("Mira Okafor")).toBeInTheDocument();
    expect(within(composer).getByText("mira.okafor@home.example.test")).toBeInTheDocument();
    expect(composer).toHaveTextContent("Mira Okafor, mira.okafor@home.example.test, added.");
    expect(to).toHaveValue("");
    expect(to).toHaveAttribute("aria-expanded", "false");

    // Escape closes the list; typing opens it again.
    typeInto(to, "da");
    await within(composer).findByRole("listbox", { name: "Suggested Recipients" });
    fireEvent.keyDown(to, { key: "Escape" });
    expect(within(composer).queryByRole("listbox", { name: "Suggested Recipients" })).toBeNull();
    expect(to).toHaveAttribute("aria-expanded", "false");
    typeInto(to, "dan");
    await within(composer).findByRole("listbox", { name: "Suggested Recipients" });
    // Tab adds the highlighted one.
    fireEvent.keyDown(to, { key: "Tab" });
    expect(within(composer).getByText("Daniel Berg")).toBeInTheDocument();

    // Someone already on the message is not suggested again.
    // ("mira.okafor" is the words "mira" and "okafor": Mira's work address is left.)
    typeInto(to, "mira.okafor");
    await waitFor(() => {
      const shown = within(composer)
        .queryAllByRole("option")
        .map((o) => o.textContent);
      expect(shown.some((t) => t.includes("mira@okafor.example.test"))).toBe(true);
      expect(shown.some((t) => t.includes("mira.okafor@home.example.test"))).toBe(false);
    });
    // Words go to the server in the body, never in the address.
    const asked = fake.exchanges.filter((e) => e.path === "/mail/contacts/complete");
    expect(asked.length).toBeGreaterThan(0);
    expect(asked.every((e) => e.method === "POST" && !e.path.includes("?"))).toBe(true);
  });

  it("suggests Recently Written To (only addresses sent to) and forgets one with Shift+Delete", async () => {
    const fake = await openMail();
    await fake.mail.send("a1", {
      idempotencyKey: "recent-1",
      to: [
        { name: "Sam Writer", address: "sam@writer.example.test" },
        { address: `${FAKE_REFUSED_PREFIX}-sam@writer.example.test` },
      ],
      cc: [],
      bcc: [],
      subject: "Hi",
      text: "Hi",
      attachments: [],
    });
    expect(fake.contacts.recentOf(FAKE_MAILBOX.email).map((r) => r.address)).toEqual([
      "sam@writer.example.test",
    ]);
    const composer = await openNewMessage();
    const to = within(composer).getByRole("combobox", { name: "To" });
    // A refused address was never sent to, and the sender of a message is not suggested.
    typeInto(to, FAKE_REFUSED_PREFIX);
    await waitFor(() => {
      expect(composer).toHaveTextContent(
        `No contact or recent address starts with “${FAKE_REFUSED_PREFIX}”`,
      );
    });
    typeInto(to, "sam");
    const list = await within(composer).findByRole("listbox", { name: "Suggested Recipients" });
    const recent = within(list).getByRole("group", { name: "Recently Written To" });
    expect(within(list).queryByRole("group", { name: "Contacts" })).toBeNull();
    const option = within(recent).getByRole("option");
    expect(option).toHaveTextContent("Sam Writer");
    expect(option).toHaveTextContent("sam@writer.example.test");
    expect(composer).toHaveTextContent("Shift+Delete Forget A Recent Address");
    await act(async () => {
      fireEvent.keyDown(to, { key: "Delete", shiftKey: true });
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(composer).toHaveTextContent("Sam Writer forgotten. It is no longer suggested.");
    });
    expect(within(composer).queryByRole("listbox", { name: "Suggested Recipients" })).toBeNull();
    expect(fake.contacts.recentOf(FAKE_MAILBOX.email)).toEqual([]);
    // Shift+Delete on a contact changes nothing.
    typeInto(to, "mira");
    await within(composer).findByRole("listbox", { name: "Suggested Recipients" });
    const before = fake.exchanges.length;
    fireEvent.keyDown(to, { key: "Delete", shiftKey: true });
    expect(fake.exchanges.slice(before).some((e) => e.path.includes("forget"))).toBe(false);
  });
});
