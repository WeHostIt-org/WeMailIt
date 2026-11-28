import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { beforeAll, describe, expect, it } from "vitest";

import { ApiError, type CompletionWire, type RecipientsWire } from "../api/types.ts";
import type { Recipient } from "./addresses.ts";
import {
  type Completion,
  MAX_CONTACT_SUGGESTIONS,
  MAX_LIST_SUGGESTIONS,
  MAX_RECENT_SUGGESTIONS,
  RecipientField,
} from "./RecipientField.tsx";

const scrolled: Element[] = [];
beforeAll(() => {
  // jsdom has no layout.
  Element.prototype.scrollIntoView = function (this: Element) {
    scrolled.push(this);
  };
});

/** A completion whose answers come when the test says (`answer`), or fail (`fail`). */
function controlled() {
  const asked: { q: string; resolve: (r: CompletionWire) => void; reject: () => void }[] = [];
  const completion: Completion = {
    completeAddresses: (q) =>
      new Promise<CompletionWire>((resolve, reject) => {
        asked.push({
          q,
          resolve,
          reject: () => {
            reject(new Error("offline"));
          },
        });
      }),
    forgetRecent: () => Promise.resolve(1),
  };
  const last = () => {
    const a = asked.at(-1);
    if (!a) throw new Error("nothing asked");
    return a;
  };
  return {
    completion,
    asked,
    answer: async (r: CompletionWire) => {
      await act(async () => {
        last().resolve(r);
        await Promise.resolve();
      });
    },
    fail: async () => {
      await act(async () => {
        last().reject();
        await Promise.resolve();
      });
    },
  };
}

const contact = (name: string, address: string) => ({
  contactId: address,
  name,
  address,
  bookName: "Personal",
});

function Field({ completion }: { completion: Completion }) {
  const [recipients, setRecipients] = useState<Recipient[]>([]);
  return (
    <>
      <RecipientField
        id="to"
        label="To"
        recipients={recipients}
        onChange={setRecipients}
        disabled={false}
        room={100}
        onTooMany={() => undefined}
        error={null}
        suggest={() => []}
        present={(a) => recipients.some((r) => r.address === a)}
        completion={completion}
      />
      <ul aria-label="Added">
        {recipients.map((r) => (
          <li key={r.address}>{r.address}</li>
        ))}
      </ul>
    </>
  );
}

const box = () => screen.getByRole("combobox", { name: "To" });
const added = () =>
  within(screen.getByRole("list", { name: "Added" }))
    .queryAllByRole("listitem")
    .map((li) => li.textContent);
const shown = () =>
  within(screen.queryByRole("listbox") ?? document.createElement("div"))
    .queryAllByRole("option")
    .map((o) => o.textContent);

