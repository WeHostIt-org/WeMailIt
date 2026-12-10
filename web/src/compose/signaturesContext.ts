import { createContext } from "react";

import type { SignatureStore } from "../api/signatures.ts";

/** The signatures and templates of the person (Settings → Signatures); null: none here. */
export const SignatureStoreContext = createContext<SignatureStore | null>(null);

/** Opens Settings at Signatures or Templates; null where Settings has no such page. */
export const SignatureSettingsContext = createContext<
  ((page: "signatures" | "templates") => void) | null
>(null);
