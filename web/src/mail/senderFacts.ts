// What your contacts say about the senders shown in the mail window: the saved name of
// a saved address, or the contact whose name a sender gives from another address. Asked
// with `checkSenders` as a read the window makes by itself, at most 200 senders a request,
// and kept in memory per contacts client for a few minutes.
//
// The asks of one render (every message card of a thread, every row of a list page) are
// gathered and sent as one request. A failed ask is not kept as an answer: it is asked
// again after a short pause, so the look-alike check is not off for long.

import { useEffect, useSyncExternalStore } from "react";

import type { SenderMatchWire } from "../api/types.ts";
import { type ContactsClient, useContactsClient } from "../contacts/contactsClient.ts";
import {
  addressKey,
  type SenderFacts,
  type SenderLabel,
  withoutHidden,
} from "../contacts/names.ts";
import { BY_ITSELF } from "./source.ts";

/** The server takes at most 200 senders a request. */
export const MAX_SENDERS_PER_CHECK = 200;
/** Answers are kept this long, then asked again when shown again. */
const KEEP_MS = 5 * 60_000;
/** After a failed ask, the senders are asked about again after this pause. */
export const RETRY_MS = 30_000;
/** At most this many answers are kept. */
const MAX_KEPT = 2000;
/** The server takes at most 320 characters per address and name. */
const MAX_CHARS = 320;

export interface SenderAsk {
  address: string;
  name: string | null;
}

/**
 * The key of one ask: the exact strings sent. Two senders that only fold alike are
 * asked about (and answered) separately, so one answer never stands for another.
 */
const keyOf = (s: SenderAsk) => `${s.address}\n${s.name ?? ""}`;

/** The ask as it is sent: names longer than the server takes are left out. */
const askOf = (address: string, name: string | null): SenderAsk => ({
  address,
  name: name && name.length <= MAX_CHARS ? name : null,
});

/** The answers of one contacts client. */
class SenderStore {
  private readonly kept = new Map<string, { facts: SenderFacts | null; at: number }>();
  private readonly asking = new Set<string>();
  /** Asks that failed, and when: not asked again before `RETRY_MS`. */
  private readonly failed = new Map<string, number>();
  /** Gathered during one render; sent together right after it. */
  private readonly queued = new Map<string, SenderAsk>();
  private flushing = false;
  private retry: number | undefined;
  private readonly listeners = new Set<() => void>();
  version = 0;

  constructor(private readonly client: ContactsClient) {}

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  private changed() {
    this.version += 1;
    for (const l of this.listeners) l();
  }

  lookup(s: SenderAsk): SenderFacts | null | undefined {
    return this.kept.get(keyOf(s))?.facts;
  }

  /** Forgets every answer (after a contacts sync). */
  clear() {
    this.kept.clear();
    this.failed.clear();
    this.changed();
  }

  /** Asks about the senders not known (or kept too long) yet, with the others of this render. */
  ask(senders: SenderAsk[]) {
    const now = Date.now();
    for (const s of senders) {
      if (s.address.length > MAX_CHARS || s.address.trim() === "") continue;
      const ask = askOf(s.address, s.name);
      const key = keyOf(ask);
      const kept = this.kept.get(key);
      const failedAt = this.failed.get(key);
      if (
        (kept && now - kept.at < KEEP_MS) ||
        (failedAt !== undefined && now - failedAt < RETRY_MS) ||
        this.asking.has(key) ||
        this.queued.has(key)
      )
        continue;
      this.queued.set(key, ask);
    }
    if (this.queued.size === 0 || this.flushing) return;
    this.flushing = true;
    // After the effects of this render (every card's) have run.
    queueMicrotask(() => {
      this.flushing = false;
      this.flush();
    });
  }

