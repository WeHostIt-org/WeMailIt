// Contacts round three in the window: lists among the contacts, Show, the list's card
// (read-only, its members), New Message To List and lists among several chosen.

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, describe, expect, it } from "vitest";

import { FAKE_MAILBOX, FakeServer } from "../api/fake.ts";
import { ApiError } from "../api/types.ts";
import type { Recipient } from "./ContactCard.tsx";
import { contactsClient, type ContactsClient } from "./contactsClient.ts";
import { ContactsView } from "./ContactsView.tsx";

async function signedIn(withLists = true) {
  const fake = new FakeServer({ start: "signedOut" });
  fake.contacts.withLists = withLists;
  await fake.auth.login("mailbox", FAKE_MAILBOX.email, FAKE_MAILBOX.password);
  const client = contactsClient(fake.mail);
  if (!client) throw new Error("the fake has contacts");
  await client.syncContacts("a1");
  return { fake, client };
}

type Props = Parameters<typeof ContactsView>[0];

function show(client: ContactsClient, over: Partial<Props> = {}) {
  const sent: Recipient[][] = [];
  render(
    <ContactsView
      client={client}
      phone={false}
      canMail
      online
      onNewMessage={(to) => {
        sent.push(to);
      }}
      pollMs={5}
      searchDelayMs={0}
      {...over}
    />,
  );
  return { sent };
}

// The rows by their role attribute: a role query computes every element's accessibility,
// which over the 500-row list below takes most of a second per call.
const rows = () => Array.from(document.querySelectorAll('[role="option"]'));
const nameOf = (r: Element) =>
  r.querySelector(".c-row-name-text")?.textContent ?? r.querySelector(".c-row-name")?.textContent;
const rowNames = () => rows().map(nameOf);
const rowOf = (name: string) => {
  const row = rows().find((r) => nameOf(r) === name);
  if (!row) throw new Error(`no row ${name}`);
  return row;
};

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

