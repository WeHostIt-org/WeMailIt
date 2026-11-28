import { createContext, useContext } from "react";

import type { VacationClient } from "./vacationModel.ts";

/**
 * The vacation reply of the mail shown in the mail window (its bar, the status bar line
 * and the Settings tag), or null when it has none (sample data, single sign-on…).
 * Provided once in `App`.
 */
export const VacationClientContext = createContext<VacationClient | null>(null);

export function useVacationClient(): VacationClient | null {
  return useContext(VacationClientContext);
}
