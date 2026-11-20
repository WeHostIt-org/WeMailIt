import { describe, expect, it } from "vitest";

import {
  type Block,
  blocksFromDom,
  blocksFromHtml,
  blocksFromText,
  renderBlocks,
  safeHref,
  toHtml,
  toText,
  withoutFormatting,
} from "./editorModel.ts";

/** Sanitises like a paste: parse, keep the allow-list, build the HTML that is sent. */
const clean = (html: string) => toHtml(blocksFromHtml(html));

describe("the allow-list sanitiser", () => {
  it("keeps the allowed formatting", () => {
    expect(clean("<p><strong>Bold</strong>, <em>italic</em> and <u>underlined</u></p>")).toBe(
      "<div><b>Bold</b>, <i>italic</i> and <u>underlined</u></div>",
    );
    expect(clean("<ul><li>One</li><li>Two</li></ul>")).toBe("<ul><li>One</li><li>Two</li></ul>");
    expect(clean("<ol><li>First</li></ol>")).toBe("<ol><li>First</li></ol>");
    expect(clean("<blockquote>Quoted</blockquote>")).toBe(
      "<blockquote><div>Quoted</div></blockquote>",
    );
  });

  it("drops scripts, styles and their content", () => {
    const html = clean(
      "<p>Hi</p><script>alert(1)</script><style>p{color:red}</style><noscript>x</noscript><template><b>t</b></template>",
    );
    expect(html).toBe("<div>Hi</div>");
    expect(html).not.toMatch(/alert|color|script|style/i);
  });

  it("removes images, frames, forms and event handlers", () => {
    const html = clean(
      '<img src="x" onerror="alert(1)"><p onclick="steal()">Text</p><iframe src="https://evil.example"></iframe><form action="https://evil.example"><input value="v"><button>Go</button></form><svg onload="alert(1)"><text>s</text></svg>',
    );
    expect(html).not.toMatch(/img|onerror|onclick|iframe|form|input|svg|onload|evil|alert/i);
    expect(html).toContain("Text");
  });

  it("keeps only http, https and mailto links and never copies attributes", () => {
    expect(clean('<a href="javascript:alert(1)">Click</a>')).toBe("<div>Click</div>");
    expect(clean('<a href=" JaVaScRiPt:alert(1)">Click</a>')).toBe("<div>Click</div>");
    expect(clean('<a href="data:text/html,<b>x</b>">Data</a>')).toBe("<div>Data</div>");
    expect(clean('<a href="vbscript:x">V</a>')).toBe("<div>V</div>");
    expect(
      clean('<a href="https://example.org/a?b=1&c=2" title="t" style="x" target="_blank">Site</a>'),
    ).toBe('<div><a href="https://example.org/a?b=1&amp;c=2">Site</a></div>');
    expect(clean('<a href="mailto:ada@example.org">Mail</a>')).toBe(
      '<div><a href="mailto:ada@example.org">Mail</a></div>',
    );
  });

  it("escapes text so markup in text stays text", () => {
    const blocks = blocksFromText('<script>alert("x")</script> & more');
    expect(toHtml(blocks)).toBe(
      "<div>&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; more</div>",
    );
  });

  it("drops style and class attributes but reads bold from Google Docs spans", () => {
    const docs =
      '<b style="font-weight:normal;" id="docs-internal-guid-1"><span style="font-weight:700;color:#000">Heavy</span><span style="font-weight:400"> light</span></b>';
    expect(clean(docs)).toBe("<div><b>Heavy</b> light</div>");
  });

  it("flattens very deep nesting to text instead of recursing without end", () => {
    const deep = "<div>".repeat(500) + "Deep" + "</div>".repeat(500);
    expect(toText(blocksFromHtml(deep))).toBe("Deep");
  });

  it("does not run scripts or load images while parsing a paste", () => {
    let ran = false;
    (window as unknown as { __pasted: () => void }).__pasted = () => {
      ran = true;
    };
    blocksFromHtml('<img src="x" onerror="window.__pasted()"><script>window.__pasted()</script>');
    expect(ran).toBe(false);
  });

  it("reads the editor's own DOM through the same allow-list", () => {
    const root = document.createElement("div");
    root.innerHTML = '<div>Hello <b onclick="x()">there</b></div><div><img src="y"></div>';
    expect(toHtml(blocksFromDom(root))).toBe("<div>Hello <b>there</b></div>");
  });

  it("renders the model with DOM nodes, never as HTML", () => {
    const blocks: Block[] = [
      { kind: "paragraph", content: [{ text: "<img src=x onerror=alert(1)>", bold: true }] },
    ];
    const host = document.createElement("div");
    host.append(renderBlocks(document, blocks));
    expect(host.querySelector("img")).toBeNull();
    expect(host.textContent).toBe("<img src=x onerror=alert(1)>");
  });
});

describe("the plain-text alternative", () => {
  it("is always built, with lists, quotes and link addresses", () => {
    const blocks = blocksFromHtml(
      '<p>Hi <a href="https://example.org">the site</a></p><ul><li>One</li><li>Two</li></ul><ol><li>A</li></ol><blockquote>Said</blockquote>',
    );
    expect(toText(blocks)).toBe("Hi the site <https://example.org/>\n- One\n- Two\n1. A\n> Said");
  });

  it("drops formatting for Plain Text mode, keeping a link's address as text", () => {
    const blocks = withoutFormatting(
      blocksFromHtml("<p><b>Bold</b> <a href='https://x.example'>x</a></p>"),
    );
    expect(toHtml(blocks)).toBe("<div>Bold x &lt;https://x.example/&gt;</div>");
  });
});

describe("safeHref", () => {
  it("accepts http, https and mailto and reads a bare host as https", () => {
    expect(safeHref("https://example.org/path")).toBe("https://example.org/path");
    expect(safeHref("http://example.org")).toBe("http://example.org/");
    expect(safeHref("mailto:ada@example.org")).toBe("mailto:ada@example.org");
    expect(safeHref("example.org")).toBe("https://example.org/");
  });

  it("refuses every other scheme, credentials and whitespace", () => {
    expect(safeHref("javascript:alert(1)")).toBeNull();
    expect(safeHref("data:text/html,x")).toBeNull();
    expect(safeHref("file:///etc/passwd")).toBeNull();
    expect(safeHref("https://user:pass@example.org")).toBeNull();
    expect(safeHref("https://exa mple.org")).toBeNull();
    expect(safeHref("")).toBeNull();
  });
});