describe("address completion", () => {
  it("keeps the last answer, narrowed, until the new one comes", async () => {
    const c = controlled();
    render(<Field completion={c.completion} />);
    fireEvent.change(box(), { target: { value: "m" } });
    await waitFor(() => {
      expect(c.asked.map((a) => a.q)).toEqual(["m"]);
    });
    await c.answer({
      contacts: [
        contact("Mira Okafor", "mira@okafor.example.test"),
        contact("Max Mustermann", "max@example.test"),
      ],
      lists: [],
      recent: [],
    });
    expect(shown()).toHaveLength(2);
    fireEvent.change(box(), { target: { value: "mi" } });
    // Before the answer for "mi": the answer for "m", narrowed to "mi" (no flicker).
    expect(shown()).toHaveLength(1);
    expect(shown()[0]).toContain("Mira Okafor");
    expect(screen.queryByText(/No contact or recent address/)).toBeNull();
  });

  it("waits for the suggestions when Enter is pressed on words that are not an address", async () => {
    const c = controlled();
    render(<Field completion={c.completion} />);
    fireEvent.change(box(), { target: { value: "dan" } });
    await waitFor(() => {
      expect(c.asked).toHaveLength(1);
    });
    fireEvent.keyDown(box(), { key: "Enter" });
    // Nothing added yet: not "dan" as a bad chip.
    expect(added()).toEqual([]);
    await c.answer({
      contacts: [contact("Daniel Berg", "daniel@berg.example.test")],
      lists: [],
      recent: [],
    });
    await waitFor(() => {
      expect(added()).toEqual(["daniel@berg.example.test"]);
    });
  });

  it("leaves the keys of an input method alone", async () => {
    const c = controlled();
    render(<Field completion={c.completion} />);
    fireEvent.change(box(), { target: { value: "dan" } });
    await waitFor(() => {
      expect(c.asked).toHaveLength(1);
    });
    await c.answer({
      contacts: [contact("Daniel Berg", "daniel@berg.example.test")],
      lists: [],
      recent: [],
    });
    fireEvent.keyDown(box(), { key: "Enter", isComposing: true });
    fireEvent.keyDown(box(), { key: "Process" });
    expect(added()).toEqual([]);
    fireEvent.keyDown(box(), { key: "Enter" });
    expect(added()).toEqual(["daniel@berg.example.test"]);
  });

  it("says the suggestions could not be loaded, not that nothing was found", async () => {
    const c = controlled();
    render(<Field completion={c.completion} />);
    fireEvent.change(box(), { target: { value: "zz" } });
    await waitFor(() => {
      expect(c.asked).toHaveLength(1);
    });
    await c.fail();
    expect(
      screen.getByText("Suggestions cannot be loaded now. Type the whole address and press Enter."),
    ).toBeInTheDocument();
    expect(screen.queryByText(/No contact or recent address/)).toBeNull();
  });

  it(`shows at most ${String(MAX_CONTACT_SUGGESTIONS)} contacts and ${String(MAX_RECENT_SUGGESTIONS)} recent addresses, with when they were last written to`, async () => {
    const c = controlled();
    render(<Field completion={c.completion} />);
    fireEvent.change(box(), { target: { value: "a" } });
    await waitFor(() => {
      expect(c.asked).toHaveLength(1);
    });
    const at = Date.UTC(2026, 2, 14, 12) / 1000;
    await c.answer({
      contacts: Array.from({ length: 8 }, (_, i) =>
        contact(`Ann ${String(i)}`, `ann${String(i)}@example.test`),
      ),
      lists: [],
      recent: Array.from({ length: 6 }, (_, i) => ({
        address: `al${String(i)}@example.test`,
        name: `Al ${String(i)}`,
        lastSentAt: at,
      })),
    });
    const list = screen.getByRole("listbox");
    const contacts = within(within(list).getByRole("group", { name: "Contacts" })).getAllByRole(
      "option",
    );
    const recent = within(
      within(list).getByRole("group", { name: "Recently Written To" }),
    ).getAllByRole("option");
    expect(contacts).toHaveLength(MAX_CONTACT_SUGGESTIONS);
    expect(recent).toHaveLength(MAX_RECENT_SUGGESTIONS);
    expect(recent[0]).toHaveTextContent("Last Written 14 Mar");
  });

  it("keeps the highlighted suggestion in view", async () => {
    const c = controlled();
    render(<Field completion={c.completion} />);
    fireEvent.change(box(), { target: { value: "a" } });
    await waitFor(() => {
      expect(c.asked).toHaveLength(1);
    });
    await c.answer({
      contacts: Array.from({ length: 4 }, (_, i) =>
        contact(`Ann ${String(i)}`, `ann${String(i)}@example.test`),
      ),
      lists: [],
      recent: [],
    });
    scrolled.length = 0;
    fireEvent.keyDown(box(), { key: "ArrowDown" });
    fireEvent.keyDown(box(), { key: "ArrowDown" });
    const active = box().getAttribute("aria-activedescendant");
    expect(scrolled.at(-1)?.id).toBe(active);
  });
});

