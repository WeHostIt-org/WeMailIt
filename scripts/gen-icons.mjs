#!/usr/bin/env node
// Writes the desktop and web app icons from the artwork in assets/brand:
// - apps/desktop/src-tauri/icons: icon.png (512 px) and a multi-size icon.ico. The ico's
//   small layers are the flat envelope, which stays readable; 64 px and up are the 3D box.
//   The 32 px layer comes first because Tauri takes the window icon from the first one.
// - web/public/icons: the favicons, the installable web app's icons
//   (web/public/manifest.webmanifest, web/index.html) and the in-app logo (favicon.svg).
//   The maskable icon is the flat envelope at 3/4 size on an opaque square, so that it
//   stays inside the safe zone when the platform cuts its own shape out of it.
// Usage: node scripts/gen-icons.mjs
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync, inflateSync } from "node:zlib";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const brand = join(root, "assets/brand");
const desktopOut = join(root, "apps/desktop/src-tauri/icons");
const webOut = join(root, "web/public/icons");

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

/** The PNG layers of an ico file, by pixel size. */
function icoLayers(file) {
  const layers = new Map();
  for (let i = 0; i < file.readUInt16LE(4); i++) {
    const at = 6 + 16 * i;
    const offset = file.readUInt32LE(at + 12);
    layers.set(file[at] || 256, file.subarray(offset, offset + file.readUInt32LE(at + 8)));
  }
  return layers;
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

/**
 * The maskable icon, drawn from favicon.svg's paths (only M, H, V and z on a 24 unit
 * grid). The first path is the favicon's outer frame, which the full-bleed square replaces.
 */
function maskable(svg, size = 512, unit = 16) {
  const background = "#141414";
  const paths = [...svg.matchAll(/<path fill="(#[0-9a-f]{6})" d="([^"]+)"/g)].slice(1);
  const shapes = paths.map(([, fill, d]) => {
    const rings = [];
    let x = 0;
    let y = 0;
    for (const [, command, args] of d.matchAll(/([MHVz])([^MHVz]*)/g)) {
      const n = args.trim().split(/\s+/).map(Number);
      if (command === "M") rings.push([[(x = n[0]), (y = n[1])]]);
      else if (command === "H") rings.at(-1).push([(x = n[0]), y]);
      else if (command === "V") rings.at(-1).push([x, (y = n[0])]);
    }
    return { fill, rings };
  });
  const inside = (rings, px, py) => {
    let odd = false;
    for (const ring of rings) {
      ring.forEach(([x1, y1], i) => {
        const [x2, y2] = ring[(i + 1) % ring.length];
        if (y1 > py !== y2 > py && px < x1 + ((py - y1) * (x2 - x1)) / (y2 - y1)) odd = !odd;
      });
    }
    return odd;
  };
  const data = Buffer.alloc(size * size * 4);
  const offset = (size - 24 * unit) / 2;
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const px = (x + 0.5 - offset) / unit;
      const py = (y + 0.5 - offset) / unit;
      const fill = shapes.findLast((s) => inside(s.rings, px, py))?.fill ?? background;
      data.set([...Buffer.from(fill.slice(1), "hex"), 255], (y * size + x) * 4);
    }
  }
  return { size, data };
}

const read = (name) => readFileSync(join(brand, name));
const flat = icoLayers(read("favicon.ico"));
const box = decodePng(read("icon-512.png"));

mkdirSync(desktopOut, { recursive: true });
copyFileSync(join(brand, "icon-512.png"), join(desktopOut, "icon.png"));
writeFileSync(
  join(desktopOut, "icon.ico"),
  ico([
    ...[32, 16, 24, 48].map((size) => [size, flat.get(size)]),
    [64, read("icon-64.png")],
    [128, encodePng(resize(box, 128))],
    [256, encodePng(resize(box, 256))],
  ]),
);

mkdirSync(webOut, { recursive: true });
for (const name of ["favicon.ico", "favicon.svg", "icon-192.png", "icon-512.png", "apple-touch-icon.png"]) {
  copyFileSync(join(brand, name), join(webOut, name));
}
writeFileSync(join(webOut, "icon-maskable-512.png"), encodePng(maskable(read("favicon.svg").toString())));
console.log(`wrote icons to ${desktopOut} and ${webOut}`);
