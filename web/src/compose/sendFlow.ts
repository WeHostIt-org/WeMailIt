/**
 * One press of Send: one idempotency key, and automatic retries of that press only.
 *
 * The key is made when Send is pressed and reused only for automatic retries of the same
 * request, so the server never sends the message twice: a repeat of a send that went out
 * replays its answer, a repeat of one whose outcome is unknown answers "unknown" again.
 * Retries happen only when trying again cannot do harm and may help:
 *
 * - `ambiguous`: no answer from the WeMailIt server (connection lost, a proxy's error
 *   page). The request may have been carried out, so only the same key may be used.
 * - `busy`: the server is sending another message of this person, or all its sending
 *   slots are taken; nothing was sent.
 *
 * Every other answer is final. When the last attempt is still ambiguous (or busy after
 * an ambiguous one), the message **may have been sent** and the composer says so, with no
 * way to send it again.
 */

import type { MailClient, SendRequestWire, SendResult } from "../api/types.ts";

export const MAX_ATTEMPTS = 4;
/** Waits before the 2nd, 3rd and 4th attempt after an ambiguous answer. */
const BACKOFF_MS = [1000, 3000, 6000];
/** A `mail_busy` answer is retried after its `Retry-After`, at most this long. */
const MAX_BUSY_WAIT_MS = 10_000;

export interface SendOutcome {
  result: SendResult;
  /** An earlier attempt of this press got no answer (it may have reached the server). */
  uncertain: boolean;
  attempts: number;
}

/** A fresh idempotency key: a random UUID (1 to 128 of `[A-Za-z0-9._:-]`). */
export function newIdempotencyKey(): string {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

const wait = (ms: number) =>
  new Promise<void>((resolve) => {
    setTimeout(resolve, ms);
  });

export async function sendWithRetries(
  client: MailClient,
  accountId: string,
  request: SendRequestWire,
  sleep: (ms: number) => Promise<void> = wait,
): Promise<SendOutcome> {
  let uncertain = false;
  for (let attempt = 1; ; attempt++) {
    const result = await client.send(accountId, request);
    const last = attempt >= MAX_ATTEMPTS;
    if (result.kind === "ambiguous") {
      uncertain = true;
      if (last) return { result, uncertain, attempts: attempt };
      await sleep(BACKOFF_MS[attempt - 1] ?? 6000);
      continue;
    }
    if (result.kind === "busy") {
      if (last) return { result, uncertain, attempts: attempt };
      await sleep(Math.min(result.retryAfterSeconds * 1000, MAX_BUSY_WAIT_MS));
      continue;
    }
    return { result, uncertain, attempts: attempt };
  }
}

/** The press ended without knowing whether the message went out. */
export function mayHaveBeenSent(outcome: SendOutcome): boolean {
  const kind = outcome.result.kind;
  return kind === "unknown" || kind === "ambiguous" || (kind === "busy" && outcome.uncertain);
}
