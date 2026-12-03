// Pictures in the text while writing: the checks made on this device before a picture goes
// in (pictures-in-mail.html, decisions 10 to 14) and how the text holds one.

import { describe, expect, it } from "vitest";

import {
  blocksFromDom,
  blocksFromHtml,
  type Block,
  pictureText,
  renderBlocks,
  toHtml,
  toText,
  withoutFormatting,
  withoutPictures,
} from "./editorModel.ts";
import {
  checkPictureBytes,
  checkPictureFile,
  descriptionFromName,
  headerSize,
  isLargePhoto,
  jpegOrientation,
  newContentId,
  pictureFromDataUrl,
  shownSize,
  smallerSize,
} from "./inlinePictures.ts";

/** A PNG header for a picture of `w` × `h` pixels. */
function pngBytes(w: number, h: number, extra = 0): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(33 + extra);
  out.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
  const view = new DataView(out.buffer);
  view.setUint32(16, w);
  view.setUint32(20, h);
  return out;
}

/** A JPEG with one SOF0 segment after an APP0. */
function jpegBytes(w: number, h: number): Uint8Array {
  const app0 = [0xff, 0xe0, 0x00, 0x10, ...new Array<number>(14).fill(0)];
  const sof = [0xff, 0xc0, 0x00, 0x11, 8, h >> 8, h & 255, w >> 8, w & 255, 3];
  return Uint8Array.from([0xff, 0xd8, ...app0, ...sof, ...new Array<number>(20).fill(0)]);
}

/** A JPEG whose Exif block turns it (`orientation`), with its SOF after it. */
function turnedJpeg(w: number, h: number, orientation: number): Uint8Array<ArrayBuffer> {
  // Big-endian TIFF: IFD0 at 8, one entry: Orientation (0x0112), SHORT, 1, value.
  const tiff = [0x4d, 0x4d, 0, 42, 0, 0, 0, 8, 0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1];
  tiff.push(0, orientation, 0, 0, 0, 0, 0, 0);
  const payload = [0x45, 0x78, 0x69, 0x66, 0, 0, ...tiff];
  const app1 = [0xff, 0xe1, (payload.length + 2) >> 8, (payload.length + 2) & 255, ...payload];
  const sof = [0xff, 0xc0, 0x00, 0x11, 8, h >> 8, h & 255, w >> 8, w & 255, 3];
  return Uint8Array.from([0xff, 0xd8, ...app1, ...sof, ...new Array<number>(20).fill(0)]);
}

/** A WebP header (`VP8X`) with the given flags and a 2 × 2 canvas. */
function webpHeader(flags: number): Uint8Array {
  const b = new Uint8Array(30);
  b.set([0x52, 0x49, 0x46, 0x46, 22, 0, 0, 0, 0x57, 0x45, 0x42, 0x50]);
  b.set([0x56, 0x50, 0x38, 0x58, 10, 0, 0, 0, flags], 12);
  b.set([1, 0, 0, 1, 0, 0], 24);
  return b;
}

function base64(bytes: Uint8Array): string {
  let s = "";
  for (const b of bytes) s += String.fromCharCode(b);
  return btoa(s);
}

const ID = "0123456789abcdef0123456789abcdef@wemailit";