  private flush() {
    const batch = [...this.queued.entries()].slice(0, MAX_SENDERS_PER_CHECK);
    for (const [k] of batch) this.queued.delete(k);
    if (batch.length === 0) return;
    // More than one request's worth: the rest go right after.
    if (this.queued.size > 0)
      queueMicrotask(() => {
        this.flush();
      });
    const keys = batch.map(([k]) => k);
    const list = batch.map(([, s]) => s);
    for (const k of keys) this.asking.add(k);
    this.client
      .checkSenders(
        list.map((s) => (s.name ? { address: s.address, name: s.name } : { address: s.address })),
        BY_ITSELF,
      )
      .then(
        (answers: SenderMatchWire[]) => {
          const at = Date.now();
          keys.forEach((k, i) => {
            this.failed.delete(k);
            const a = answers[i];
            // Matched by address too, so a reordered answer is never taken for another.
            const fits = a && addressKey(a.address) === addressKey(list[i]?.address ?? "");
            this.keep(
              k,
              fits
                ? {
                    saved: a.saved
                      ? {
                          name: a.saved.name,
                          contactId: a.saved.contactId,
                          bookName: a.saved.bookName,
                          readOnly: a.saved.readOnly,
                        }
                      : null,
                    nameClash: a.nameClash ?? null,
                  }
                : null,
              at,
            );
          });
        },
        () => {
          const at = Date.now();
          for (const k of keys) this.failed.set(k, at);
          // Not kept as an answer: until the retry, only the checks that need no contacts apply.
          this.retryLater();
        },
      )
      .finally(() => {
        for (const k of keys) this.asking.delete(k);
        this.changed();
      });
  }

  private retryLater() {
    if (this.retry !== undefined) return;
    this.retry = window.setTimeout(() => {
      this.retry = undefined;
      // What is shown renders again and asks again.
      this.changed();
    }, RETRY_MS);
  }

  private keep(key: string, facts: SenderFacts | null, at: number) {
    this.kept.delete(key);
    this.kept.set(key, { facts, at });
    if (this.kept.size > MAX_KEPT) {
      const oldest = this.kept.keys().next().value;
      if (oldest !== undefined) this.kept.delete(oldest);
    }
  }
}

const stores = new WeakMap<ContactsClient, SenderStore>();

function storeOf(client: ContactsClient): SenderStore {
  let store = stores.get(client);
  if (!store) {
    store = new SenderStore(client);
    stores.set(client, store);
  }
  return store;
}

/** Forgets what is known about senders (call after a contacts sync changed the contacts). */
export function forgetSenderFacts(client: ContactsClient | null | undefined): void {
  if (client) stores.get(client)?.clear();
}

const NO_SUBSCRIBE = () => () => {};

/**
 * Asks about `senders` (when there are contacts) and gives what is known of each: facts,
 * or null when there are no contacts or nothing is known yet (then only the checks that
 * need no contacts apply).
 */
export function useSenderFacts(
  senders: SenderAsk[],
): (address: string, name: string | null) => SenderFacts | null {
  const client = useContactsClient();
  const store = client ? storeOf(client) : null;
  const key = senders.map(keyOf).join("\u0000");
  const version = useSyncExternalStore(
    store ? store.subscribe : NO_SUBSCRIBE,
    () => store?.version ?? 0,
    () => 0,
  );
  useEffect(() => {
    // After each answer, the senders past the first 200 are asked about too.
    store?.ask(senders);
    // `key` stands for `senders`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [store, key, version]);
  // A new lookup after each answer (`version`), so what shows it renders again.
  return (address: string, name: string | null) =>
    version >= 0 ? (store?.lookup(askOf(address, name)) ?? null) : null;
}

/** The name a sender gives, or null when it is only the address (as the list stores it). */
export function givenName(person: { name: string; address: string }): string | null {
  const name = person.name.trim();
  return name === "" || addressKey(name) === addressKey(person.address) ? null : name;
}

/** Someone else's name as shown: without hidden characters; null when nothing is left. */
export function shownName(name: string | null | undefined): string | null {
  const clean = withoutHidden(name ?? "").trim();
  return clean === "" ? null : clean;
}

/**
 * New Message to a sender: the saved name is yours and goes along; the name the sender
 * gives goes along only when nothing warns about it.
 */
export function senderRecipient(
  address: string,
  given: string | null,
  label: SenderLabel,
): { name?: string; address: string } {
  if (label.saved && label.text !== address) return { name: label.text, address };
  const name = shownName(given);
  return name && !label.warning ? { name, address } : { address };
}
