import { act, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { SenderMatchWire } from "../api/types.ts";
import { ContactsClientContext, type ContactsClient } from "../contacts/contactsClient.ts";
import { RETRY_MS, useSenderFacts } from "./senderFacts.ts";

afterEach(() => {
  vi.useRealTimers();
});

/** A contacts client that only answers the sender check (the rest is never called). */
function stubClient(answer: (senders: { address: string; name?: string }[]) => SenderMatchWire[]) {
  const calls: { address: string; name?: string }[][] = [];
  let failNext = 0;
  const client = {
    checkSenders: (senders: { address: string; name?: string }[]) => {
      calls.push(senders);
      if (failNext > 0) {
        failNext -= 1;
        return Promise.reject(new Error("offline"));
      }
      return Promise.resolve(answer(senders));
    },
  } as unknown as ContactsClient;
  return {
    client,
    calls,
    failOnce: () => {
      failNext += 1;
    },
  };
}

const saved = (senders: { address: string; name?: string }[]): SenderMatchWire[] =>
  senders.map((s) => ({
    address: s.address,
    saved: { contactId: "c1", name: `Saved ${s.address}`, bookName: "Personal", readOnly: true },
    nameClash: null,
  }));

function Sender({ address, name }: { address: string; name: string | null }) {
  const facts = useSenderFacts([{ address, name }])(address, name);
  return (
    <p data-testid={address}>
      {facts?.saved ? `${facts.saved.name}${facts.saved.readOnly ? " (shared)" : ""}` : "unknown"}
    </p>
  );
}

const flush = () =>
  act(async () => {
    for (let i = 0; i < 5; i++) await Promise.resolve();
  });

describe("sender facts", () => {
  it("asks about every sender of one render in one request, keyed on the exact strings", async () => {
    const { client, calls } = stubClient(saved);
    render(
      <ContactsClientContext value={client}>
        <Sender address="a@example.test" name="A" />
        <Sender address="b@example.test" name={null} />
        <Sender address="A@example.test" name="A" />
      </ContactsClientContext>,
    );
    await flush();
    expect(calls).toHaveLength(1);
    expect(calls[0]).toEqual([
      { address: "a@example.test", name: "A" },
      { address: "b@example.test" },
      { address: "A@example.test", name: "A" },
    ]);
    expect(screen.getByTestId("b@example.test")).toHaveTextContent("Saved b@example.test (shared)");
    expect(screen.getByTestId("A@example.test")).toHaveTextContent("Saved A@example.test");
  });

  it("does not keep a failed check, and asks again after a short pause", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const { client, calls, failOnce } = stubClient(saved);
    failOnce();
    render(
      <ContactsClientContext value={client}>
        <Sender address="retry@example.test" name="R" />
      </ContactsClientContext>,
    );
    await flush();
    expect(calls).toHaveLength(1);
    expect(screen.getByTestId("retry@example.test")).toHaveTextContent("unknown");
    // Not asked again at once (the failure is not hammered).
    await flush();
    expect(calls).toHaveLength(1);
    await act(async () => {
      vi.advanceTimersByTime(RETRY_MS + 10);
      await Promise.resolve();
    });
    await flush();
    expect(calls).toHaveLength(2);
    expect(screen.getByTestId("retry@example.test")).toHaveTextContent(
      "Saved retry@example.test (shared)",
    );
  });
});
