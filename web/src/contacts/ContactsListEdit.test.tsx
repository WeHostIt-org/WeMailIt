// Contact lists, the changing half (design/mockups/contact-lists-and-merge.html, B1–B7):
// New List, Edit List with Add A Member, Save, Undo, the conflict and error notes, Delete
// List, Add To List…, the card's Lists section, Copy List To My Contacts, and the phone.

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { ApiError, type ContactWire, type ListSaveWire } from "../api/types.ts";
import { contactsClient, type ContactsClient } from "./contactsClient.ts";
import { ContactsView } from "./ContactsView.tsx";
import { countLine, limitProblem, typedAddress } from "./listEdit.ts";
import { ListCard } from "./ListCard.tsx";

async function signedIn() {
  const fake = new FakeServer({ start: "signedOut" });
  fake.contacts.withLists = true;
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  const client = contactsClient(fake.mail);
  if (!client) throw new Error("the fake has contacts");
  await client.syncContacts("a1");
  return { fake, client };
}

type Props = Parameters<typeof ContactsView>[0];

function show(client: ContactsClient, over: Partial<Props> = {}) {
  render(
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

const rowOf = (name: string) => {
  const row = screen
    .queryAllByRole("option")
    .find((r) => r.querySelector(".c-row-name-text")?.textContent === name);
  if (!row) throw new Error(`no row ${name}`);
  return row;
};

const editor = () => screen.getByRole("region", { name: "List Editor" });
const results = () => screen.getByRole("listbox", { name: "Members To Add" });
const memberNames = () =>
  within(within(editor()).getByRole("list", { name: "Members" }))
    .getAllByRole("listitem")
    .map((li) => li.querySelector(".c-member-name")?.textContent);

/** Types into Add A Member and waits for the results of that text. */
async function lookFor(text: string) {
  const box = within(editor()).getByRole("combobox", { name: "Add A Member" });
  fireEvent.change(box, { target: { value: text } });
  await within(editor()).findByRole("listbox", { name: "Members To Add" });
  await waitFor(() => {
    expect(within(editor()).queryByText(/^Looking In/)).toBeNull();
  });
  return box;
}

async function openDesignTeamEditor(client: ContactsClient, over: Partial<Props> = {}) {
  show(client, over);
  fireEvent.click(await screen.findByText("Design Team"));
  const card = await screen.findByRole("article", { name: "Design Team" });
  fireEvent.click(within(card).getByRole("button", { name: "Edit List" }));
  return editor();
}

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

describe("listEdit", () => {
  it("reads a typed address, alone or with a name", () => {
    expect(typedAddress("ada@example.org")).toEqual({ name: "", address: "ada@example.org" });
    expect(typedAddress("Ada Lovelace <ada@example.org>")).toEqual({
      name: "Ada Lovelace",
      address: "ada@example.org",
    });
    expect(typedAddress("ada")).toBeNull();
    expect(typedAddress("ada@example")).toBeNull();
  });

  it("says the limits and counts plainly", () => {
    expect(limitProblem(1000, 500)).toBeNull();
    expect(limitProblem(1002, 3)).toBe(
      "A list holds at most 1,000 members. Remove 2 members to save it.",
    );
    expect(limitProblem(600, 501)).toBe(
      "At most 500 members can be added in one save. Remove 1 member, save, then add the rest.",
    );
    expect(countLine([{ address: "a@b.c" }, { address: null }], 0)).toBe(
      "2 Members · 1 with an email address",
    );
  });
});

describe("Contact lists: changing them", () => {
  it("makes a new list from people found and a typed address, then shows it", async () => {
    const { client } = await signedIn();
    show(client);
    await screen.findByText("Design Team");
    fireEvent.click(screen.getByRole("button", { name: "New List" }));
    const ed = editor();
    expect(within(ed).getByRole("heading", { name: "New List" })).toBeTruthy();
    const name = within(ed).getByRole("textbox", { name: "List Name" });
    expect(name).toHaveFocus();
    fireEvent.change(name, { target: { value: "Neighbours" } });

    // Down into the results, Enter adds.
    const box = await lookFor("Daniel");
    await within(results()).findByText("Daniel Berg");
    fireEvent.keyDown(box, { key: "ArrowDown" });
    expect(box.getAttribute("aria-activedescendant")).toBeTruthy();
    fireEvent.keyDown(box, { key: "Enter" });
    expect(memberNames()).toEqual(["Daniel Berg"]);
    expect(box).toHaveFocus();
    expect(box).toHaveValue("");

    // A typed address: Add As A New Contact first, Address Only second (B3).
    await lookFor("guest@example.test");
    const opts = await within(results()).findAllByRole("option");
    expect(opts.map((o) => o.querySelector(".c-member-name")?.textContent)).toEqual([
      "Add guest@example.test As A New Contact",
      "Add As An Address Only",
    ]);
    fireEvent.click(opts[1] as HTMLElement);
    expect(memberNames()).toEqual(["Daniel Berg", "guest@example.test"]);
    expect(within(ed).getByText("2 Members · 2 with an email address")).toBeTruthy();

    fireEvent.click(within(ed).getByRole("button", { name: "Save List" }));
    const card = await screen.findByRole("article", { name: "Neighbours" });
    expect(within(card).getByText("List · 2 Members")).toBeTruthy();
    expect(
      (await screen.findAllByText("List “Neighbours” saved to Personal on the mail server."))
        .length,
    ).toBeGreaterThan(0);
  });

  it("asks for a name before saving, and saves only once however often Save is pressed", async () => {
    const { client } = await signedIn();
    let creates = 0;
    let release: () => void = () => undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const slow: ContactsClient = {
      ...client,
      createList: async (bookId, name, members): Promise<ListSaveWire> => {
        creates += 1;
        await gate;
        return client.createList(bookId, name, members);
      },
    };
    show(slow);
    await screen.findByText("Design Team");
    fireEvent.click(screen.getByRole("button", { name: "New List" }));
    const ed = editor();
    fireEvent.click(within(ed).getByRole("button", { name: "Save List" }));
    const name = within(ed).getByRole("textbox", { name: "List Name" });
    expect(within(ed).getByText("Give the list a name.")).toBeTruthy();
    expect(name).toHaveAttribute("aria-invalid", "true");
    expect(name).toHaveFocus();
    expect(creates).toBe(0);

    fireEvent.change(name, { target: { value: "Quiet" } });
    fireEvent.click(within(ed).getByRole("button", { name: "Save List" }));
    await waitFor(() => {
      expect(within(ed).getByRole("button", { name: "Saving…" })).toBeDisabled();
    });
    fireEvent.click(within(ed).getByRole("button", { name: "Saving…" }));
    fireEvent.keyDown(name, { key: "s", ctrlKey: true });
    expect(creates).toBe(1);
    release();
    expect(await screen.findByRole("article", { name: "Quiet" })).toBeTruthy();
    expect(creates).toBe(1);
  });

  it("greys people already in the list and lists, and adds a typed address as a new contact", async () => {
    const { client } = await signedIn();
    const made: string[] = [];
    const watched: ContactsClient = {
      ...client,
      createContact: (bookId, fields) => {
        made.push(fields.emails[0]?.value ?? "");
        return client.createContact(bookId, fields);
      },
    };
    const ed = await openDesignTeamEditor(watched);
    expect(within(ed).getByRole("heading", { name: "Edit List" })).toBeTruthy();
    expect(within(ed).getByRole("combobox", { name: "Add A Member" })).toHaveFocus();

    await lookFor("Mira");
    const mira = await within(results()).findByRole("option", { name: /Mira Okafor/ });
    expect(mira).toHaveAttribute("aria-disabled", "true");
    expect(mira).toHaveTextContent("Already in this list");
    fireEvent.click(mira);
    expect(memberNames()).not.toContain("Mira Okafor (2)");

    await lookFor("Book");
    const club = await within(results()).findByRole("option", { name: /Book Club/ });
    expect(club).toHaveAttribute("aria-disabled", "true");
    expect(club).toHaveTextContent("A list cannot be put inside a list");

    // Enter on a typed address that nobody has: Add As A New Contact (B3).
    const box = await lookFor("Zed Example <zed@new.example.test>");
    await within(results()).findByRole("option", { name: /As A New Contact/ });
    fireEvent.keyDown(box, { key: "Enter" });
    await waitFor(() => {
      expect(memberNames()).toContain("Zed Example");
    });
    expect(made).toEqual(["zed@new.example.test"]);

    // Escape closes the results, then empties the box.
    await lookFor("Dan");
    fireEvent.keyDown(box, { key: "Escape" });
    expect(screen.queryByRole("listbox", { name: "Members To Add" })).toBeNull();
    expect(box).toHaveValue("Dan");
    fireEvent.keyDown(box, { key: "Escape" });
    expect(box).toHaveValue("");
  });

  it("removes a member, moves the focus on, renames, saves with Undo, and Undo puts it back", async () => {
    const { client } = await signedIn();
    const ed = await openDesignTeamEditor(client);
    const remove = within(ed).getByRole("button", { name: "Remove Mira Okafor" });
    fireEvent.click(remove);
    expect(memberNames()).toEqual(["Daniel Berg", "studio@okafor.example.test"]);
    expect(within(ed).getByRole("button", { name: "Remove Daniel Berg" })).toHaveFocus();
    fireEvent.change(within(ed).getByRole("textbox", { name: "List Name" }), {
      target: { value: "Studio" },
    });
    fireEvent.click(within(ed).getByRole("button", { name: "Save List" }));
    const card = await screen.findByRole("article", { name: "Studio" });
    expect(within(card).getByText("List · 2 Members")).toBeTruthy();
    const note = screen.getByText("List “Studio” saved.").closest(".toast");
    if (!(note instanceof HTMLElement)) throw new Error("no note");
    fireEvent.click(within(note).getByRole("button", { name: "Undo" }));
    expect(await screen.findByText("Undone.")).toBeTruthy();
    expect(await screen.findByRole("article", { name: "Design Team" })).toBeTruthy();
  });

  it("asks before throwing away changes, and Cancel without changes just closes", async () => {
    const { client } = await signedIn();
    const ed = await openDesignTeamEditor(client);
    fireEvent.click(within(ed).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("region", { name: "List Editor" })).toBeNull();
    const card = await screen.findByRole("article", { name: "Design Team" });
    fireEvent.click(within(card).getByRole("button", { name: "Edit List" }));
    fireEvent.click(within(editor()).getByRole("button", { name: "Remove Daniel Berg" }));
    fireEvent.click(within(editor()).getByRole("button", { name: "Cancel" }));
    const ask = screen.getByRole("alertdialog", { name: "Discard Your Changes?" });
    expect(ask).toHaveTextContent("Your changes to Design Team are not saved yet.");
    fireEvent.click(within(ask).getByRole("button", { name: "Keep Editing" }));
    expect(memberNames()).not.toContain("Daniel Berg");
  });

  it("says when the list changed on the server, and applies the change to the new version", async () => {
    const { fake, client } = await signedIn();
    const ed = await openDesignTeamEditor(client);
    fireEvent.click(within(ed).getByRole("button", { name: "Remove Daniel Berg" }));
    fake.contacts.changeOnServerNext = true;
    fireEvent.click(within(ed).getByRole("button", { name: "Save List" }));
    const alert = await within(ed).findByRole("alert");
    expect(alert).toHaveTextContent("This List Changed On The Server");
    // Nothing is lost while the question is shown.
    expect(memberNames()).not.toContain("Daniel Berg");
    fireEvent.click(
      within(alert).getByRole("button", { name: "Apply My Changes To The New Version" }),
    );
    const card = await screen.findByRole("article", { name: "Design Team" });
    expect(within(card).getByText("List · 2 Members")).toBeTruthy();
  });

  it("keeps the changes and says what the server refused, and what failed", async () => {
    const { client } = await signedIn();
    let fail = true;
    const flaky: ContactsClient = {
      ...client,
      updateList: (id, change) =>
        fail
          ? Promise.reject(new ApiError("The mail server did not answer.", 502, "mail_unavailable"))
          : client.updateList(id, change),
    };
    const ed = await openDesignTeamEditor(flaky);
    // Zoë's card has no UID, so the server cannot name her in a list.
    await lookFor("Zoë");
    fireEvent.click(await within(results()).findByRole("option", { name: /Zoë Müller/ }));
    fireEvent.click(within(ed).getByRole("button", { name: "Save List" }));
    let alert = await within(ed).findByRole("alert");
    expect(alert).toHaveTextContent("The List Was Not Saved");
    expect(alert).toHaveTextContent("The mail server did not answer.");
    expect(memberNames()).toContain("Zoë Müller");
    fail = false;
    fireEvent.click(within(ed).getByRole("button", { name: "Save List" }));
    await waitFor(() => {
      alert = within(ed).getByRole("alert");
      expect(alert).toHaveTextContent("Member 1 to add: This contact cannot be put in this list.");
    });
    expect(within(ed).getByRole("button", { name: "Save List" })).not.toBeDisabled();
  });

  it("asks before the Delete key deletes a list, says its members stay, and marks it in Recently Deleted", async () => {
    const { client } = await signedIn();
    show(client);
    await screen.findByText("Book Club");
    fireEvent.click(rowOf("Book Club"));
    fireEvent.keyDown(rowOf("Book Club"), { key: "Delete" });
    const ask = screen.getByRole("alertdialog", { name: "Delete The List “Book Club”?" });
    expect(ask).toHaveTextContent("Its 2 members are not deleted");
    expect(ask).toHaveTextContent("A copy is kept for 30 days under Recently Deleted");
    expect(within(ask).getByRole("button", { name: "Cancel" })).toHaveFocus();
    fireEvent.click(within(ask).getByRole("button", { name: "Delete List" }));
    expect(
      await screen.findByText(
        "List “Book Club” deleted. Its members were not changed. A copy is kept in Recently Deleted for 30 days.",
      ),
    ).toBeTruthy();
    fireEvent.click(await screen.findByRole("button", { name: /Recently Deleted/ }));
    const deleted = await screen.findByRole("list", { name: "Recently Deleted" });
    const row = within(deleted).getByText("Book Club").closest("li");
    if (!row) throw new Error("no row");
    expect(row).toHaveTextContent("List");
  });

  it("adds a person to a list from the card's menu, shows the Lists section, and removes them again", async () => {
    const { client } = await signedIn();
    show(client);
    fireEvent.click(await screen.findByText("Daniel Berg"));
    const card = await screen.findByRole("article", { name: "Daniel Berg" });
    const lists = await within(card).findByRole("region", { name: "Lists" });
    expect(lists).toHaveTextContent("In Design Team.");
    fireEvent.click(within(card).getByRole("button", { name: "More Contact Actions" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Add To List…" }));
    const dlg = await screen.findByRole("dialog", { name: "Add To List" });
    const team = await within(dlg).findByRole("checkbox", { name: /Design Team/ });
    expect(team).toBeChecked();
    expect(team).toBeDisabled();
    const add = within(dlg).getByRole("button", { name: "Add To 0 Lists" });
    expect(add).toBeDisabled();
    fireEvent.click(within(dlg).getByRole("checkbox", { name: /Book Club/ }));
    fireEvent.click(within(dlg).getByRole("button", { name: "Add To 1 List" }));
    expect((await screen.findAllByText("1 contact added to Book Club.")).length).toBeGreaterThan(0);
    await waitFor(() => {
      expect(within(card).getByRole("region", { name: "Lists" })).toHaveTextContent(
        "In Book Club and Design Team.",
      );
    });
    fireEvent.click(
      within(card).getByRole("button", { name: "Remove Daniel Berg From Book Club" }),
    );
    expect(await screen.findByText("Removed from Book Club.")).toBeTruthy();
    await waitFor(() => {
      expect(within(card).getByRole("region", { name: "Lists" })).toHaveTextContent(
        "In Design Team.",
      );
    });
  });

  it("adds several chosen people to a list from the choose bar, with Undo", async () => {
    const { client } = await signedIn();
    show(client);
    await screen.findByText("Zoë Müller");
    fireEvent.click(rowOf("Daniel Berg"));
    fireEvent.click(rowOf("Example Accounting"), { ctrlKey: true });
    const bar = screen.getByRole("region", { name: "Chosen Contacts" });
    fireEvent.click(within(bar).getByRole("button", { name: "Add To List…" }));
    const dlg = await screen.findByRole("dialog", { name: "Add To List" });
    fireEvent.click(await within(dlg).findByRole("checkbox", { name: /Book Club/ }));
    fireEvent.click(within(dlg).getByRole("button", { name: "Add To 1 List" }));
    // (Said to screen readers too, so the text is there twice.)
    const said = await screen.findAllByText("2 contacts added to Book Club.");
    const note = said.map((s) => s.closest(".toast")).find((t) => t !== null);
    if (!(note instanceof HTMLElement)) throw new Error("no note");
    fireEvent.click(within(note).getByRole("button", { name: "Undo" }));
    expect(await screen.findByText("Undone.")).toBeTruthy();
  });

  it("starts a new list with the chosen people from Add To List", async () => {
    const { client } = await signedIn();
    show(client);
    await screen.findByText("Zoë Müller");
    fireEvent.click(rowOf("Daniel Berg"));
    fireEvent.click(rowOf("Mira Okafor"), { ctrlKey: true });
    fireEvent.click(
      within(screen.getByRole("region", { name: "Chosen Contacts" })).getByRole("button", {
        name: "Add To List…",
      }),
    );
    const dlg = await screen.findByRole("dialog", { name: "Add To List" });
    fireEvent.click(within(dlg).getByRole("button", { name: "New List With These 2…" }));
    expect(memberNames()).toEqual(["Daniel Berg", "Mira Okafor"]);
  });

  it("shows the phone's list editor full screen with Save in the top bar", async () => {
    const { client } = await signedIn();
    show(client, { phone: true });
    fireEvent.click(await screen.findByText("Design Team"));
    const card = await screen.findByRole("article", { name: "Design Team" });
    fireEvent.click(within(card).getByRole("button", { name: "Edit List" }));
    const page = screen.getByRole("dialog", { name: "Edit List" });
    expect(within(page).getByRole("button", { name: "Save" })).toBeTruthy();
    expect(within(page).getByRole("button", { name: "Delete List…" })).toBeTruthy();
  });
});

describe("ListCard of a read-only book", () => {
  const list: ContactWire = {
    summary: {
      id: "l9",
      bookId: "b2",
      name: "Shared Team",
      listedName: "Shared Team",
      letter: "S",
      email: null,
      company: "",
      list: true,
      members: 1,
      readOnly: true,
    } as ContactWire["summary"],
    bookName: "Team (Shared With You)",
    editable: false,
    notEditable: "read_only_book",
    list: {
      members: [{ contactId: null, name: "", address: "ana@team.example.test", key: null }],
      notFound: 0,
      nested: 0,
      more: 0,
    },
  };

  it("turns Edit List off with the reason and offers Copy List To My Contacts", () => {
    const copied: string[] = [];
    render(
      <ListCard
        contact={list}
        phone={false}
        canMail
        mailBusy={false}
        onMailList={() => undefined}
        onOpenMember={() => undefined}
        onCopy={() => undefined}
        actions={{
          sharedBook: true,
          blocked: null,
          onEdit: () => undefined,
          onDelete: () => undefined,
          onCopyToMine: () => {
            copied.push("l9");
          },
          copyBusy: false,
        }}
      />,
    );
    const card = screen.getByRole("article", { name: "Shared Team" });
    expect(within(card).getByText("Read Only")).toBeTruthy();
    const edit = within(card).getByRole("button", { name: "Edit List" });
    expect(edit).toHaveAttribute("aria-disabled", "true");
    expect(document.getElementById(edit.getAttribute("aria-describedby") ?? "")).toHaveTextContent(
      "Shared With You Read Only",
    );
    expect(within(card).getByRole("note")).toHaveTextContent(
      "This address book is shared with you read only, so its lists cannot be changed here.",
    );
    fireEvent.click(within(card).getByRole("button", { name: "More List Actions" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy List To My Contacts" }));
    expect(copied).toEqual(["l9"]);
    expect(screen.queryByRole("menuitem", { name: "Delete List…" })).toBeNull();
  });
});
