/**
 * "Confirm It Is You" at the sign-in provider: a window of its own, so the page behind it
 * stays as it is. The provider sends that window back to `/confirmed`, which says how it
 * ended over a BroadcastChannel and closes. The two windows cannot see each other (the
 * server's Cross-Origin-Opener-Policy), so nothing else passes between them; the page then
 * asks the server whether it is really confirmed.
 */

export const CONFIRMED_PATH = "/confirmed";
const CHANNEL = "wemailit-confirm";

/** How it ended: the `result` the server puts in the address. */
export type ProviderResult = "confirmed" | "other_person" | "not_new" | "no_access" | "failed";

export function providerResultOf(search: string): ProviderResult {
  const result = new URLSearchParams(search).get("result");
  return result === "confirmed" ||
    result === "other_person" ||
    result === "not_new" ||
    result === "no_access"
    ? result
    : "failed";
}

/** Whether the provider opens in a small window; on a phone it is a tab. */
export function smallWindow(): boolean {
  return !(
    typeof window.matchMedia === "function" && window.matchMedia("(max-width: 600px)").matches
  );
}

/** Opens the window; empty, because only a click may open one and the address comes later. */
export function openProviderWindow(): Window | null {
  return window.open("", "_blank", smallWindow() ? "popup,width=520,height=720" : "");
}

/** In the window that came back: tells the page that opened it. */
export function announceResult(result: ProviderResult): void {
  if (typeof BroadcastChannel === "undefined") return;
  const channel = new BroadcastChannel(CHANNEL);
  channel.postMessage(result);
  channel.close();
}

/** Calls `heard` when a window says how it ended. Returns how to stop. */
export function listenForResult(heard: (result: ProviderResult) => void): () => void {
  if (typeof BroadcastChannel === "undefined") return () => undefined;
  const channel = new BroadcastChannel(CHANNEL);
  channel.onmessage = (e: MessageEvent<ProviderResult>) => {
    heard(e.data);
  };
  return () => {
    channel.close();
  };
}