describe("checking a picture before it goes in the text", () => {
  it("reads the size from the header of PNG, GIF, JPEG and WebP without decoding", () => {
    expect(headerSize(pngBytes(800, 600), "image/png")).toEqual({ width: 800, height: 600 });
    const gif = Uint8Array.from([0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x40, 0x01, 0xf0, 0x00]);
    expect(headerSize(gif, "image/gif")).toEqual({ width: 320, height: 240 });
    expect(headerSize(jpegBytes(4032, 3024), "image/jpeg")).toEqual({ width: 4032, height: 3024 });
    const webp = new Uint8Array(30);
    webp.set([0x52, 0x49, 0x46, 0x46, 0, 0, 0, 0, 0x57, 0x45, 0x42, 0x50]);
    webp.set([0x56, 0x50, 0x38, 0x58], 12);
    webp.set([0x7f, 0x07, 0x00, 0x37, 0x04, 0x00], 24); // 1920 × 1080, minus one each
    expect(headerSize(webp, "image/webp")).toEqual({ width: 1920, height: 1080 });
    // A cut header says nothing.
    expect(headerSize(pngBytes(1, 1).subarray(0, 20), "image/png")).toBeNull();
  });

  it("decides the type by the bytes: other files are attached instead", async () => {
    const svg = new File(["<svg xmlns='http://www.w3.org/2000/svg'/>"], "logo.png", {
      type: "image/png",
    });
    expect(await checkPictureFile(svg)).toEqual({ kind: "notPicture" });
    const heic = new File([new Uint8Array([0, 0, 0, 24, 0x66, 0x74, 0x79, 0x70])], "a.heic");
    expect(await checkPictureFile(heic)).toEqual({ kind: "notPicture" });
    const png = new File([pngBytes(640, 480)], "beach.png");
    expect(await checkPictureFile(png)).toEqual({
      kind: "picture",
      type: "image/png",
      width: 640,
      height: 480,
    });
  });

  it("refuses a picture too large to handle before anything decodes it", async () => {
    const wide = await checkPictureFile(new File([pngBytes(20000, 10)], "wide.png"));
    expect(wide.kind).toBe("tooLarge");
    const many = await checkPictureFile(new File([pngBytes(12000, 12000)], "many.png"));
    expect(many.kind).toBe("tooLarge");
    expect(many.kind === "tooLarge" ? many.reason : "").toMatch(/100 million/);
  });

  it("reads a phone's portrait photo the way it is shown, not the way it is stored", async () => {
    const portrait = turnedJpeg(4032, 3024, 6);
    expect(jpegOrientation(portrait)).toBe(6);
    expect(headerSize(portrait, "image/jpeg")).toEqual({ width: 4032, height: 3024 });
    expect(shownSize(portrait, "image/jpeg")).toEqual({ width: 3024, height: 4032 });
    expect(jpegOrientation(jpegBytes(10, 10))).toBe(1);
    expect(await checkPictureFile(new File([portrait], "IMG_1.jpg"))).toMatchObject({
      width: 3024,
      height: 4032,
    });
    // Made smaller from the shown size: the shape is kept.
    expect(smallerSize(3024, 4032)).toEqual({ width: 1536, height: 2048 });
    expect(smallerSize(800, 600)).toEqual({ width: 800, height: 600 });
  });

  it("never lets a moving WebP or a picture of unknown size into the text", () => {
    expect(checkPictureBytes(webpHeader(0x02))).toMatchObject({
      kind: "tooLarge",
      reason: expect.stringMatching(/moving WebP/) as unknown,
    });
    expect(checkPictureBytes(webpHeader(0))).toMatchObject({ kind: "picture", width: 2 });
    // A JPEG whose frame header cannot be found: refused, never decoded in the page.
    const blind = Uint8Array.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0, 0, 0, 0, 0, 0]);
    expect(checkPictureBytes(blind)).toEqual({
      kind: "tooLarge",
      reason: "Its size in pixels could not be read.",
    });
  });

  it("reads a picture carried inside pasted content from its own bytes", () => {
    const p = pictureFromDataUrl(`data:image/png;base64,${base64(pngBytes(40, 30))}`);
    expect(p).toMatchObject({ type: "image/png", width: 40, height: 30, size: 33 });
    expect(p?.url?.startsWith("data:image/png;base64,")).toBe(true);
    expect(p?.id).toMatch(/^[0-9a-f]{32}@wemailit$/);
    // Declared as PNG but SVG inside, or not base64: never.
    const svg = btoa("<svg xmlns='http://www.w3.org/2000/svg'/>");
    expect(pictureFromDataUrl(`data:image/png;base64,${svg}`)).toBeNull();
    expect(pictureFromDataUrl("data:image/png,%89PNG")).toBeNull();
    expect(pictureFromDataUrl("https://example.org/a.png")).toBeNull();
  });

  it("asks about photos over 2 MB or 2560 pixels a side", () => {
    expect(isLargePhoto({ size: 2 * 1024 * 1024 + 1, width: 100, height: 100 })).toBe(true);
    expect(isLargePhoto({ size: 1000, width: 2561, height: 100 })).toBe(true);
    expect(isLargePhoto({ size: 1000, width: 2560, height: 2560 })).toBe(false);
  });

  it("starts the description from a file name that is words, never a camera's name", () => {
    expect(descriptionFromName("beach_at-dusk.jpg")).toBe("Beach at dusk");
    expect(descriptionFromName("IMG_2041.HEIC")).toBe("");
    expect(descriptionFromName("DSC01234.jpg")).toBe("");
    expect(descriptionFromName("Screenshot 2026-11-30 at 10.02.11.png")).toBe("");
    expect(descriptionFromName("20261130_101500.jpg")).toBe("");
  });

  it("makes a random Content-ID at WeMailIt's own domain", () => {
    const a = newContentId();
    expect(a).toMatch(/^[0-9a-f]{32}@wemailit$/);
    expect(newContentId()).not.toBe(a);
  });
});

