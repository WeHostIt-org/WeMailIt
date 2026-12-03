// Contacts round five in the window: Find Duplicates, Not The Same Person, the merge
// dialog and its steps, Copy Details Into, the card's Possible Duplicate line, and Undo
// (the note, and Undo Merge under Recently Deleted).

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { contactsClient, type ContactsClient } from "./contactsClient.ts";
import { ContactsView } from "./ContactsView.tsx";

async function signedIn() {
  const fake = new FakeServer({ start: "signedOut" });
  fake.contacts.withLists = true;
  fake.contacts.withDuplicates = true;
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

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

/** Opens Find Duplicates from the address books pane. */
async function openDuplicates() {
  const books = await screen.findByRole("navigation", { name: "Address Books" });
  fireEvent.click(await within(books).findByRole("button", { name: /Possible Duplicates/ }));
  return screen.findByRole("list", { name: "Possible Duplicates" });
}

const groupOf = (list: HTMLElement, why: RegExp) => {
  const group = within(list)
    .getAllByRole("listitem")
    .find((li) => li.classList.contains("c-dup-group") && why.test(li.textContent));
  if (!group) throw new Error(`no group ${String(why)}`);
  return group;
};

const toast = () => document.querySelector(".c-toast");

describe("Contacts round five: duplicates and merging", () => {
  it("finds likely and possible duplicates, and Not The Same Person hides a group", async () => {
    const { client } = await signedIn();
    show(client);
    const list = await openDuplicates();
    expect(screen.getByRole("heading", { name: "Possible Duplicates" })).toBeTruthy();
    const mira = groupOf(list, /Same email address/);
    expect(within(mira).getByText("Likely")).toBeTruthy();
    expect(within(mira).getByRole("button", { name: "Merge…" })).toBeTruthy();
    // Daniel's other card is in a read-only book: Copy Details Into instead of Merge.
    const daniel = groupOf(list, /Same name/);
    expect(within(daniel).getByText("Possible")).toBeTruthy();
    expect(within(daniel).queryByRole("button", { name: "Merge…" })).toBeNull();
    expect(
      within(daniel).getByRole("button", { name: "Copy Details Into Daniel Berg…" }),
    ).toBeTruthy();
    // Not The Same Person: gone from the page, back with Show Hidden.
    fireEvent.click(within(daniel).getByRole("button", { name: "Not The Same Person" }));
    await waitFor(() => {
      expect(screen.queryByText("Same name")).toBeNull();
    });
    fireEvent.click(await screen.findByRole("button", { name: /Show 1 Hidden/ }));
    const back = await screen.findByText("Not The Same Person", { selector: ".tag" });
    const hidden = back.closest("li");
    if (!hidden) throw new Error("no hidden group");
    fireEvent.click(within(hidden).getByRole("button", { name: "Show As Possible Duplicates" }));
    await waitFor(() => {
      expect(toast()).toHaveTextContent("Shown again as possible duplicates.");
    });
  });

  it("merges from Find Duplicates, says so with Undo, and Undo puts both back", async () => {
    const { client } = await signedIn();
    show(client);
    const list = await openDuplicates();
    fireEvent.click(
      within(groupOf(list, /Same email address/)).getByRole("button", { name: "Merge…" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Merge 2 Contacts" });
    // A real table: the fields as row headings, a Keep radio per contact.
    expect(within(dialog).getByRole("table")).toBeTruthy();
    expect(within(dialog).getAllByRole("radio", { name: /Keep This Contact/ })).toHaveLength(2);
    expect(within(dialog).getByRole("rowheader", { name: "Result" })).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "Merge Into One Contact" }));
    await waitFor(() => {
      expect(toast()).toHaveTextContent(
        "Merged into Mira Okafor. Mira Okafor is under Recently Deleted.",
      );
    });
    expect(screen.queryByRole("dialog")).toBeNull();
    const note = toast();
    if (!(note instanceof HTMLElement)) throw new Error("no note");
    fireEvent.click(within(note).getByRole("button", { name: "Undo" }));
    await waitFor(() => {
      expect(toast()).toHaveTextContent("The merge was undone");
    });
  });

  it("a step that did not finish: the steps, then Try The Last Step Again", async () => {
    const { fake, client } = await signedIn();
    show(client);
    const list = await openDuplicates();
    fake.contacts.mergeStopNext = true;
    fireEvent.click(
      within(groupOf(list, /Same email address/)).getByRole("button", { name: "Merge…" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Merge 2 Contacts" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Merge Into One Contact" }));
    const half = await screen.findByRole("dialog", {
      name: "Merged, But One Step Did Not Finish",
    });
    expect(within(half).getByText("Kept copies of every contact as they were")).toBeTruthy();
    expect(
      within(half).getByText(
        "Mira Okafor is still in your address book: the contacts service did not answer.",
      ),
    ).toBeTruthy();
    expect(within(half).getByRole("button", { name: "Undo The Merge" })).toBeTruthy();
    fireEvent.click(within(half).getByRole("button", { name: "Try The Last Step Again" }));
    await waitFor(() => {
      expect(toast()).toHaveTextContent("Merged into Mira Okafor.");
    });
  });

  it("a contact changed meanwhile: nothing merged, the dialog says so", async () => {
    const { fake, client } = await signedIn();
    show(client);
    const list = await openDuplicates();
    fireEvent.click(
      within(groupOf(list, /Same email address/)).getByRole("button", { name: "Merge…" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Merge 2 Contacts" });
    fake.contacts.changeOnServerNext = true;
    fireEvent.click(within(dialog).getByRole("button", { name: "Merge Into One Contact" }));
    const alert = await within(
      await screen.findByRole("dialog", { name: "Merge 2 Contacts" }),
    ).findByRole("alert");
    expect(alert).toHaveTextContent("Changed On The Server");
    expect(alert).toHaveTextContent("Nothing has been merged.");
    expect(toast()).toBeNull();
  });

  it("Copy Details Into changes only your own contact", async () => {
    const { client } = await signedIn();
    show(client);
    const list = await openDuplicates();
    fireEvent.click(
      within(groupOf(list, /Same name/)).getByRole("button", {
        name: "Copy Details Into Daniel Berg…",
      }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Copy Details Into Daniel Berg" });
    expect(within(dialog).queryByRole("radio", { name: /Keep This Contact/ })).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Copy Details" }));
    await waitFor(() => {
      expect(toast()).toHaveTextContent(
        "Details copied into Daniel Berg. The others were not changed.",
      );
    });
  });

  it("two read-only or cross-account contacts: These Contacts Cannot Be Merged", async () => {
    const { client } = await signedIn();
    show(client);
    // Choose both Daniels in the list and press Merge on the choose bar.
    const first = (await screen.findAllByText("Daniel Berg"))[0];
    if (!first) throw new Error("no Daniel");
    fireEvent.click(first);
    const rows = screen.getAllByRole("option").filter((r) => r.textContent.includes("Daniel Berg"));
    expect(rows.length).toBe(2);
    fireEvent.click(rows[1] as HTMLElement, { ctrlKey: true });
    const bar = await screen.findByRole("region", { name: "Chosen Contacts" });
    fireEvent.click(within(bar).getByRole("button", { name: "Merge…" }));
    const blocked = await screen.findByRole("alertdialog", {
      name: "These Contacts Cannot Be Merged",
    });
    expect(blocked).toHaveTextContent("shared with you read only");
    fireEvent.click(
      within(blocked).getByRole("button", { name: "Copy Details Into Daniel Berg…" }),
    );
    expect(
      await screen.findByRole("dialog", { name: "Copy Details Into Daniel Berg" }),
    ).toBeTruthy();
  });

  it("the card says Possible Duplicate, and Undo Merge waits under Recently Deleted", async () => {
    const { client } = await signedIn();
    show(client);
    const mira = (await screen.findAllByText("Mira Okafor"))[0];
    if (!mira) throw new Error("no Mira");
    fireEvent.click(mira);
    const card = await screen.findByRole("article", { name: "Mira Okafor" });
    const hint = await within(card).findByText(/Possible duplicate of Mira Okafor/);
    expect(hint).toHaveTextContent("(same email address)");
    fireEvent.click(within(card).getByRole("button", { name: "Merge…" }));
    const dialog = await screen.findByRole("dialog", { name: "Merge 2 Contacts" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Merge Into One Contact" }));
    await waitFor(() => {
      expect(toast()).toHaveTextContent("Merged into Mira Okafor.");
    });
    const books = screen.getByRole("navigation", { name: "Address Books" });
    fireEvent.click(within(books).getByRole("button", { name: /Recently Deleted/ }));
    const undo = await screen.findByRole("button", { name: "Undo Merge Of Mira Okafor" });
    expect(screen.getByText(/Merged away/)).toBeTruthy();
    fireEvent.click(undo);
    await waitFor(() => {
      expect(toast()).toHaveTextContent("The merge was undone");
    });
  });

  it("offline: Merge waits for a connection", async () => {
    const { client } = await signedIn();
    show(client, { online: false });
    const list = await openDuplicates();
    expect(
      within(groupOf(list, /Same email address/)).getByRole("button", { name: "Merge…" }),
    ).toBeDisabled();
    expect(screen.getByText("You Are Offline")).toBeTruthy();
  });
});
