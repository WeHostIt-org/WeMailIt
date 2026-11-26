// Contacts round two in the window: the editor and its checks, leaving with changes, a
// change made on the server meanwhile, Delete with Undo and Recently Deleted, Copy To My
// Contacts, and what is unavailable offline.

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { MESSAGES } from "./contactEdit.ts";
import { contactsClient, type ContactsClient } from "./contactsClient.ts";
import { ContactsView } from "./ContactsView.tsx";

async function signedIn() {
  const fake = new FakeServer({ start: "signedOut" });
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  const client = contactsClient(fake.mail);
  if (!client) throw new Error("the fake has contacts");
  await client.syncContacts("a1");
  return { fake, client };
}

type Props = Parameters<typeof ContactsView>[0];

function show(client: ContactsClient, over: Partial<Props> = {}) {
  return render(
    <ContactsView
      client={client}
      phone={false}
      canMail
      online
      onNewMessage={() => undefined}
      pollMs={5}
      searchDelayMs={0}
      {...over}
    />,
  );
}

const rowNames = () =>
  screen.queryAllByRole("option").map((r) => r.querySelector(".c-row-name")?.textContent);
const editorOf = () => screen.findByRole("region", { name: "Contact Editor" });

async function openCard(name: string) {
  fireEvent.click(await screen.findByText(name));
  return screen.findByRole("article", { name });
}

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

