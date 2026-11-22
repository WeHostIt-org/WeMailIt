import { describe, expect, it } from "vitest";

import { FAKE_LIMITS } from "./fake.ts";
import { sharedLimits } from "./sharedLimits.ts";
import type { MailLimits } from "./types.ts";

describe("the shared limits", () => {
  it("asks once for every caller, also while the request is under way", async () => {
    let asked = 0;
    const load = sharedLimits({
      limits: () => {
        asked += 1;
        return Promise.resolve(FAKE_LIMITS);
      },
    });
    const [a, b] = await Promise.all([load(), load()]);
    expect(await load()).toEqual(FAKE_LIMITS);
    expect(a).toBe(b);
    expect(asked).toBe(1);
  });

  it("asks again after a failure instead of keeping it", async () => {
    let asked = 0;
    const load = sharedLimits({
      limits: (): Promise<MailLimits> => {
        asked += 1;
        return asked === 1 ? Promise.reject(new Error("offline")) : Promise.resolve(FAKE_LIMITS);
      },
    });
    await expect(load()).rejects.toThrow("offline");
    expect(await load()).toEqual(FAKE_LIMITS);
    expect(await load()).toEqual(FAKE_LIMITS);
    expect(asked).toBe(2);
  });
});
