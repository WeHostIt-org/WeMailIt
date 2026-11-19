import { createContext, useContext } from "react";

import type { MailSource } from "./source.ts";

/** The mail data source for the component tree. Provided once in `App`. */
export const MailSourceContext = createContext<MailSource | null>(null);

export function useMailSource(): MailSource {
  const source = useContext(MailSourceContext);
  if (!source) throw new Error("useMailSource needs a MailSourceContext provider");
  return source;
}
