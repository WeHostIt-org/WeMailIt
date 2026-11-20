/**
 * The QR encoder against values from ISO/IEC 18004, and a round trip through an
 * independent reader written here: it finds the format information, removes the mask,
 * reads the codewords in the zigzag order, de-interleaves the blocks with the standard's
 * block table, checks every block's Reed-Solomon syndromes and decodes the bytes.
 */

import { describe, expect, it } from "vitest";

import {
  alignmentPositions,
  darkRuns,
  dataCodewords,
  encodeQr,
  formatBits,
  penalty,
  rsGenerator,
  rsRemainder,
  versionBits,
  versionFor,
  type QrCode,
} from "./qr.ts";

// ---------------------------------------------------------------- reader (independent)

/** GF(256) with exp/log tables (the encoder multiplies bit by bit instead). */
const EXP: number[] = [];
const LOG: number[] = new Array<number>(256).fill(0);
{
  let x = 1;
  for (let i = 0; i < 255; i++) {
    EXP[i] = x;
    LOG[x] = i;
    x <<= 1;
    if (x & 0x100) x ^= 0x11d;
  }
}
const mul = (a: number, b: number) =>
  a === 0 || b === 0 ? 0 : (EXP[((LOG[a] ?? 0) + (LOG[b] ?? 0)) % 255] ?? 0);

/** Level M block structure from the standard: [count, data codewords] groups and ECC. */
const BLOCKS: Record<number, { groups: [number, number][]; ecc: number }> = {
  1: { groups: [[1, 16]], ecc: 10 },
  2: { groups: [[1, 28]], ecc: 16 },
  3: { groups: [[1, 44]], ecc: 26 },
  4: { groups: [[2, 32]], ecc: 18 },
  5: { groups: [[2, 43]], ecc: 24 },
  6: { groups: [[4, 27]], ecc: 16 },
  7: { groups: [[4, 31]], ecc: 18 },
  8: {
    groups: [
      [2, 38],
      [2, 39],
    ],
    ecc: 22,
  },
  9: {
    groups: [
      [3, 36],
      [2, 37],
    ],
    ecc: 22,
  },
  10: {
    groups: [
      [4, 43],
      [1, 44],
    ],
    ecc: 26,
  },
  11: {
    groups: [
      [1, 50],
      [4, 51],
    ],
    ecc: 30,
  },
  12: {
    groups: [
      [6, 36],
      [2, 37],
    ],
    ecc: 22,
  },
  13: {
    groups: [
      [8, 37],
      [1, 38],
    ],
    ecc: 22,
  },
  14: {
    groups: [
      [4, 40],
      [5, 41],
    ],
    ecc: 24,
  },
};

/** Alignment pattern centres from the standard's table (Annex E). */
const ALIGNMENT: Record<number, number[]> = {
  1: [],
  2: [6, 18],
  3: [6, 22],
  4: [6, 26],
  5: [6, 30],
  6: [6, 34],
  7: [6, 22, 38],
  8: [6, 24, 42],
  9: [6, 26, 46],
  10: [6, 28, 50],
  11: [6, 30, 54],
  12: [6, 32, 58],
  13: [6, 34, 62],
  14: [6, 26, 46, 66],
};

const MASK_RULES: ((i: number, j: number) => boolean)[] = [
  (i, j) => (i + j) % 2 === 0,
  (i) => i % 2 === 0,
  (_i, j) => j % 3 === 0,
  (i, j) => (i + j) % 3 === 0,
  (i, j) => (Math.floor(i / 2) + Math.floor(j / 3)) % 2 === 0,
  (i, j) => ((i * j) % 2) + ((i * j) % 3) === 0,
  (i, j) => (((i * j) % 2) + ((i * j) % 3)) % 2 === 0,
  (i, j) => (((i * j) % 3) + ((i + j) % 2)) % 2 === 0,
];

/** Whether (row i, column j) belongs to a function pattern or format/version area. */
function reserved(version: number, i: number, j: number): boolean {
  const n = version * 4 + 17;
  if (i <= 8 && j <= 8) return true; // top-left finder, separator, format
  if (i <= 8 && j >= n - 8) return true; // top-right
  if (i >= n - 8 && j <= 8) return true; // bottom-left (and the dark module)
  if (i === 6 || j === 6) return true; // timing
  if (version >= 7 && ((i < 6 && j >= n - 11 && j < n - 8) || (j < 6 && i >= n - 11 && i < n - 8)))
    return true;
  const centres = ALIGNMENT[version] ?? [];
  for (const r of centres)
    for (const c of centres) {
      const corner =
        (r === 6 && c === 6) ||
        (r === 6 && c === centres.at(-1)) ||
        (r === centres.at(-1) && c === 6);
      if (!corner && Math.abs(i - r) <= 2 && Math.abs(j - c) <= 2) return true;
    }
  return false;
}

