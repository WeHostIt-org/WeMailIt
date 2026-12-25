#!/usr/bin/env node
// Writes the desktop and web app icons, all the 3D box, from the artwork in assets/brand:
// - apps/desktop/src-tauri/icons: icon.png (512 px) and a multi-size icon.ico. The 32 px
//   layer comes first because Tauri takes the window icon from the first one.
// - web/public/icons: favicon.ico, the in-app logo (icon-64.png) and the installable web
//   app's icons (web/public/manifest.webmanifest, web/index.html). The maskable and the
//   Apple icon have the box on an opaque square, because the platform cuts its own shape
//   out of them; the box stays inside the maskable icon's safe zone.
// The artwork is drawn on a 64 px grid: it is enlarged with sharp pixels, and below 64 px
// each pixel is the average of what it covers.
// Usage: node scripts/gen-icons.mjs
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync, inflateSync } from "node:zlib";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const brand = join(root, "assets/brand");
const desktopOut = join(root, "apps/desktop/src-tauri/icons");
const webOut = join(root, "web/public/icons");
/** Behind the box on the maskable and Apple icons: the manifest's background_color. */
const SQUARE = "#f3f5f7";

function crc32(buf) {
  let c = ~0;
  for (const b of buf) {
    c ^= b;
    for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (0xedb88320 & -(c & 1));
  }
  return ~c >>> 0;
}

function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const td = Buffer.concat([Buffer.from(type, "ascii"), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(td));
  return Buffer.concat([len, td, crc]);
}

/** A square 8-bit RGBA image as a PNG file. */
function encodePng({ size, data }) {
  const stride = size * 4;
  const raw = Buffer.alloc((stride + 1) * size);
  for (let y = 0; y < size; y++) data.copy(raw, y * (stride + 1) + 1, y * stride, (y + 1) * stride);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

/** Reads a square, non-interlaced 8-bit RGBA PNG (what the artwork is exported as). */
function decodePng(file) {
  const size = file.readUInt32BE(16);
  if (file.readUInt32BE(20) !== size || file[24] !== 8 || file[25] !== 6 || file[28] !== 0) {
    throw new Error("expected a square, non-interlaced 8-bit RGBA PNG");
  }
  const idat = [];
  for (let at = 8; at < file.length; at += 12 + file.readUInt32BE(at)) {
    if (file.toString("ascii", at + 4, at + 8) === "IDAT") {
      idat.push(file.subarray(at + 8, at + 8 + file.readUInt32BE(at)));
    }
  }
  const raw = inflateSync(Buffer.concat(idat));
  const stride = size * 4;
  const data = Buffer.alloc(stride * size);
  for (let y = 0; y < size; y++) {
    const filter = raw[y * (stride + 1)];
    for (let x = 0; x < stride; x++) {
      const a = x >= 4 ? data[y * stride + x - 4] : 0;
      const b = y > 0 ? data[(y - 1) * stride + x] : 0;
      const c = x >= 4 && y > 0 ? data[(y - 1) * stride + x - 4] : 0;
      const p = a + b - c;
      const [pa, pb, pc] = [Math.abs(p - a), Math.abs(p - b), Math.abs(p - c)];
      const paeth = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      const add = [0, a, b, (a + b) >> 1, paeth][filter];
      data[y * stride + x] = (raw[y * (stride + 1) + 1 + x] + add) & 0xff;
    }
  }
  return { size, data };
}

/** Nearest-neighbour resize, which keeps pixel art sharp. */
function resize(image, size) {
  const data = Buffer.alloc(size * size * 4);
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const sx = Math.floor(((x + 0.5) * image.size) / size);
      const sy = Math.floor(((y + 0.5) * image.size) / size);
      const from = (sy * image.size + sx) * 4;
      image.data.copy(data, (y * size + x) * 4, from, from + 4);
    }
  }
  return { size, data };
}