describe("Contacts round two", () => {
  it("checks a new contact, shows the summary, then saves it in Personal", async () => {
    const { client } = await signedIn();
    show(client);
    await screen.findByText("Mira Okafor");
    fireEvent.click(screen.getByRole("button", { name: "New Contact" }));
    const editor = await editorOf();
    expect(within(editor).getByRole("heading", { name: "New Contact" })).toBeTruthy();
    // Nothing at all: the name check. A broken address: its own message.
    fireEvent.click(within(editor).getByRole("button", { name: "Save Contact" }));
    expect(await within(editor).findByText(MESSAGES.name, { selector: "button" })).toBeTruthy();
    fireEvent.change(within(editor).getByLabelText("Email Address 1"), {
      target: { value: "nina@" },
    });
    fireEvent.click(within(editor).getByRole("button", { name: "Save Contact" }));
    const summary = editor.querySelector("[data-errsum]");
    expect(summary).toHaveTextContent("One thing to fix before saving");
    expect(summary).toHaveTextContent(MESSAGES.email);
    expect(within(editor).getByLabelText("Email Address 1")).toHaveAttribute(
      "aria-invalid",
      "true",
    );
    // The summary's link goes to the field.
    fireEvent.click(within(editor).getByRole("button", { name: MESSAGES.email }));
    expect(document.activeElement).toBe(within(editor).getByLabelText("Email Address 1"));
    fireEvent.change(within(editor).getByLabelText("Email Address 1"), {
      target: { value: "nina@park.example.test" },
    });
    fireEvent.change(within(editor).getByLabelText("First Name"), { target: { value: "Nina" } });
    fireEvent.change(within(editor).getByLabelText("Last Name"), { target: { value: "Park" } });
    expect(within(editor).getByLabelText("Save In")).toHaveValue("b1");
    fireEvent.click(within(editor).getByRole("button", { name: "Save Contact" }));
    expect(await screen.findByText("Saved to Personal on the mail server.")).toBeTruthy();
    const card = await screen.findByRole("article", { name: "Nina Park" });
    expect(within(card).getByText("nina@park.example.test")).toBeTruthy();
    await waitFor(() => {
      expect(rowNames()).toContain("Nina Park");
    });
  });

  it("asks before leaving changes, warns the browser, and saves with Ctrl+S", async () => {
    const { client } = await signedIn();
    show(client);
    const card = await openCard("Daniel Berg");
    fireEvent.click(within(card).getByRole("button", { name: "Edit" }));
    const editor = await editorOf();
    expect(within(editor).getByLabelText("First Name")).toHaveValue("Daniel");
    // No change yet: Cancel just closes.
    fireEvent.click(within(editor).getByRole("button", { name: "Cancel" }));
    await screen.findByRole("article", { name: "Daniel Berg" });
    fireEvent.click(
      within(screen.getByRole("article", { name: "Daniel Berg" })).getByRole("button", {
        name: "Edit",
      }),
    );
    const again = await editorOf();
    const title = within(again).getByLabelText("Job Title");
    fireEvent.change(title, { target: { value: "Engineer" } });
    // Closing the tab: the browser's own question.
    const leaving = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(leaving);
    expect(leaving.defaultPrevented).toBe(true);
    fireEvent.click(within(again).getByRole("button", { name: "Cancel" }));
    const ask = await screen.findByRole("alertdialog", { name: "Discard Your Changes?" });
    expect(ask).toHaveTextContent("Your changes to Daniel Berg are not saved yet.");
    fireEvent.click(within(ask).getByRole("button", { name: "Keep Editing" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    // Another contact asks too.
    fireEvent.click(screen.getByText("Mira Okafor"));
    const ask2 = await screen.findByRole("alertdialog", { name: "Discard Your Changes?" });
    fireEvent.click(within(ask2).getByRole("button", { name: "Keep Editing" }));
    fireEvent.keyDown(title, { key: "s", ctrlKey: true });
    expect(await screen.findByText("Saved to Personal on the mail server.")).toBeTruthy();
    const saved = await screen.findByRole("article", { name: "Daniel Berg" });
    expect(within(saved).getByText("Engineer")).toBeTruthy();
    const after = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(after);
    expect(after.defaultPrevented).toBe(false);
  });

  it("discards for another contact when asked", async () => {
    const { client } = await signedIn();
    show(client);
    const card = await openCard("Daniel Berg");
    fireEvent.click(within(card).getByRole("button", { name: "Edit" }));
    const editor = await editorOf();
    fireEvent.change(within(editor).getByLabelText("Job Title"), { target: { value: "X" } });
    fireEvent.click(screen.getByText("Mira Okafor"));
    const ask = await screen.findByRole("alertdialog", { name: "Discard Your Changes?" });
    fireEvent.click(within(ask).getByRole("button", { name: "Discard Changes" }));
    expect(await screen.findByRole("article", { name: "Mira Okafor" })).toBeTruthy();
    expect(screen.queryByRole("region", { name: "Contact Editor" })).toBeNull();
  });

  it("shows what changed on the server and applies your change to the new version", async () => {
    const { fake, client } = await signedIn();
    show(client);
    const card = await openCard("Mira Okafor");
    fireEvent.click(within(card).getByRole("button", { name: "Edit" }));
    const editor = await editorOf();
    fireEvent.change(within(editor).getByLabelText("Company"), {
      target: { value: "Okafor Studio" },
    });
    fake.contacts.changeOnServerNext = true;
    fireEvent.click(within(editor).getByRole("button", { name: "Save Contact" }));
    const dlg = await screen.findByRole("alertdialog", {
      name: "This Contact Changed On The Server",
    });
    const rowOf = (field: string) => within(dlg).getByRole("row", { name: new RegExp(field) });
    expect(rowOf("Company")).toHaveTextContent("Okafor Studio");
    expect(rowOf("Company")).toHaveTextContent("Okafor Design (unchanged)");
    expect(rowOf("Job Title")).toHaveTextContent("Founder (unchanged)");
    expect(rowOf("Job Title")).toHaveTextContent("Creative Director");
    expect(dlg).toHaveTextContent("touch different fields, so both can be kept");
    fireEvent.click(
      within(dlg).getByRole("button", { name: "Apply My Changes To The New Version" }),
    );
    expect(
      await screen.findByText("Your change (Company) was put on the newer version and saved."),
    ).toBeTruthy();
    const saved = await screen.findByRole("article", { name: "Mira Okafor" });
    expect(within(saved).getByText("Creative Director · Okafor Studio")).toBeTruthy();
    // The second request sent the newer version's revision and fields, with the server's
    // `merged` (your change on the newer version).
    const puts = fake.exchanges.filter((e) => e.method === "PUT");
    expect(puts).toHaveLength(2);
    const [first, second] = puts.map(
      (e) =>
        e.request as {
          revision: string;
          base: { title: string; company: string };
          fields: { title: string; company: string };
        },
    );
    expect(second?.revision).not.toBe(first?.revision);
    expect(first?.base.title).toBe("Founder");
    expect(second?.base.title).toBe("Creative Director");
    expect(second?.fields).toMatchObject({ title: "Creative Director", company: "Okafor Studio" });
  });

  it("puts your edit and a change made on the server together, entry by entry", async () => {
    const { fake, client } = await signedIn();
    show(client);
    const card = await openCard("Mira Okafor");
    fireEvent.click(within(card).getByRole("button", { name: "Edit" }));
    const editor = await editorOf();
    // You change the home address; a phone meanwhile adds a new address before the others.
    fireEvent.change(within(editor).getByLabelText("Email Address 2"), {
      target: { value: "mira@new-home.example.test" },
    });
    fake.contacts.serverEdit = (f) => ({
      ...f,
      emails: [{ label: { kind: "other" }, value: "mira@phone.example.test" }, ...f.emails],
    });
    fake.contacts.changeOnServerNext = true;
    fireEvent.click(within(editor).getByRole("button", { name: "Save Contact" }));
    const dlg = await screen.findByRole("alertdialog", {
      name: "This Contact Changed On The Server",
    });
    // Paired by value: the added entry shifts nothing, and nothing clashes.
    expect(within(dlg).getByRole("row", { name: /Email \(Home\)/ })).toHaveTextContent(
      "mira@new-home.example.test",
    );
    expect(within(dlg).getByRole("row", { name: /Email \(Other\)/ })).toHaveTextContent(
      "mira@phone.example.test",
    );
    expect(within(dlg).queryByRole("row", { name: /Email \(Work\)/ })).toBeNull();
    expect(dlg).toHaveTextContent("touch different fields, so both can be kept");
    fireEvent.click(
      within(dlg).getByRole("button", { name: "Apply My Changes To The New Version" }),
    );
    await screen.findByText("Your change (Home email) was put on the newer version and saved.");
    const saved = await screen.findByRole("article", { name: "Mira Okafor" });
    expect(within(saved).getByText("mira@phone.example.test")).toBeTruthy();
    expect(within(saved).getByText("mira@new-home.example.test")).toBeTruthy();
    expect(within(saved).getByText("mira@okafor.example.test")).toBeTruthy();
    expect(within(saved).queryByText("mira.okafor@home.example.test")).toBeNull();
  });

  it("goes back to the editor on Escape in the conflict question, edits kept", async () => {
    const { fake, client } = await signedIn();
    show(client);
    const card = await openCard("Mira Okafor");
    fireEvent.click(within(card).getByRole("button", { name: "Edit" }));
    const editor = await editorOf();
    fireEvent.change(within(editor).getByLabelText("Job Title"), { target: { value: "Owner" } });
    fake.contacts.changeOnServerNext = true;
    fireEvent.click(within(editor).getByRole("button", { name: "Save Contact" }));
    const dlg = await screen.findByRole("alertdialog", {
      name: "This Contact Changed On The Server",
    });
    fireEvent.keyDown(dlg, { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).toBeNull();
    // The editor is still there, with the change, and nothing was discarded.
    const still = await editorOf();
    expect(within(still).getByLabelText("Job Title")).toHaveValue("Owner");
    expect(
      screen.queryByText("Your changes were discarded. This is the version on the server now."),
    ).toBeNull();
    expect(fake.exchanges.filter((e) => e.method === "PUT")).toHaveLength(1);
  });

  it("shows a save that was not kept here as saved, and never offers it twice", async () => {
    const { fake, client } = await signedIn();
    show(client);
    await screen.findByText("Mira Okafor");
    fireEvent.click(screen.getByRole("button", { name: "New Contact" }));
    const editor = await editorOf();
    fireEvent.change(within(editor).getByLabelText("First Name"), { target: { value: "Nina" } });
    fireEvent.change(within(editor).getByLabelText("Last Name"), { target: { value: "Park" } });
    fake.contacts.notKeptNext = true;
    fireEvent.click(within(editor).getByRole("button", { name: "Save Contact" }));
    expect(
      await screen.findByText(
        "Saved to Personal on the mail server. It shows in the list after the next sync.",
      ),
    ).toBeTruthy();
    // The editor closed; the card is shown as written, without Edit or Save.
    expect(screen.queryByRole("region", { name: "Contact Editor" })).toBeNull();
    const card = await screen.findByRole("article", { name: "Nina Park" });
    expect(card).toHaveTextContent("Not Synced Yet");
    expect(card).toHaveTextContent("after the next sync");
    expect(within(card).queryByRole("button", { name: "Edit" })).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(
      fake.exchanges.filter((e) => e.method === "POST" && e.path.endsWith("/contacts")),
    ).toHaveLength(1);
    expect(rowNames()).not.toContain("Nina Park");
    // The next sync brings it into the list.
    fireEvent.click(screen.getByRole("button", { name: /^Sync/ }));
    await waitFor(() => {
      expect(rowNames()).toContain("Nina Park");
    });
  });

  it("removes one of two equal numbers, and keeps the other", async () => {
    const { fake, client } = await signedIn();
    fake.contacts.addContact(FAKE_MAILBOX.email, {
      formattedName: "Twin Phones",
      name: { family: "Phones", given: "Twin", additional: "", prefix: "", suffix: "" },
      phones: [
        { label: { kind: "mobile" }, text: "+44 7700 900555", dial: "+447700900555" },
        { label: { kind: "mobile" }, text: "+44 7700 900555", dial: "+447700900555" },
      ],
    });
    show(client);
    const card = await openCard("Twin Phones");
    expect(within(card).getAllByText("+44 7700 900555")).toHaveLength(2);
    fireEvent.click(within(card).getByRole("button", { name: "Edit" }));
    const editor = await editorOf();
    fireEvent.click(within(editor).getByRole("button", { name: "Remove Phone Number 2" }));
    fireEvent.click(within(editor).getByRole("button", { name: "Save Contact" }));
    await screen.findByText("Saved to Personal on the mail server.");
    const saved = await screen.findByRole("article", { name: "Twin Phones" });
    expect(within(saved).getAllByText("+44 7700 900555")).toHaveLength(1);
  });

  it("names each delete and restore outcome in its own words", async () => {
    const { fake, client } = await signedIn();
    show(client);
    const card = await openCard("Daniel Berg");
    fake.contacts.copyNotKept.add("c2");
    fireEvent.click(within(card).getByRole("button", { name: "More Contact Actions" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Delete Contact…" }));
    const dlg = await screen.findByRole("alertdialog", { name: "Delete Daniel Berg?" });
    fireEvent.click(within(dlg).getByRole("button", { name: "Delete Contact" }));
    expect(
      await screen.findByText(
        /1 contact was not deleted: WeMailIt could not keep a copy under Recently Deleted/,
      ),
    ).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    expect(rowNames()).toContain("Daniel Berg");
    // The mail server does not answer: maybe deleted, a copy kept, Undo offered. The card
    // is in fact still there, so Restore answers "exists" in its own words.
    fake.contacts.copyNotKept.clear();
    fake.contacts.noAnswerOnDelete.add("c2");
    fireEvent.click(
      within(await screen.findByRole("article", { name: "Daniel Berg" })).getByRole("button", {
        name: "More Contact Actions",
      }),
    );
    fireEvent.click(screen.getByRole("menuitem", { name: "Delete Contact…" }));
    fireEvent.click(
      within(await screen.findByRole("alertdialog")).getByRole("button", {
        name: "Delete Contact",
      }),
    );
    expect(
      await screen.findByText(
        /1 contact may not have been deleted: the mail server did not answer/,
      ),
    ).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(
      await screen.findByText(
        "1 contact was not restored: a contact is at the same place on the mail server again. The copy stays in Recently Deleted.",
      ),
    ).toBeTruthy();
    expect(screen.queryByText("Restored on the mail server.")).toBeNull();
    const restores = fake.exchanges.filter((e) => e.path === "/mail/contacts/deleted/restore");
    expect(restores.at(-1)?.response).toMatchObject({
      results: [{ outcome: "exists", contactId: null }],
    });
  });
  it("exports every contact All Contacts lists, not only the rows loaded", async () => {
    const { fake, client } = await signedIn();
    for (let i = 0; i < 205; i += 1)
      fake.contacts.addContact(FAKE_MAILBOX.email, { formattedName: `Person ${String(i)}` });
    const urls: string[] = [];
    URL.createObjectURL = () => {
      urls.push("blob:x");
      return "blob:x";
    };
    URL.revokeObjectURL = () => undefined;
    show(client);
    await screen.findByText("Mira Okafor");
    // 200 rows are loaded; the list holds 212.
    fireEvent.click(screen.getByRole("button", { name: "More List Actions" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Export As vCard File…" }));
    expect(await screen.findByText("212 contacts exported as contacts.vcf.")).toBeTruthy();
    const asked = fake.exchanges.filter((e) => e.path === "/mail/contacts/export");
    expect((asked[0]?.request as { ids: string[] }).ids).toHaveLength(212);
  });

  it("discards your changes for the server's version when asked", async () => {
    const { fake, client } = await signedIn();
    show(client);
    const card = await openCard("Mira Okafor");
    fireEvent.click(within(card).getByRole("button", { name: "Edit" }));
    const editor = await editorOf();
    fireEvent.change(within(editor).getByLabelText("Job Title"), { target: { value: "Owner" } });
    fake.contacts.changeOnServerNext = true;
    fireEvent.click(within(editor).getByRole("button", { name: "Save Contact" }));
    const dlg = await screen.findByRole("alertdialog", {
      name: "This Contact Changed On The Server",
    });
    expect(dlg).toHaveTextContent("Both changed the same field.");
    fireEvent.click(within(dlg).getByRole("button", { name: "Discard My Changes" }));
    expect(
      await screen.findByText(
        "Your changes were discarded. This is the version on the server now.",
      ),
    ).toBeTruthy();
    const shown = await screen.findByRole("article", { name: "Mira Okafor" });
    expect(within(shown).getByText("Creative Director · Okafor Design")).toBeTruthy();
  });

  it("deletes after asking, offers Undo, and keeps a copy under Recently Deleted", async () => {
    const { client } = await signedIn();
    show(client);
    const card = await openCard("Daniel Berg");
    fireEvent.click(within(card).getByRole("button", { name: "More Contact Actions" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Delete Contact…" }));
    const dlg = await screen.findByRole("alertdialog", { name: "Delete Daniel Berg?" });
    expect(dlg).toHaveTextContent("The mail server has no trash for contacts.");
    expect(dlg).toHaveTextContent(`Personal on the mail server of ${FAKE_MAILBOX.email}`);
    fireEvent.click(within(dlg).getByRole("button", { name: "Delete Contact" }));
    expect(
      await screen.findByText(
        "Daniel Berg deleted from Personal. A copy is kept in Recently Deleted for 30 days.",
      ),
    ).toBeTruthy();
    await waitFor(() => {
      expect(rowNames()).not.toContain("Daniel Berg");
    });
    const books = screen.getByRole("navigation", { name: "Address Books" });
    await waitFor(() => {
      expect(within(books).getByRole("button", { name: /Recently Deleted/ })).toHaveTextContent(
        "1",
      );
    });
    // Undo puts it back on the server.
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(await screen.findByText("Restored on the mail server.")).toBeTruthy();
    await waitFor(() => {
      expect(rowNames()).toContain("Daniel Berg");
    });

    // The Delete key, then Restore from Recently Deleted.
    const row = screen
      .getAllByRole("option")
      .find((r) => r.querySelector(".c-row-name")?.textContent === "Daniel Berg");
    if (!row) throw new Error("no row");
    fireEvent.click(row);
    fireEvent.keyDown(row, { key: "Delete" });
    fireEvent.click(
      within(await screen.findByRole("alertdialog")).getByRole("button", {
        name: "Delete Contact",
      }),
    );
    await screen.findByText(/A copy is kept in Recently Deleted/);
    fireEvent.click(within(books).getByRole("button", { name: /Recently Deleted/ }));
    const restore = await screen.findByRole("button", { name: "Restore Daniel Berg" });
    const deleted = screen.getByRole("list", { name: "Recently Deleted" });
    expect(deleted).toHaveTextContent("From Personal");
    // The name has its own span, which keeps the ellipsis of a long name (the row name
    // itself is a flex row since lists got their tag).
    expect(within(deleted).getByText("Daniel Berg")).toHaveClass("c-row-name-text");
    fireEvent.click(restore);
    expect(await screen.findByText("Restored on the mail server.")).toBeTruthy();
    expect(await screen.findByText("Nothing Deleted Lately")).toBeTruthy();
  });

  it("deletes several, but not when some are in a shared book", async () => {
    const { client } = await signedIn();
    show(client);
    await screen.findByText("Mira Okafor");
    const rowOf = (name: string) => {
      const r = screen
        .getAllByRole("option")
        .find((x) => x.querySelector(".c-row-name")?.textContent === name);
      if (!r) throw new Error(`no row ${name}`);
      return r;
    };
    fireEvent.click(rowOf("Daniel Berg"));
    fireEvent.click(rowOf("Zoë Müller"), { ctrlKey: true });
    const several = await screen.findByRole("article", { name: "2 Contacts Chosen" });
    fireEvent.click(rowOf("Ana Souza"), { ctrlKey: true });
    const three = await screen.findByRole("article", { name: "3 Contacts Chosen" });
    expect(several).toBeTruthy();
    expect(within(three).getByRole("button", { name: /Delete 3 Contacts/ })).toBeDisabled();
    expect(three).toHaveTextContent("only their owner can change");
    fireEvent.click(rowOf("Ana Souza"), { ctrlKey: true });
    const two = await screen.findByRole("article", { name: "2 Contacts Chosen" });
    fireEvent.click(within(two).getByRole("button", { name: "Delete 2 Contacts…" }));
    const dlg = await screen.findByRole("alertdialog", { name: "Delete 2 Contacts?" });
    fireEvent.click(within(dlg).getByRole("button", { name: "Delete 2 Contacts" }));
    expect(
      await screen.findByText(
        "2 contacts deleted. A copy is kept in Recently Deleted for 30 days.",
      ),
    ).toBeTruthy();
  });

  it("copies a read-only card to Personal, and has no Edit for it", async () => {
    const { client } = await signedIn();
    show(client);
    const card = await openCard("Ana Souza");
    expect(within(card).queryByRole("button", { name: "Edit" })).toBeNull();
    expect(card).toHaveTextContent("Read Only");
    fireEvent.click(within(card).getByRole("button", { name: "Copy To My Contacts" }));
    expect(await screen.findByText("Copied to Personal, where you can edit it.")).toBeTruthy();
    const copy = await screen.findByRole("article", { name: "Ana Souza" });
    expect(within(copy).getByRole("button", { name: "Edit" })).toBeEnabled();
  });

  it("explains why an old card cannot be changed", async () => {
    const { client } = await signedIn();
    show(client);
    const card = await openCard("Lena Hoffmann");
    expect(within(card).queryByRole("button", { name: "Edit" })).toBeNull();
    expect(card).toHaveTextContent("Read Only In WeMailIt");
    expect(card).toHaveTextContent("old vCard format (2.1)");
  });

  it("says why New Contact, Edit and Delete are unavailable offline", async () => {
    const { client } = await signedIn();
    show(client, { online: false });
    const card = await openCard("Mira Okafor");
    expect(screen.getByRole("button", { name: "New Contact" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "New Contact" })).toHaveAttribute(
      "title",
      "Needs A Connection",
    );
    const edit = within(card).getByRole("button", { name: "Edit" });
    expect(edit).toBeDisabled();
    expect(edit).toHaveAttribute("title", "Needs A Connection");
  });

  it("starts a new contact from a message, filled in", async () => {
    const { client } = await signedIn();
    const view = show(client);
    await screen.findByText("Mira Okafor");
    view.rerender(
      <ContactsView
        client={client}
        phone={false}
        canMail
        online
        onNewMessage={() => undefined}
        pollMs={5}
        searchDelayMs={0}
        create={{
          prefill: {
            given: "Sam",
            family: "Writer",
            email: "sam@writer.example.test",
            bookId: "b1",
          },
          n: 1,
        }}
      />,
    );
    const editor = await editorOf();
    expect(within(editor).getByLabelText("First Name")).toHaveValue("Sam");
    expect(within(editor).getByLabelText("Last Name")).toHaveValue("Writer");
    expect(within(editor).getByLabelText("Email Address 1")).toHaveValue("sam@writer.example.test");
  });
});
