/**
 * Signing out was put to a question first (unsaved changes, "Discard Your Changes?"): the
 * menu that asked goes back to how it was, without an error; the question decides.
 */
export class LeaveCancelled extends Error {
  constructor() {
    super("Waiting for the answer to Discard Your Changes?");
    this.name = "LeaveCancelled";
  }
}
