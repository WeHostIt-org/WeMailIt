// The drafts styles use the design tokens only: no hard-coded fallback sizes, and every
// token they name is defined.

import { describe, expect, it } from "vitest";

import mailCss from "../mail/mail.css?raw";
import themeCss from "../styles/themes/night-field.css?raw";
import tokensCss from "../styles/tokens.css?raw";
import composerCss from "./composer.css?raw";

const defined = new Set([...(tokensCss + themeCss).matchAll(/(--[\w-]+)\s*:/g)].map((m) => m[1]));

/** The declarations of `selector` (its first rule). */
function rule(css: string, selector: string): string {
  const at = css.indexOf(`${selector} {`);
  expect(at, selector).toBeGreaterThanOrEqual(0);
  return css.slice(at, css.indexOf("}", at));
}

describe("the drafts styles", () => {
  it("never give a token a hard-coded fallback", () => {
    for (const css of [composerCss, mailCss]) expect(css).not.toMatch(/var\(--[\w-]+\s*,/);
  });

  it("name only tokens that exist", () => {
    const rules = [
      rule(composerCss, ".close-lines"),
      rule(composerCss, ".orig-lines"),
      rule(composerCss, ".link-row .link-btn"),
      rule(mailCss, ".tag.tag-sent"),
      rule(mailCss, ".tag.tag-sent.tag-warn"),
    ];
    for (const r of rules)
      for (const [, name] of r.matchAll(/var\((--[\w-]+)\)/g)) expect(defined, r).toContain(name);
    expect(rule(composerCss, ".close-lines")).toContain("gap: var(--space-2)");
  });
});
