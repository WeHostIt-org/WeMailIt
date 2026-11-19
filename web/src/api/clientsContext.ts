import { createContext, useContext } from "react";

import type { ApiClients, AuthClient, SetupClient } from "./types.ts";

/** The setup and sign-in clients for the component tree. Provided once in `App`. */
export const ClientsContext = createContext<ApiClients | null>(null);

function useClients(): ApiClients {
  const clients = useContext(ClientsContext);
  if (!clients) throw new Error("useSetupClient/useAuthClient need a ClientsContext provider");
  return clients;
}

export function useSetupClient(): SetupClient {
  return useClients().setup;
}

export function useAuthClient(): AuthClient {
  return useClients().auth;
}
