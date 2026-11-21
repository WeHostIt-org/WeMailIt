#!/usr/bin/env node
// Generates PLACEHOLDER app icons for the Tauri shell (a plain rounded square).
// Replace with real brand artwork once the design is approved.
// Usage: node scripts/gen-placeholder-icons.mjs
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync } from "node:zlib";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const outDir = join(root, "apps/desktop/src-tauri/icons");
const SIZE = 256;
const BG = [0x1f, 0x5f, 0xd1]; // placeholder blue
const FG = [0xff, 0xff, 0xff];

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

function pixel(x, y) {
  const r = SIZE * 0.2;
  const cx = Math.min(Math.max(x, r), SIZE - r);
  const cy = Math.min(Math.max(y, r), SIZE - r);
  const inside = (x - cx) ** 2 + (y - cy) ** 2 <= r * r;
  if (!inside) return [0, 0, 0, 0];
  // A simple envelope "V" stroke as the placeholder mark.
  const m = SIZE * 0.22;
  const top = SIZE * 0.32;
  const inBox = x >= m && x <= SIZE - m && y >= top && y <= SIZE - top;
  const vy = top + (SIZE / 2 - m) * 0.55 - Math.abs(x - SIZE / 2) * 0.55;
  const onV = inBox && Math.abs(y - vy) < SIZE * 0.025;
  const onBorder =
    inBox &&
    (x - m < SIZE * 0.03 || SIZE - m - x < SIZE * 0.03 || y - top < SIZE * 0.03 || SIZE - top - y < SIZE * 0.03);
  return [...(onV || onBorder ? FG : BG), 255];
}

function png() {
  const raw = Buffer.alloc((SIZE * 4 + 1) * SIZE);
  for (let y = 0; y < SIZE; y++) {
    raw[y * (SIZE * 4 + 1)] = 0;
    for (let x = 0; x < SIZE; x++) {
      const p = pixel(x + 0.5, y + 0.5);
      raw.set(p, y * (SIZE * 4 + 1) + 1 + x * 4);
    }
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(SIZE, 0);
  ihdr.writeUInt32BE(SIZE, 4);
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