/** Shrinks an image: each pixel is the average of the area it covers. */
function shrink(image, size) {
  const scale = image.size / size;
  const data = Buffer.alloc(size * size * 4);
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const sum = [0, 0, 0, 0];
      for (let sy = Math.floor(y * scale); sy < (y + 1) * scale; sy++) {
        const h = Math.min(sy + 1, (y + 1) * scale) - Math.max(sy, y * scale);
        for (let sx = Math.floor(x * scale); sx < (x + 1) * scale; sx++) {
          const area = h * (Math.min(sx + 1, (x + 1) * scale) - Math.max(sx, x * scale));
          const at = (sy * image.size + sx) * 4;
          const alpha = area * image.data[at + 3];
          for (let i = 0; i < 3; i++) sum[i] += alpha * image.data[at + i];
          sum[3] += alpha;
        }
      }
      const colour = sum.slice(0, 3).map((v) => (sum[3] ? Math.round(v / sum[3]) : 0));
      data.set([...colour, Math.round(sum[3] / scale ** 2)], (y * size + x) * 4);
    }
  }
  return { size, data };
}

/** The image centred on an opaque square, for platforms that cut out their own shape. */
function onSquare(image, size) {
  const data = Buffer.alloc(size * size * 4);
  const background = [...Buffer.from(SQUARE.slice(1), "hex")];
  const offset = (size - image.size) / 2;
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const [ix, iy] = [x - offset, y - offset];
      const inside = ix >= 0 && iy >= 0 && ix < image.size && iy < image.size;
      const from = (iy * image.size + ix) * 4;
      const alpha = inside ? image.data[from + 3] / 255 : 0;
      const pixel = background.map((b, i) =>
        Math.round(b * (1 - alpha) + (inside ? image.data[from + i] * alpha : 0)),
      );
      data.set([...pixel, 255], (y * size + x) * 4);
    }
  }
  return { size, data };
}

function ico(layers) {
  const header = Buffer.alloc(6 + 16 * layers.length);
  header.writeUInt16LE(1, 2); // icon
  header.writeUInt16LE(layers.length, 4);
  let offset = header.length;
  layers.forEach(([size, png], i) => {
    const at = 6 + 16 * i;
    header[at] = header[at + 1] = size % 256; // 0 means 256
    header.writeUInt16LE(1, at + 4); // planes
    header.writeUInt16LE(32, at + 6); // bpp
    header.writeUInt32LE(png.length, at + 8);
    header.writeUInt32LE(offset, at + 12);
    offset += png.length;
  });
  return Buffer.concat([header, ...layers.map(([, png]) => png)]);
}

const read = (name) => readFileSync(join(brand, name));
const box = decodePng(read("icon-512.png"));
const small = (size) => [size, encodePng(shrink(box, size))];

mkdirSync(desktopOut, { recursive: true });
copyFileSync(join(brand, "icon-512.png"), join(desktopOut, "icon.png"));
writeFileSync(
  join(desktopOut, "icon.ico"),
  ico([
    ...[32, 16, 24, 48].map(small),
    [64, read("icon-64.png")],
    [128, encodePng(resize(box, 128))],
    [256, encodePng(resize(box, 256))],
  ]),
);

mkdirSync(webOut, { recursive: true });
for (const name of ["icon-64.png", "icon-192.png", "icon-512.png"]) {
  copyFileSync(join(brand, name), join(webOut, name));
}
writeFileSync(join(webOut, "favicon.ico"), ico([16, 24, 32, 48].map(small)));
// 5 px (2 px) for each of the box's own pixels, so they stay sharp.
writeFileSync(join(webOut, "icon-maskable-512.png"), encodePng(onSquare(resize(box, 320), 512)));
writeFileSync(join(webOut, "apple-touch-icon.png"), encodePng(onSquare(resize(box, 128), 180)));
console.log(`wrote icons to ${desktopOut} and ${webOut}`);
