import type { FieldErrors, WebSetupState } from "./model.ts";

export type Update = (change: (state: WebSetupState) => WebSetupState) => void;

/** What every web setup step receives. */
export interface StepProps {
  state: WebSetupState;
  update: Update;
  /** Errors to show: empty until Continue has been pressed on the step. */
  errors: FieldErrors;
  /** "webmail.example.com": this server's address. */
  host: string;
}