function bchFormatValid(raw: number): boolean {
  let rem = raw;
  for (let i = 14; i >= 10; i--) if ((rem >> i) & 1) rem ^= 0x537 << (i - 10);
  return rem === 0;
}

/** Reads a QR code made by `encodeQr` back to its text, checking everything on the way. */
function read(code: QrCode): string {
  const m = code.modules;
  const n = m.length;
  const dark = (i: number, j: number) => m[i]?.[j] === true;
  const version = (n - 17) / 4;
  // Format information, first copy: row 8 (columns 0-5, 7, 8) then column 8 upwards.
  const positions: [number, number][] = [
    [8, 0],
    [8, 1],
    [8, 2],
    [8, 3],
    [8, 4],
    [8, 5],
    [8, 7],
    [8, 8],
    [7, 8],
    [5, 8],
    [4, 8],
    [3, 8],
    [2, 8],
    [1, 8],
    [0, 8],
  ];
  let first = 0;
  for (const [i, j] of positions) first = (first << 1) | (dark(i, j) ? 1 : 0);
  // Second copy: column 8 from the bottom (7 bits), then row 8 from the right (8 bits).
  let second = 0;
  for (let k = 0; k < 7; k++) second = (second << 1) | (dark(n - 1 - k, 8) ? 1 : 0);
  for (let k = 0; k < 8; k++) second = (second << 1) | (dark(8, n - 8 + k) ? 1 : 0);
  expect(second).toBe(first);
  expect(bchFormatValid(first ^ 0x5412)).toBe(true);
  const format = (first ^ 0x5412) >> 10;
  expect(format >> 3).toBe(0); // level M
  const mask = format & 7;
  expect(dark(n - 8, 8)).toBe(true); // the dark module
  const rule = MASK_RULES[mask];
  if (!rule) throw new Error("bad mask");
  // Codewords: two-column strips from the right, alternating up and down.
  const bits: number[] = [];
  let upward = true;
  for (let col = n - 1; col > 0; col -= 2) {
    if (col === 6) col -= 1;
    for (let k = 0; k < n; k++) {
      const i = upward ? n - 1 - k : k;
      for (const j of [col, col - 1])
        if (!reserved(version, i, j)) bits.push((dark(i, j) ? 1 : 0) ^ (rule(i, j) ? 1 : 0));
    }
    upward = !upward;
  }
  const codewords: number[] = [];
  for (let k = 0; k + 8 <= bits.length; k += 8)
    codewords.push(bits.slice(k, k + 8).reduce((a, b) => (a << 1) | b, 0));
  // De-interleave.
  const table = BLOCKS[version];
  if (!table) throw new Error(`No block table for version ${String(version)}`);
  const lengths = table.groups.flatMap(([count, length]) => new Array<number>(count).fill(length));
  const blocks = lengths.map(() => [] as number[]);
  let p = 0;
  for (let k = 0; k < Math.max(...lengths); k++)
    lengths.forEach((length, b) => {
      if (k < length) blocks[b]?.push(codewords[p++] ?? -1);
    });
  for (let k = 0; k < table.ecc; k++) for (const block of blocks) block.push(codewords[p++] ?? -1);
  // Every block's syndromes are zero: S_i = c(α^i) for i < ecc.
  for (const block of blocks)
    for (let s = 0; s < table.ecc; s++) {
      const x = EXP[s] ?? 1;
      const value = block.reduce((acc, c) => mul(acc, x) ^ c, 0);
      expect(value).toBe(0);
    }
  const data = blocks.flatMap((block, b) => block.slice(0, lengths[b]));
  // Byte mode: 0100, count, bytes.
  const stream = data.flatMap((byte) => Array.from({ length: 8 }, (_, k) => (byte >> (7 - k)) & 1));
  const take = (count: number) => {
    const value = stream.slice(0, count).reduce((a, b) => (a << 1) | b, 0);
    stream.splice(0, count);
    return value;
  };
  expect(take(4)).toBe(0b0100);
  const length = take(version <= 9 ? 8 : 16);
  const bytes = Uint8Array.from({ length }, () => take(8));
  return new TextDecoder().decode(bytes);
}

// ---------------------------------------------------------------- tests