describe("lists in address completion", () => {
  const list = (name: string, members: number) => ({
    contactId: name,
    name,
    members,
    bookName: "Personal",
  });

  it(`shows at most ${String(MAX_LIST_SUGGESTIONS)} lists after Contacts, and adds a picked list as its members`, async () => {
    const c = controlled();
    const expanded: string[][] = [];
    const completion: Completion = {
      ...c.completion,
      contactRecipients: (ids) => {
        expanded.push(ids);
        return Promise.resolve({
          recipients: [
            { name: "Mira Okafor", address: "mira@okafor.example.test" },
            { name: "", address: "studio@okafor.example.test" },
          ],
          withoutAddress: 1,
          notFound: 1,
          nested: 0,
          more: 0,
          truncated: false,
        });
      },
    };
    render(<Field completion={completion} />);
    fireEvent.change(box(), { target: { value: "de" } });
    await waitFor(() => {
      expect(c.asked).toHaveLength(1);
    });
    await c.answer({
      contacts: [contact("Dena Ray", "dena@example.test")],
      lists: [list("Design Team", 4), list("Dev Crew", 1), list("Deli Club", 2)],
      recent: [],
    });
    const listbox = screen.getByRole("listbox");
    const groups = within(listbox).getAllByRole("group");
    expect(groups.map((g) => g.querySelector(".menu-cap")?.textContent)).toEqual([
      "Contacts",
      "Lists",
    ]);
    const lists = within(within(listbox).getByRole("group", { name: "Lists" })).getAllByRole(
      "option",
    );
    expect(lists).toHaveLength(MAX_LIST_SUGGESTIONS);
    expect(lists[0]).toHaveTextContent("Design Team");
    expect(lists[0]).toHaveTextContent("4 members, each added");
    expect(lists[1]).toHaveTextContent("1 member, each added");
    fireEvent.keyDown(box(), { key: "ArrowDown" });
    await act(async () => {
      fireEvent.keyDown(box(), { key: "Enter" });
      await Promise.resolve();
    });
    expect(expanded).toEqual([["Design Team"]]);
    await waitFor(() => {
      expect(added()).toEqual(["mira@okafor.example.test", "studio@okafor.example.test"]);
    });
    expect(
      screen.getByText(
        "Design Team added as 2 recipients; 1 without an email address and 1 not found left out.",
      ),
    ).toBeInTheDocument();
  });

  /** Expansions that answer when the test says, in any order. */
  function deferred() {
    const calls: {
      ids: string[];
      resolve: (r: RecipientsWire) => void;
      reject: (e?: Error) => void;
    }[] = [];
    const contactRecipients = (ids: string[]) =>
      new Promise<RecipientsWire>((resolve, reject) => {
        calls.push({
          ids,
          resolve,
          reject: (e = new Error("offline")) => {
            reject(e);
          },
        });
      });
    return { calls, contactRecipients };
  }
  const wire = (...addresses: string[]): RecipientsWire => ({
    recipients: addresses.map((address) => ({ name: "", address })),
    withoutAddress: 0,
    notFound: 0,
    nested: 0,
    more: 0,
    truncated: false,
  });

  /** To and Cc of one message: one recipient limit, "present" across both, own address. */
  function Message({
    completion,
    to = [],
    cc = [],
    max = 100,
    mine = () => false,
    onTooMany = () => undefined,
  }: {
    completion: Completion;
    to?: Recipient[];
    cc?: Recipient[];
    max?: number;
    mine?: (a: string) => boolean;
    onTooMany?: () => void;
  }) {
    const [toR, setTo] = useState<Recipient[]>(to);
    const [ccR, setCc] = useState<Recipient[]>(cc);
    const all = [...toR, ...ccR];
    const present = (a: string) =>
      all.some((r) => r.address.toLowerCase() === a.toLowerCase()) || mine(a);
    const field = (id: string, label: string, list: Recipient[], set: typeof setTo) => (
      <>
        <RecipientField
          id={id}
          label={label}
          recipients={list}
          onChange={set}
          disabled={false}
          room={max - all.length}
          onTooMany={onTooMany}
          error={null}
          suggest={() => []}
          present={present}
          mine={mine}
          completion={completion}
        />
        <ul aria-label={`${label} Added`}>
          {list.map((r) => (
            <li key={r.address}>{r.address}</li>
          ))}
        </ul>
      </>
    );
    return (
      <>
        {field("to", "To", toR, setTo)}
        {field("cc", "Cc", ccR, setCc)}
      </>
    );
  }
  const inField = (label: string) =>
    within(screen.getByRole("list", { name: `${label} Added` }))
      .queryAllByRole("listitem")
      .map((li) => li.textContent);
  /** Types `q` in the field, answers with one list named `name`, and picks it. */
  async function pickList(
    c: ReturnType<typeof controlled>,
    label: string,
    q: string,
    name: string,
  ) {
    const input = screen.getByRole("combobox", { name: label });
    const before = c.asked.length;
    fireEvent.change(input, { target: { value: q } });
    await waitFor(() => {
      expect(c.asked).toHaveLength(before + 1);
    });
    await c.answer({ contacts: [], lists: [list(name, 2)], recent: [] });
    await act(async () => {
      fireEvent.keyDown(input, { key: "Enter" });
      await Promise.resolve();
    });
  }

  it("merges a list's members into the field as it is when they arrive", async () => {
    const c = controlled();
    const d = deferred();
    render(
      <Message
        completion={{ ...c.completion, contactRecipients: d.contactRecipients }}
        to={[{ address: "keep@x.test" }, { address: "gone@x.test" }]}
      />,
    );
    await pickList(c, "To", "de", "Design Team");
    expect(screen.getByText("Adding Design Team…")).toBeInTheDocument();
    // While it is looked up: one typed, one removed, and a second list picked.
    fireEvent.change(box(), { target: { value: "bob@x.test," } });
    fireEvent.click(screen.getByRole("button", { name: "Remove gone@x.test" }));
    await pickList(c, "To", "dev", "Dev Crew");
    expect(d.calls.map((x) => x.ids)).toEqual([["Design Team"], ["Dev Crew"]]);
    // The second answers first; both are applied.
    await act(async () => {
      d.calls[1]?.resolve(wire("dev@x.test"));
      await Promise.resolve();
    });
    await act(async () => {
      d.calls[0]?.resolve(wire("mira@x.test", "BOB@x.test"));
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(inField("To")).toEqual(["keep@x.test", "bob@x.test", "dev@x.test", "mira@x.test"]);
    });
    expect(
      screen.getByText("Design Team added as 1 recipient; 1 already on the message left out."),
    ).toBeInTheDocument();
  });

  it("does not add members already in another field, or the person's own address", async () => {
    const c = controlled();
    render(
      <Message
        completion={{
          ...c.completion,
          contactRecipients: () =>
            Promise.resolve({
              ...wire("mira@x.test", "me@x.test", "new@x.test"),
              withoutAddress: 1,
            }),
        }}
        to={[{ address: "Mira@x.test" }]}
        mine={(a) => a === "me@x.test"}
      />,
    );
    await pickList(c, "Cc", "de", "Design Team");
    await waitFor(() => {
      expect(inField("Cc")).toEqual(["new@x.test"]);
    });
    expect(inField("To")).toEqual(["Mira@x.test"]);
    expect(
      screen.getByText(
        "Design Team added as 1 recipient; 1 already on the message, your own address and 1 without an email address left out.",
      ),
    ).toBeInTheDocument();
  });

  it("adds no member past the recipient limit, and says how many were left out", async () => {
    const c = controlled();
    let tooMany = 0;
    render(
      <Message
        completion={{
          ...c.completion,
          contactRecipients: () =>
            Promise.resolve(wire("a@x.test", "b@x.test", "c@x.test", "d@x.test")),
        }}
        to={[{ address: "first@x.test" }]}
        max={3}
        onTooMany={() => {
          tooMany += 1;
        }}
      />,
    );
    await pickList(c, "To", "de", "Design Team");
    await waitFor(() => {
      expect(inField("To")).toEqual(["first@x.test", "a@x.test", "b@x.test"]);
    });
    expect(tooMany).toBe(1);
    expect(
      screen.getByText("Design Team added as 2 recipients; 2 over the recipient limit left out."),
    ).toBeInTheDocument();
  });

  it("gives back what was typed when the list cannot be added", async () => {
    const c = controlled();
    const d = deferred();
    render(<Message completion={{ ...c.completion, contactRecipients: d.contactRecipients }} />);
    await pickList(c, "To", "de", "Design Team");
    expect(box()).toHaveValue("");
    await act(async () => {
      d.calls[0]?.reject();
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(box()).toHaveValue("de");
    });
    expect(screen.getByText("Design Team could not be added: offline")).toBeInTheDocument();
    expect(inField("To")).toEqual([]);
  });

  it("says plainly when the lookup timed out, and gives back what was typed", async () => {
    const c = controlled();
    const d = deferred();
    render(<Message completion={{ ...c.completion, contactRecipients: d.contactRecipients }} />);
    await pickList(c, "To", "de", "Design Team");
    await act(async () => {
      d.calls[0]?.reject(
        new ApiError("The mail server did not answer in time.", 504, "mail_server_timeout"),
      );
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(box()).toHaveValue("de");
    });
    expect(
      screen.getByText(
        "Design Team could not be added: Looking up the members took too long because the server is busy. Try again in a moment.",
      ),
    ).toBeInTheDocument();
    expect(inField("To")).toEqual([]);
  });

  it("says apart a list inside a list, members past 1,000 and a request stopped early", async () => {
    const c = controlled();
    render(
      <Message
        completion={{
          ...c.completion,
          contactRecipients: () =>
            Promise.resolve({ ...wire("a@x.test"), nested: 1, more: 3, truncated: true }),
        }}
      />,
    );
    await pickList(c, "To", "de", "Design Team");
    await waitFor(() => {
      expect(inField("To")).toEqual(["a@x.test"]);
    });
    expect(
      screen.getByText(
        "Design Team added as 1 recipient; 1 list inside a list that cannot be opened here and 3 not read (past the first 1,000 members of a list) left out. WeMailIt stopped early at its limit for one request (1,000 addresses, or 5,000 list members looked at), so the contacts and lists chosen after that point were not used.",
      ),
    ).toBeInTheDocument();
  });

  it("shows no lists when the lists cannot be turned into recipients", async () => {
    const c = controlled();
    render(<Field completion={c.completion} />);
    fireEvent.change(box(), { target: { value: "de" } });
    await waitFor(() => {
      expect(c.asked).toHaveLength(1);
    });
    await c.answer({ contacts: [], lists: [list("Design Team", 4)], recent: [] });
    expect(screen.queryByRole("group", { name: "Lists" })).toBeNull();
  });
});