describe("a picture in the text", () => {
  const picture: Block = { kind: "picture", id: ID, alt: 'Beach "at" <dusk>', size: "medium" };

  it("is sent as an img naming its cid:, never wider than the text, the description escaped", () => {
    const html = toHtml([picture], () => 300);
    expect(html).toBe(
      `<div><img src="cid:${ID}" alt="Beach &quot;at&quot; &lt;dusk&gt;" width="300" class="pic--medium" style="max-width:100%;height:auto"></div>`,
    );
    // Opened again, a picture narrower than its size keeps the size chosen.
    expect(blocksFromHtml(html, { known: () => true })).toEqual([picture]);
    // Original asks for no width; the size never makes a picture larger than it is.
    expect(toHtml([{ ...picture, size: "original" }])).not.toContain("width=");
    expect(toHtml([{ ...picture, size: "large" }], () => 2000)).toContain('width="640"');
  });

  it("reads as its description in plain text", () => {
    expect(toText([picture])).toBe('[Picture: Beach "at" <dusk>]');
    expect(pictureText("")).toBe("[Picture]");
    expect(withoutFormatting(withoutPictures([picture]))).toEqual([
      { kind: "paragraph", content: [{ text: '[Picture: Beach "at" <dusk>]' }] },
    ]);
  });

  it("comes back from HTML only when it is one of the draft's own pictures", () => {
    const html = `<p>Hi</p><img src="cid:${ID}" alt="Beach" width="200"><img src="https://tracker.example/p.gif"><img src="cid:other@example.org">`;
    expect(blocksFromHtml(html)).toEqual([{ kind: "paragraph", content: [{ text: "Hi" }] }]);
    expect(blocksFromHtml(html, { known: (id) => id === ID })).toEqual([
      { kind: "paragraph", content: [{ text: "Hi" }] },
      { kind: "picture", id: ID, alt: "Beach", size: "small" },
    ]);
  });

  it("keeps pictures in pasted content and leaves out only the internet's (decision 15)", () => {
    const inside = `data:image/png;base64,${base64(pngBytes(4, 4))}`;
    const html = `<p>A</p><img src="${inside}" alt="Chart"><img data-picture="${ID}" src="data:image/png;base64,AAAA" alt="Mine"><img src="https://tracker.example/p.gif"><img src="//cdn.example/x.png"><img src="file:///C:/clip.png">`;
    let remote = 0;
    let other = 0;
    const adopted: string[] = [];
    const blocks = blocksFromHtml(html, {
      known: (id) => id === ID,
      adopt: (src) => {
        adopted.push(src);
        return "fedcba9876543210fedcba9876543210@wemailit";
      },
      dropped: (isRemote) => {
        if (isRemote) remote += 1;
        else other += 1;
      },
    });
    expect(blocks).toEqual([
      { kind: "paragraph", content: [{ text: "A" }] },
      {
        kind: "picture",
        id: "fedcba9876543210fedcba9876543210@wemailit",
        alt: "Chart",
        size: "original",
      },
      // The composer's own picture, copied or cut and pasted: the same picture.
      { kind: "picture", id: ID, alt: "Mine", size: "original" },
    ]);
    expect(adopted).toEqual([inside]);
    expect([remote, other]).toEqual([2, 1]);
  });

  it("never keeps a picture inside a list item: the list ends there and goes on after", () => {
    const html = `<ul><li>One</li><li>Two<div class="pic-line"><img data-picture="${ID}" alt="P"></div></li><li>Three</li></ul>`;
    expect(blocksFromHtml(html, { known: () => true })).toEqual([
      { kind: "bullets", items: [[{ text: "One" }], [{ text: "Two" }]] },
      { kind: "picture", id: ID, alt: "P", size: "original" },
      { kind: "bullets", items: [[{ text: "Three" }]] },
    ]);
    // Inside a quote it stays inside the quote.
    expect(
      blocksFromHtml(`<blockquote><div>Q</div><img data-picture="${ID}" alt=""></blockquote>`, {
        known: () => true,
      }),
    ).toEqual([
      {
        kind: "quote",
        children: [
          { kind: "paragraph", content: [{ text: "Q" }] },
          { kind: "picture", id: ID, alt: "", size: "original" },
        ],
      },
    ]);
  });

  it("is shown in the editor only from a data: URL, and read back from it", () => {
    const shown = renderBlocks(document, [picture], () => "https://tracker.example/p.gif");
    const img = shown.querySelector("img");
    expect(img?.getAttribute("src")).toBeNull();
    expect(img?.getAttribute("data-picture")).toBe(ID);
    const div = document.createElement("div");
    div.appendChild(renderBlocks(document, [picture], () => "data:image/png;base64,AAAA"));
    expect(div.querySelector("img")?.getAttribute("src")).toBe("data:image/png;base64,AAAA");
    expect(blocksFromDom(div, { known: () => true })).toEqual([picture]);
    // Without the draft's pictures the editor's own picture is dropped too.
    expect(blocksFromDom(div)).toEqual([]);
  });
});
