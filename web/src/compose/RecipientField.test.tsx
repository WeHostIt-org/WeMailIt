import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { beforeAll, describe, expect, it } from "vitest";

import type { CompletionWire } from "../api/types.ts";
import type { Recipient } from "./addresses.ts";
import {
  type Completion,
  MAX_CONTACT_SUGGESTIONS,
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
    await c.answer({ contacts: [contact("Daniel Berg", "daniel@berg.example.test")], recent: [] });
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
    await c.answer({ contacts: [contact("Daniel Berg", "daniel@berg.example.test")], recent: [] });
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
      recent: [],
    });
    scrolled.length = 0;
    fireEvent.keyDown(box(), { key: "ArrowDown" });
    fireEvent.keyDown(box(), { key: "ArrowDown" });
    const active = box().getAttribute("aria-activedescendant");
    expect(scrolled.at(-1)?.id).toBe(active);
  });
});