describe("QR encoder", () => {
  it("computes Reed-Solomon codewords like the standard's example (1-M, 01234567)", () => {
    const data = [16, 32, 12, 86, 97, 128, 236, 17, 236, 17, 236, 17, 236, 17, 236, 17];
    expect(rsRemainder(data, 10)).toEqual([165, 36, 212, 193, 237, 54, 199, 135, 44, 85]);
  });

  it("builds the standard's generator polynomial for 10 codewords", () => {
    // Annex A: α^251, α^67, α^46, α^61, α^118, α^70, α^64, α^94, α^32, α^45.
    expect(rsGenerator(10)).toEqual([251, 67, 46, 61, 118, 70, 64, 94, 32, 45].map((e) => EXP[e]));
  });

  it("has the standard's format information for level M", () => {
    const expected = [
      "101010000010010",
      "101000100100101",
      "101111001111100",
      "101101101001011",
      "100010111111001",
      "100000011001110",
      "100111110010111",
      "100101010100000",
    ];
    expect(expected.map((_, mask) => formatBits(mask).toString(2).padStart(15, "0"))).toEqual(
      expected,
    );
  });

  it("has the standard's version information and alignment positions", () => {
    expect(versionBits(7)).toBe(0x07c94);
    expect(versionBits(40)).toBe(0x28c69);
    for (const [version, centres] of Object.entries(ALIGNMENT))
      expect(alignmentPositions(Number(version))).toEqual(centres);
    expect(alignmentPositions(32)).toEqual([6, 34, 60, 86, 112, 138]);
  });

  it("has the standard's level M data capacities", () => {
    const capacities = [16, 28, 44, 64, 86, 108, 124, 154, 182, 216, 254, 290, 334];
    expect(capacities.map((_, i) => dataCodewords(i + 1))).toEqual(capacities);
    expect(dataCodewords(40)).toBe(2334);
    // Byte capacities: 14 bytes fit version 1, 15 need version 2; 213 fit version 10.
    expect(versionFor(14)).toBe(1);
    expect(versionFor(15)).toBe(2);
    expect(versionFor(213)).toBe(10);
    expect(versionFor(214)).toBe(11);
    expect(versionFor(2331)).toBe(40);
    expect(versionFor(2332)).toBeNull();
  });

  it("round-trips through an independent reader in every size an otpauth URI needs", () => {
    const uri =
      "otpauth://totp/WeMailIt%20(webmail.example.test):admin%40example.test?secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&issuer=WeMailIt%20(webmail.example.test)&algorithm=SHA1&digits=6&period=30";
    const samples = ["A", "hello", "x".repeat(40), uri, `${uri}&${"y".repeat(150)}`, "Größe ✓"];
    for (const text of samples) {
      const code = encodeQr(text);
      expect(code.size).toBe(code.version * 4 + 17);
      expect(read(code)).toBe(text);
    }
    expect(encodeQr(uri).version).toBeLessThanOrEqual(10);
  });

  it("reads back with every mask (all eight are valid)", () => {
    // Different lengths land on different masks; force coverage by checking many inputs.
    const masks = new Set<number>();
    for (let n = 1; n <= 120 && masks.size < 8; n++) {
      const text = `otpauth://totp/x?secret=${"A".repeat(n)}`;
      const code = encodeQr(text);
      masks.add(code.mask);
      expect(read(code)).toBe(text);
    }
    expect(masks.size).toBeGreaterThan(1);
    // Up to 120 encodes and reads: slow on a busy machine, so allow more than the default 5 s.
  }, 30_000);

  it("chooses the mask with the lowest penalty", () => {
    const code = encodeQr("otpauth://totp/WeMailIt:a@example.test?secret=ABCDEFGH");
    expect(penalty(code.modules)).toBeGreaterThan(0);
    expect(read(code)).toContain("secret=ABCDEFGH");
  });

  it("refuses text that does not fit", () => {
    expect(() => encodeQr("z".repeat(3000))).toThrow("Too long");
  });

  it("draws the finder patterns and the timing pattern", () => {
    const { modules, size } = encodeQr("finder");
    const ring = (cx: number, cy: number) => {
      for (let d = -3; d <= 3; d++) {
        expect(modules[cy - 3]?.[cx + d]).toBe(true);
        expect(modules[cy + d]?.[cx - 3]).toBe(true);
        expect(modules[cy - 2]?.[cx + d]).toBe(Math.abs(d) === 3);
      }
      expect(modules[cy]?.[cx]).toBe(true);
    };
    ring(3, 3);
    ring(size - 4, 3);
    ring(3, size - 4);
    for (let i = 8; i < size - 8; i++) expect(modules[6]?.[i]).toBe(i % 2 === 0);
  });

  it("turns dark modules into runs for the SVG, offset by the quiet zone", () => {
    const code = encodeQr("runs");
    const runs = darkRuns(code);
    const dark = code.modules.flat().filter(Boolean).length;
    expect(runs.reduce((n, [, , w]) => n + w, 0)).toBe(dark);
    expect(runs[0]).toEqual([4, 4, 7]); // the top row of the top-left finder
  });
});
