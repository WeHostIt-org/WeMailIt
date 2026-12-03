/** The link state shared by the gate (`DesktopLinkGate`) and Settings → WeMailIt Server. */

import { createContext, use } from "react";

import type { DesktopLinkClient, LinkState } from "../api/tauriLink.ts";

export interface LinkStateApi {
  client: DesktopLinkClient;
  state: LinkState | null;
  /** A command answered with a new state (Settings shows it, the gate follows it). */
  update: (next: LinkState) => void;
}

export const LinkStateContext = createContext<LinkStateApi | null>(null);

/** The gate's state, or null outside the gate (the web, or a desktop app without it). */
export function useLinkState(): LinkStateApi | null {
  return use(LinkStateContext);
}
