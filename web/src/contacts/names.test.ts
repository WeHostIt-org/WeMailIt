import { describe, expect, it } from "vitest";

import vectorsText from "../../../crates/wemailit-core/src/contacts/fold_vectors.json?raw";

import {
  addressKey,
  fold,
  initialsOf,
  labelText,
  letterOf,
  lookAlikeText,
  looksLikeAddress,
  mixesAlphabets,
  nameKey,
  senderLabel,
  withoutHidden,
  wordsStart,
} from "./names.ts";

describe("fold and nameKey", () => {
  it("ignore case, spaces and accents", () => {
    expect(fold("  Zoë   MÜLLER ")).toBe("zoe muller");
    expect(nameKey("Mira Okafor")).toBe(nameKey("mira  OKAFOR"));
    expect(nameKey("Mira Okafor")).toBe(nameKey("MiraOkafor"));
    expect(nameKey("José Núñez")).toBe("josenunez");
    expect(nameKey("Ana Lima")).not.toBe(nameKey("Ana Lim"));
  });

  it("fold letters without a base letter", () => {
    expect(fold("Straße")).toBe("strasse");
    expect(fold("Ærø")).toBe("aero");
    expect(fold("Œuvre Łódź")).toBe("oeuvre lodz");
    expect(fold("Þór")).toBe("thor");
  });

  it("drop hidden characters", () => {
    expect(nameKey("Mi​ra Oka‍for")).toBe(nameKey("Mira Okafor"));
    expect(withoutHidden("a­b﻿c‮d")).toBe("abcd");
    expect(fold("​")).toBe("");
  });

  it("compare addresses trimmed and in lower case", () => {
    expect(addressKey(" Mira@Okafor.Example ")).toBe("mira@okafor.example");
  });

  it("match word starts only", () => {
    expect(wordsStart("Mira Okafor", "oka")).toBe(true);
    expect(wordsStart("Mira Okafor", "mi ok")).toBe(true);
    expect(wordsStart("Mira Okafor", "ira")).toBe(false);
    expect(wordsStart("daniel@berg.example", "berg")).toBe(true);
    expect(wordsStart("Zoë", "zoe")).toBe(true);
    expect(wordsStart("anything", "  ")).toBe(false);
  });
});

describe("mixesAlphabets", () => {
  it("finds a Cyrillic or Greek letter in a Latin word", () => {
    expect(mixesAlphabets("Pаypal")).toBe(true); // Cyrillic а
    expect(mixesAlphabets("Mira Οkafor")).toBe(true); // Greek Ο
    expect(mixesAlphabets("Gοogle")).toBe(true); // Greek ο
  });

  it("leaves names in one alphabet alone", () => {
    expect(mixesAlphabets("Mira Okafor")).toBe(false);
    expect(mixesAlphabets("Анна Петрова")).toBe(false);
    expect(mixesAlphabets("Νίκος")).toBe(false);
    expect(mixesAlphabets("Zoë Müller")).toBe(false);
  });

  it("leaves words in different alphabets side by side alone", () => {
    expect(mixesAlphabets("Anna Петрова")).toBe(false);
  });

  it("is not fooled by a hidden character between the letters", () => {
    expect(mixesAlphabets("P​аypal")).toBe(true);
  });
});

describe("looksLikeAddress", () => {
  it("finds names that look like an address", () => {
    expect(looksLikeAddress("support@example.com")).toBe(true);
    expect(looksLikeAddress("support＠example.com")).toBe(true);
    expect(looksLikeAddress("support@​example.com")).toBe(true);
    expect(looksLikeAddress("Mira Okafor")).toBe(false);
    expect(looksLikeAddress("@home")).toBe(false);
  });
});

describe("senderLabel", () => {
  const address = "mira@lookalike.example";

  it("shows the saved name of a saved address", () => {
    expect(senderLabel(address, "M.", { saved: { name: "Mira Okafor" } })).toEqual({
      text: "Mira Okafor",
      address: null,
      saved: true,
      warning: null,
    });
  });

  it("shows the address of a saved contact without a name", () => {
    expect(senderLabel(address, "Someone", { saved: { name: " " } })).toMatchObject({
      text: address,
      saved: true,
      warning: null,
    });
  });

  it("shows the real address when the name is a contact's but the address is not", () => {
    const label = senderLabel(address, "mira okafor", {
      saved: null,
      nameClash: { name: "Mira Okafor" },
    });
    expect(label).toEqual({
      text: address,
      address,
      saved: false,
      warning: { kind: "contactName", contactName: "Mira Okafor" },
    });
    expect(lookAlikeText(label.warning ?? { kind: "addressName" })).toBe(
      "Uses the name of your contact Mira Okafor, from an address not saved for them.",
    );
  });

  it("does not flag a name that is the address itself", () => {
    expect(senderLabel(address, "MIRA@lookalike.example", null)).toMatchObject({
      text: "MIRA@lookalike.example",
      warning: null,
    });
  });

  it("flags a name that looks like a different address", () => {
    expect(senderLabel("noreply@lookalike.example", "support@example.com", null)).toEqual({
      text: "noreply@lookalike.example",
      address: "noreply@lookalike.example",
      saved: false,
      warning: { kind: "addressName" },
    });
  });

  it("flags a name that mixes alphabets", () => {
    expect(senderLabel(address, "Pаypal Support", null)).toMatchObject({
      text: address,
      address,
      warning: { kind: "mixedAlphabets" },
    });
  });

  it("shows a plain name as given", () => {
    expect(senderLabel(address, "Mira Okafor", { saved: null, nameClash: null })).toEqual({
      text: "Mira Okafor",
      address: null,
      saved: false,
      warning: null,
    });
  });

  it("shows the address when there is no name", () => {
    expect(senderLabel(address, null, null).text).toBe(address);
    expect(senderLabel(address, " ​ ", null)).toMatchObject({ text: address, warning: null });
  });
});

describe("small helpers", () => {
  it("letters, initials and labels", () => {
    expect(letterOf("Émile")).toBe("E");
    expect(letterOf("8th Floor")).toBe("#");
    expect(initialsOf("Mira Okafor")).toBe("MO");
    expect(initialsOf("zoe@mueller.example")).toBe("ZE");
    expect(initialsOf("")).toBe("#");
    expect(labelText({ kind: "work" })).toBe("Work");
    expect(labelText({ kind: "custom", custom: "Projects" })).toBe("Projects");
    expect(labelText({ kind: "custom", custom: " " })).toBe("Other");
    expect(labelText(null)).toBeNull();
  });
});

describe("the fold matches the engine", () => {
  // The engine's own test vectors (crates/wemailit-core/src/contacts/fold_vectors.json).
  const vectors = JSON.parse(vectorsText) as {
    input: string;
    nameKey: string;
    letter: string;
    note: string;
  }[];
  it("has vectors", () => {
    expect(vectors.length).toBeGreaterThan(10);
  });
  for (const v of vectors) {
    it(v.note, () => {
      expect(nameKey(v.input)).toBe(v.nameKey);
      expect(letterOf(v.input)).toBe(v.letter);
    });
  }
});
