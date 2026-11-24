import { createContext, useContext } from "react";

import type { FiltersClient } from "./filtersModel.ts";

/**
 * The filters of the mail shown in the mail window (Create Rule From This Message), or
 * null when it has none (sample data, single sign-on…). Provided once in `App`.
 */
export const FiltersClientContext = createContext<FiltersClient | null>(null);

export function useFiltersClient(): FiltersClient | null {
  return useContext(FiltersClientContext);
}
