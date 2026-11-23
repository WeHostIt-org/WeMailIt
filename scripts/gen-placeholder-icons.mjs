#!/usr/bin/env node
// Generates PLACEHOLDER app icons (a plain rounded square with an envelope mark):
// - apps/desktop/src-tauri/icons: the Tauri shell's icon.png and icon.ico (256 px).
// - web/public/icons: the installable web app's icons (web/public/manifest.webmanifest,
//   web/index.html): 192 and 512 px "any", a 512 px "maskable" one and the 180 px
//   apple-touch-icon. The maskable and Apple icons are opaque squares with the mark inside
//   the central safe zone (the platform cuts its own shape out of them).
// Replace with real brand artwork once the design is approved.
// Usage: node scripts/gen-placeholder-icons.mjs
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync } from "node:zlib";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const outDir = join(root, "apps/desktop/src-tauri/icons");
const webOutDir = join(root, "web/public/icons");
const BG = [0x1f, 0x5f, 0xd1]; // placeholder blue
const FG = [0xff, 0xff, 0xff];
// A maskable icon's mark must stay inside the central circle of 80% diameter; the mark is
// drawn at this scale so that it keeps clear padding inside that circle.
const MASKABLE_SCALE = 0.8;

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

// A simple envelope "V" stroke as the placeholder mark.
function onMark(x, y, size) {
  const m = size * 0.22;
  const top = size * 0.32;
  const inBox = x >= m && x <= size - m && y >= top && y <= size - top;
  const vy = top + (size / 2 - m) * 0.55 - Math.abs(x - size / 2) * 0.55;
  const onV = inBox && Math.abs(y - vy) < size * 0.025;
  const onBorder =
    inBox &&
    (x - m < size * 0.03 || size - m - x < size * 0.03 || y - top < size * 0.03 || size - top - y < size * 0.03);
  return onV || onBorder;
}

function pixel(x, y, size, maskable) {
  if (maskable) {
    // Full-bleed background; the mark scaled down around the centre.
    const c = size / 2;
    const mx = c + (x - c) / MASKABLE_SCALE;
    const my = c + (y - c) / MASKABLE_SCALE;
    return [...(onMark(mx, my, size) ? FG : BG), 255];
  }
  const r = size * 0.2;
  const cx = Math.min(Math.max(x, r), size - r);
  const cy = Math.min(Math.max(y, r), size - r);
  const inside = (x - cx) ** 2 + (y - cy) ** 2 <= r * r;
  if (!inside) return [0, 0, 0, 0];
  return [...(onMark(x, y, size) ? FG : BG), 255];
}

function png(size = 256, maskable = false) {
  const raw = Buffer.alloc((size * 4 + 1) * size);
  for (let y = 0; y < size; y++) {
    raw[y * (size * 4 + 1)] = 0;
    for (let x = 0; x < size; x++) {
      const p = pixel(x + 0.5, y + 0.5, size, maskable);
      raw.set(p, y * (size * 4 + 1) + 1 + x * 4);
    }
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

function ico(pngBuf) {
  const header = Buffer.alloc(6 + 16);
  header.writeUInt16LE(0, 0);
  header.writeUInt16LE(1, 2); // icon
  header.writeUInt16LE(1, 4); // one image
  header[6] = 0; // 256 px
  header[7] = 0;
  header.writeUInt16LE(1, 10); // planes
  header.writeUInt16LE(32, 12); // bpp
  header.writeUInt32LE(pngBuf.length, 14);
  header.writeUInt32LE(22, 18);
  return Buffer.concat([header, pngBuf]);
}

mkdirSync(outDir, { recursive: true });
const p = png();
writeFileSync(join(outDir, "icon.png"), p);
writeFileSync(join(outDir, "icon.ico"), ico(p));
console.log(`wrote placeholder icons to ${outDir}`);

mkdirSync(webOutDir, { recursive: true });
writeFileSync(join(webOutDir, "icon-192.png"), png(192));
writeFileSync(join(webOutDir, "icon-512.png"), png(512));
writeFileSync(join(webOutDir, "icon-maskable-512.png"), png(512, true));
writeFileSync(join(webOutDir, "apple-touch-icon.png"), png(180, true));
console.log(`wrote placeholder icons to ${webOutDir}`);