describe("Contacts round three: lists", () => {
  it("shows lists among the contacts with a List tag and their size, and Show picks them", async () => {
    const { client } = await signedIn();
    show(client);
    await screen.findByText("Design Team");
    const team = rowOf("Design Team");
    expect(team).toHaveTextContent("List");
    expect(team).toHaveTextContent("4 Members");
    expect(rowNames()).toContain("Mira Okafor");
    const showing = screen.getByRole("group", { name: "Show" });
    const lists = within(showing).getByRole("button", { name: "Lists" });
    expect(within(showing).getByRole("button", { name: "All" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    fireEvent.click(lists);
    expect(lists).toHaveAttribute("aria-pressed", "true");
    await waitFor(() => {
      expect(rowNames()).toEqual(["Book Club", "Design Team"]);
    });
    fireEvent.click(within(showing).getByRole("button", { name: "People" }));
    await waitFor(() => {
      expect(rowNames()).not.toContain("Design Team");
    });
    expect(rowNames()).toContain("Mira Okafor");
  });

  it("says there are no lists when the address books have none", async () => {
    const { client } = await signedIn(false);
    show(client);
    await screen.findByText("Mira Okafor");
    fireEvent.click(
      within(screen.getByRole("group", { name: "Show" })).getByRole("button", { name: "Lists" }),
    );
    expect(await screen.findByText("No Lists Here")).toBeTruthy();
    expect(
      screen.getByText("Make one with New List, or choose people and use Add To List."),
    ).toBeTruthy();
  });

  it("opens a list: its members, a plain address, one not found, and Edit List", async () => {
    const { client } = await signedIn();
    show(client);
    fireEvent.click(await screen.findByText("Design Team"));
    const card = await screen.findByRole("article", { name: "Design Team" });
    expect(within(card).getByText("List · 3 Members")).toBeTruthy();
    expect(within(card).queryByText(/Read Only/)).toBeNull();
    const edit = within(card).getByRole("button", { name: "Edit List" });
    expect(edit).not.toBeDisabled();
    expect(edit).not.toHaveAttribute("aria-disabled");
    // The members, as text.
    const members = within(card).getByRole("region", { name: "Members" });
    expect(within(members).getByRole("button", { name: /Mira Okafor/ })).toBeTruthy();
    expect(within(members).getByRole("button", { name: /Daniel Berg/ })).toBeTruthy();
    expect(within(members).getByText("studio@okafor.example.test")).toBeTruthy();
    expect(within(members).getByText("Not In This Address Book · still receives")).toBeTruthy();
    expect(within(members).getByRole("button", { name: "Copy Address" })).toBeTruthy();
    expect(within(members).getByRole("note")).toHaveTextContent(
      "1 member could not be found in Personal",
    );
    // A member opens their own card.
    fireEvent.click(within(members).getByRole("button", { name: /Mira Okafor/ }));
    expect(await screen.findByRole("article", { name: "Mira Okafor" })).toBeTruthy();
  });

  it("writes to a list as its members, each address once, and says what was left out", async () => {
    const { client } = await signedIn();
    const { sent } = show(client);
    fireEvent.click(await screen.findByText("Design Team"));
    const card = await screen.findByRole("article", { name: "Design Team" });
    fireEvent.click(within(card).getByRole("button", { name: "New Message To List" }));
    await waitFor(() => {
      expect(sent).toHaveLength(1);
    });
    expect(sent[0]).toEqual([
      { name: "Mira Okafor", address: "mira@okafor.example.test" },
      { name: "Daniel Berg", address: "daniel@berg.example.test" },
      { address: "studio@okafor.example.test" },
    ]);
    expect(
      (await screen.findAllByText("Design Team added as 3 recipients; 1 not found left out."))
        .length,
    ).toBeGreaterThan(0);
  });

  it("says what the New Message left out: already on it, the person's own address", async () => {
    const { client } = await signedIn();
    show(client, {
      // The New Message already has Mira; Daniel's is the person's own address.
      onNewMessage: () => ({ added: 1, present: 1, mine: 1, overLimit: 0 }),
    });
    fireEvent.click(await screen.findByText("Design Team"));
    const card = await screen.findByRole("article", { name: "Design Team" });
    fireEvent.click(within(card).getByRole("button", { name: "New Message To List" }));
    expect(
      (
        await screen.findAllByText(
          "Design Team added as 1 recipient; 1 already on the message, your own address and 1 not found left out.",
        )
      ).length,
    ).toBeGreaterThan(0);
  });

  it("keeps New Message To List reachable, with its reason, when no member has an address", async () => {
    const { client } = await signedIn();
    const asked: string[][] = [];
    const noAddresses: ContactsClient = {
      ...client,
      contact: async (id) => {
        const c = await client.contact(id);
        return c.list
          ? {
              ...c,
              list: {
                ...c.list,
                members: c.list.members
                  .filter((m) => m.contactId !== null)
                  .map((m) => ({ ...m, address: null })),
              },
            }
          : c;
      },
      contactRecipients: (ids) => {
        asked.push(ids);
        return client.contactRecipients(ids);
      },
    };
    show(noAddresses);
    fireEvent.click(await screen.findByText("Design Team"));
    const card = await screen.findByRole("article", { name: "Design Team" });
    const mail = within(card).getByRole("button", { name: "New Message To List" });
    // Not `disabled`: it can be reached by keyboard, and its reason is read out with it.
    expect(mail).not.toBeDisabled();
    expect(mail).toHaveAttribute("aria-disabled", "true");
    const why = document.getElementById(mail.getAttribute("aria-describedby") ?? "");
    expect(why).toHaveTextContent("No Member Has An Email Address");
    mail.focus();
    expect(mail).toHaveFocus();
    fireEvent.click(mail);
    expect(asked).toEqual([]);
  });

  it("shows a member SOGo kept by name and address when its card is gone", async () => {
    const { client } = await signedIn();
    const kept: ContactsClient = {
      ...client,
      contact: async (id) => {
        const c = await client.contact(id);
        return c.list
          ? {
              ...c,
              list: {
                ...c.list,
                members: [
                  ...c.list.members,
                  { contactId: null, name: "Old Friend", address: "old@friend.example.test" },
                ],
              },
            }
          : c;
      },
    };
    show(kept);
    fireEvent.click(await screen.findByText("Design Team"));
    const card = await screen.findByRole("article", { name: "Design Team" });
    const members = within(card).getByRole("region", { name: "Members" });
    const item = within(members).getByText("Old Friend").closest("li");
    if (!item) throw new Error("no member row");
    expect(item).toHaveTextContent("old@friend.example.test");
    expect(item).toHaveTextContent("Not In This Address Book · still receives");
    expect(within(item).getByRole("button", { name: "Copy Address" })).toBeTruthy();
  });

  it("says apart lists inside the list and members past 1,000, and shows a mailto member as its contact", async () => {
    const { client } = await signedIn();
    const wider: ContactsClient = {
      ...client,
      contact: async (id) => {
        const c = await client.contact(id);
        if (!c.list) return c;
        const mira = c.list.members.find((m) => m.name === "Mira Okafor");
        return {
          ...c,
          list: {
            ...c.list,
            members: [
              ...c.list.members,
              // A `mailto:` member whose address belongs to Mira: her contact, with that address.
              {
                contactId: mira?.contactId ?? "",
                name: "Mira Okafor",
                address: "studio.mira@okafor.example.test",
              },
            ],
            nested: 2,
            more: 5,
          },
        };
      },
    };
    show(wider);
    fireEvent.click(await screen.findByText("Design Team"));
    const card = await screen.findByRole("article", { name: "Design Team" });
    const members = within(card).getByRole("region", { name: "Members" });
    const viaMailto = within(members).getByRole("button", {
      name: /studio\.mira@okafor\.example\.test/,
    });
    expect(viaMailto).toHaveTextContent("Mira Okafor");
    const notes = within(members)
      .getAllByRole("note")
      .map((n) => n.textContent);
    expect(notes).toEqual([
      "1 member could not be found in Personal (the card was probably deleted) and is left out.",
      "2 members are lists themselves (lists inside a list) that cannot be opened here, so they are left out when sending.",
      "5 more members were not read: WeMailIt reads the first 1,000 members of a list, so the rest are not shown and are left out when sending.",
    ]);
    fireEvent.click(viaMailto);
    expect(await screen.findByRole("article", { name: "Mira Okafor" })).toBeTruthy();
  });

  it("says plainly when looking up the members timed out", async () => {
    const { client } = await signedIn();
    const { sent } = show(client, {
      client: {
        ...client,
        contactRecipients: () =>
          Promise.reject(
            new ApiError("The mail server did not answer in time.", 504, "mail_server_timeout"),
          ),
      },
    });
    fireEvent.click(await screen.findByText("Design Team"));
    const card = await screen.findByRole("article", { name: "Design Team" });
    fireEvent.click(within(card).getByRole("button", { name: "New Message To List" }));
    expect(
      (
        await screen.findAllByText(
          "Design Team could not be written to: Looking up the members took too long because the server is busy. Try again in a moment.",
        )
      ).length,
    ).toBeGreaterThan(0);
    expect(sent).toEqual([]);
    expect(within(card).getByRole("button", { name: "New Message To List" })).not.toBeDisabled();
  });

  it("stops more than 500 chosen before asking the server, with or without a list", async () => {
    const { client } = await signedIn();
    const asked: string[][] = [];
    const many: ContactsClient = {
      ...client,
      queryContacts: async (q) => {
        const page = await client.queryContacts(q);
        const person = page.items.find((c) => !c.list && c.email);
        if (!person) return page;
        const extra = Array.from({ length: 501 }, (_, i) => ({
          ...person,
          id: `x${String(i)}`,
          name: `Zed ${String(i).padStart(3, "0")}`,
          listedName: `Zed ${String(i).padStart(3, "0")}`,
          letter: "Z",
          email: `zed${String(i)}@example.test`,
        }));
        return { ...page, items: [...page.items, ...extra], total: page.total + extra.length };
      },
      contactRecipients: (ids) => {
        asked.push(ids);
        return client.contactRecipients(ids);
      },
    };
    const { sent } = show(many);
    await screen.findByText("Zed 500");
    fireEvent.click(rowOf("Book Club"));
    fireEvent.keyDown(rowOf("Book Club"), { key: "a", ctrlKey: true });
    // With over 500 rows in the document, every query here is kept to the chosen card:
    // role and text queries over the whole list cost seconds on a busy machine.
    const card = () => {
      const c = document.querySelector("article.c-card");
      if (!(c instanceof HTMLElement)) throw new Error("no chosen card");
      expect(c).toHaveAccessibleName(/Contacts Chosen$/);
      return c;
    };
    const mailAll = () => within(card()).getByRole("button", { name: /^New Message To All/ });
    const text =
      "A new message can be started from at most 500 chosen contacts and lists. Choose fewer, or write to a list instead.";
    // Said on the chosen card before anything is clicked…
    expect(within(card()).getByText(text)).toBeTruthy();
    expect(screen.getAllByText(text)).toHaveLength(1);
    fireEvent.click(mailAll());
    // …and again when it is.
    await waitFor(() => {
      expect(screen.getAllByText(text).length).toBeGreaterThan(1);
    });
    expect(asked).toEqual([]);
    expect(sent).toEqual([]);
    // Without the list (people only, nothing asked of the server): stopped the same way.
    fireEvent.click(rowOf("Book Club"), { ctrlKey: true });
    fireEvent.click(mailAll());
    expect(sent).toEqual([]);
    // Over 500 rows are rendered, and every choice renders them again: about 1 s on an
    // idle machine, several times that on a busy one, so this one test has more time.
  }, 30_000);

  it("has no New Message To List without an account to send from", async () => {
    const { client } = await signedIn();
    show(client, { canMail: false });
    fireEvent.click(await screen.findByText("Design Team"));
    const card = await screen.findByRole("article", { name: "Design Team" });
    expect(within(card).queryByRole("button", { name: "New Message To List" })).toBeNull();
  });

  it("chosen with people, a list is written to as its members and can be deleted with them", async () => {
    const { client } = await signedIn();
    const { sent } = show(client);
    await screen.findByText("Book Club");
    fireEvent.click(rowOf("Book Club"));
    fireEvent.click(rowOf("Daniel Berg"), { ctrlKey: true });
    expect(
      screen.getByText(
        "Lists are written to as their members: each address once on the message, and never your own.",
      ),
    ).toBeTruthy();
    expect(screen.getByRole("button", { name: "Delete 2 Contacts…" })).not.toBeDisabled();
    // A list among them: Add To List is not offered (a list is not put inside a list).
    expect(screen.queryByRole("button", { name: "Add To List…" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /^New Message To All/ }));
    await waitFor(() => {
      expect(sent).toHaveLength(1);
    });
    expect(sent[0]?.map((r) => r.address)).toEqual([
      "mira@okafor.example.test",
      "billing@accounting.example.test",
      "daniel@berg.example.test",
    ]);
  });
});
