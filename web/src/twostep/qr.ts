/**
 * A dependency-free QR code encoder (ISO/IEC 18004), for the setup key's `otpauth://` URI.
 * It runs in the browser only: the setup key never leaves the page to draw the code.
 *
 * Scope: byte mode (UTF-8), error correction level M, versions 1 to 40 (the smallest that
 * fits is chosen), and the mask with the lowest penalty score. The construction follows
 * the standard's steps:
 *
 * 1. Data bits: mode indicator `0100`, the byte count (8 bits up to version 9, else 16),
 *    the bytes, a terminator of up to four zero bits, zero bits to a whole byte, then the
 *    pad bytes `0xEC 0x11` until the version's data capacity is filled.
 * 2. Error correction: the data is split into blocks (the version's block table for level
 *    M), each gets Reed-Solomon codewords over GF(256) (polynomial 0x11D, generator roots
 *    α⁰…αⁿ⁻¹), and data then error correction codewords are interleaved block by block.
 * 3. Function patterns: finder patterns with separators, timing patterns, alignment
 *    patterns, the dark module, and space for format and version information.
 * 4. The codewords are placed in the two-column zigzag from the bottom right, skipping
 *    function modules and the vertical timing column.
 * 5. Each of the 8 masks is tried on the data modules; the one with the lowest penalty
 *    (rules N1 to N4) is kept, and its format information (BCH(15,5), XOR 0x5412) and,
 *    from version 7, version information (BCH(18,6)) are drawn.
 *
 * `qr.test.ts` checks the pieces against values from the standard and decodes the result
 * with an independent reader.
 */

/** Error correction codewords per block, level M, by version (index 0 unused). */
const ECC_PER_BLOCK_M = [
  -1, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26, 26, 28, 28,
  28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28,
];

/** Number of error correction blocks, level M, by version (index 0 unused). */
const BLOCKS_M = [
  -1, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16, 17, 17, 18, 20, 21, 23, 25,
  26, 28, 29, 31, 33, 35, 37, 38, 40, 43, 45, 47, 49,
];

export const MIN_VERSION = 1;
export const MAX_VERSION = 40;

/** Format information: level M is `00`. */
const ECC_LEVEL_M_BITS = 0;

export interface QrCode {
  version: number;
  /** Modules per side (17 + 4 × version). */
  size: number;
  mask: number;
  /** `modules[y][x]`: true is dark. Without the quiet zone. */
  modules: boolean[][];
}

function bit(value: number, index: number): boolean {
  return ((value >>> index) & 1) !== 0;
}

/** Modules available for data and error correction in a version (no function patterns). */
export function rawDataModules(version: number): number {
  let result = (16 * version + 128) * version + 64;
  if (version >= 2) {
    const align = Math.floor(version / 7) + 2;
    result -= (25 * align - 10) * align - 55;
    if (version >= 7) result -= 36;
  }
  return result;
}

/** Data codewords (bytes) of a version at level M. */
export function dataCodewords(version: number): number {
  return (
    Math.floor(rawDataModules(version) / 8) -
    (ECC_PER_BLOCK_M[version] ?? 0) * (BLOCKS_M[version] ?? 0)
  );
}

// ---------------------------------------------------------------- Reed-Solomon

/** Product of two GF(2⁸) elements modulo x⁸ + x⁴ + x³ + x² + 1. */
function gfMultiply(x: number, y: number): number {
  let z = 0;
  for (let i = 7; i >= 0; i--) {
    z = (z << 1) ^ ((z >>> 7) * 0x11d);
    z ^= ((y >>> i) & 1) * x;
  }
  return z & 0xff;
}

/**
 * The generator polynomial of `degree`, (x − α⁰)(x − α¹)…(x − α^(degree−1)), without its
 * leading 1, highest power first.
 */
export function rsGenerator(degree: number): number[] {
  const result = new Array<number>(degree).fill(0);
  result[degree - 1] = 1;
  let root = 1;
  for (let i = 0; i < degree; i++) {
    for (let j = 0; j < degree; j++) {
      result[j] = gfMultiply(result[j] ?? 0, root);
      if (j + 1 < degree) result[j] = (result[j] ?? 0) ^ (result[j + 1] ?? 0);
    }
    root = gfMultiply(root, 0x02);
  }
  return result;
}

/** The `degree` error correction codewords of `data`. */
export function rsRemainder(data: readonly number[], degree: number): number[] {
  const generator = rsGenerator(degree);
  const result = new Array<number>(degree).fill(0);
  for (const b of data) {
    const factor = b ^ (result.shift() ?? 0);
    result.push(0);
    generator.forEach((coef, i) => {
      result[i] = (result[i] ?? 0) ^ gfMultiply(coef, factor);
    });
  }
  return result;
}

// ---------------------------------------------------------------- format and version

/** The 15 format information bits for level M and `mask` (BCH code, XOR mask applied). */
export function formatBits(mask: number): number {
  const data = (ECC_LEVEL_M_BITS << 3) | mask;
  let rem = data;
  for (let i = 0; i < 10; i++) rem = (rem << 1) ^ ((rem >>> 9) * 0x537);
  return ((data << 10) | rem) ^ 0x5412;
}

/** The 18 version information bits (versions 7 and up). */
export function versionBits(version: number): number {
  let rem = version;
  for (let i = 0; i < 12; i++) rem = (rem << 1) ^ ((rem >>> 11) * 0x1f25);
  return (version << 12) | rem;
}

/** Centre coordinates of the alignment patterns (rows and columns alike). */
export function alignmentPositions(version: number): number[] {
  if (version === 1) return [];
  const count = Math.floor(version / 7) + 2;
  const size = version * 4 + 17;
  const step = version === 32 ? 26 : Math.ceil((version * 4 + 4) / (count * 2 - 2)) * 2;
  const result = [6];
  for (let pos = size - 7; result.length < count; pos -= step) result.splice(1, 0, pos);
  return result;
}

// ---------------------------------------------------------------- data

class BitBuffer {
  readonly bits: boolean[] = [];
  append(value: number, length: number): void {
    for (let i = length - 1; i >= 0; i--) this.bits.push(bit(value, i));
  }
}

/** The data codewords for `bytes` in `version`: header, data, terminator and padding. */
export function dataCodewordsFor(bytes: Uint8Array, version: number): number[] {
  const capacity = dataCodewords(version) * 8;
  const buffer = new BitBuffer();
  buffer.append(0b0100, 4);
  buffer.append(bytes.length, version <= 9 ? 8 : 16);
  for (const b of bytes) buffer.append(b, 8);
  if (buffer.bits.length > capacity) throw new Error("Data too long for this version");
  buffer.append(0, Math.min(4, capacity - buffer.bits.length));
  buffer.append(0, (8 - (buffer.bits.length % 8)) % 8);
  for (let pad = 0xec; buffer.bits.length < capacity; pad ^= 0xec ^ 0x11) buffer.append(pad, 8);
  const result: number[] = [];
  for (let i = 0; i < buffer.bits.length; i += 8) {
    let byte = 0;
    for (let j = 0; j < 8; j++) byte = (byte << 1) | (buffer.bits[i + j] ? 1 : 0);
    result.push(byte);
  }
  return result;
}

/** Splits into blocks, adds error correction, and interleaves (the final codeword order). */
export function interleave(data: readonly number[], version: number): number[] {
  const blocks = BLOCKS_M[version] ?? 1;
  const eccLength = ECC_PER_BLOCK_M[version] ?? 0;
  const rawCodewords = Math.floor(rawDataModules(version) / 8);
  const shortBlocks = blocks - (rawCodewords % blocks);
  const shortLength = Math.floor(rawCodewords / blocks);
  const all: number[][] = [];
  let k = 0;
  for (let i = 0; i < blocks; i++) {
    const length = shortLength - eccLength + (i < shortBlocks ? 0 : 1);
    const part = data.slice(k, k + length);
    k += length;
    const block = [...part, ...rsRemainder(part, eccLength)];
    // A short block gets a placeholder so every block has the same length.
    if (i < shortBlocks) block.splice(length, 0, -1);
    all.push(block);
  }
  const result: number[] = [];
  for (let i = 0; i < (all[0]?.length ?? 0); i++)
    for (const block of all) {
      const value = block[i] ?? -1;
      if (value >= 0) result.push(value);
    }
  return result;
}

// ---------------------------------------------------------------- matrix

const MASKS: ((x: number, y: number) => boolean)[] = [
  (x, y) => (x + y) % 2 === 0,
  (_x, y) => y % 2 === 0,
  (x) => x % 3 === 0,
  (x, y) => (x + y) % 3 === 0,
  (x, y) => (Math.floor(x / 3) + Math.floor(y / 2)) % 2 === 0,
  (x, y) => ((x * y) % 2) + ((x * y) % 3) === 0,
  (x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2 === 0,
  (x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2 === 0,
];

/** Whether mask `mask` inverts the module at (`x`, `y`). */
export function maskApplies(mask: number, x: number, y: number): boolean {
  return MASKS[mask]?.(x, y) ?? false;
}

class Matrix {
  readonly size: number;
  readonly modules: boolean[][];
  readonly isFunction: boolean[][];

  constructor(readonly version: number) {
    this.size = version * 4 + 17;
    this.modules = Array.from({ length: this.size }, () =>
      new Array<boolean>(this.size).fill(false),
    );
    this.isFunction = Array.from({ length: this.size }, () =>
      new Array<boolean>(this.size).fill(false),
    );
  }

  set(x: number, y: number, dark: boolean): void {
    const row = this.modules[y];
    const fn = this.isFunction[y];
    if (!row || !fn) return;
    row[x] = dark;
    fn[x] = true;
  }

  drawFunctionPatterns(): void {
    const { size } = this;
    for (let i = 0; i < size; i++) {
      this.set(6, i, i % 2 === 0);
      this.set(i, 6, i % 2 === 0);
    }
    this.drawFinder(3, 3);
    this.drawFinder(size - 4, 3);
    this.drawFinder(3, size - 4);
    const positions = alignmentPositions(this.version);
    const last = positions.length - 1;
    positions.forEach((px, i) => {
      positions.forEach((py, j) => {
        const corner = (i === 0 && j === 0) || (i === 0 && j === last) || (i === last && j === 0);
        if (!corner) this.drawAlignment(px, py);
      });
    });
    // Reserved now, drawn for real once the mask is chosen.
    this.drawFormat(0);
    this.drawVersion();
  }

  private drawFinder(cx: number, cy: number): void {
    for (let dy = -4; dy <= 4; dy++)
      for (let dx = -4; dx <= 4; dx++) {
        const x = cx + dx;
        const y = cy + dy;
        const distance = Math.max(Math.abs(dx), Math.abs(dy));
        if (x >= 0 && x < this.size && y >= 0 && y < this.size)
          this.set(x, y, distance !== 2 && distance !== 4);
      }
  }

  private drawAlignment(cx: number, cy: number): void {
    for (let dy = -2; dy <= 2; dy++)
      for (let dx = -2; dx <= 2; dx++)
        this.set(cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
  }

  drawFormat(mask: number): void {
    const bits = formatBits(mask);
    const { size } = this;
    // Around the top left finder.
    for (let i = 0; i <= 5; i++) this.set(8, i, bit(bits, i));
    this.set(8, 7, bit(bits, 6));
    this.set(8, 8, bit(bits, 7));
    this.set(7, 8, bit(bits, 8));
    for (let i = 9; i < 15; i++) this.set(14 - i, 8, bit(bits, i));
    // The copy next to the other two finders.
    for (let i = 0; i < 8; i++) this.set(size - 1 - i, 8, bit(bits, i));
    for (let i = 8; i < 15; i++) this.set(8, size - 15 + i, bit(bits, i));
    // The dark module.
    this.set(8, size - 8, true);
  }

  private drawVersion(): void {
    if (this.version < 7) return;
    const bits = versionBits(this.version);
    for (let i = 0; i < 18; i++) {
      const dark = bit(bits, i);
      const a = this.size - 11 + (i % 3);
      const b = Math.floor(i / 3);
      this.set(a, b, dark);
      this.set(b, a, dark);
    }
  }

  /** Places the codewords in the zigzag order, skipping function modules. */
  drawCodewords(codewords: readonly number[]): void {
    const { size } = this;
    let i = 0;
    for (let right = size - 1; right >= 1; right -= 2) {
      if (right === 6) right = 5;
      const upward = ((right + 1) & 2) === 0;
      for (let vert = 0; vert < size; vert++)
        for (let j = 0; j < 2; j++) {
          const x = right - j;
          const y = upward ? size - 1 - vert : vert;
          const row = this.modules[y];
          if (row && !this.isFunction[y]?.[x] && i < codewords.length * 8) {
            row[x] = bit(codewords[i >>> 3] ?? 0, 7 - (i & 7));
            i += 1;
          }
        }
    }
  }

  applyMask(mask: number): void {
    for (let y = 0; y < this.size; y++) {
      const row = this.modules[y];
      if (!row) continue;
      for (let x = 0; x < this.size; x++)
        if (!this.isFunction[y]?.[x] && maskApplies(mask, x, y)) row[x] = !row[x];
    }
  }
}

/** The penalty score of a finished matrix (rules N1 to N4); lower is easier to scan. */
export function penalty(modules: readonly (readonly boolean[])[]): number {
  const size = modules.length;
  const at = (x: number, y: number) => modules[y]?.[x] === true;
  let score = 0;
  const lines = (get: (i: number, j: number) => boolean) => {
    for (let i = 0; i < size; i++) {
      // N1: five or more of the same colour in a row.
      let run = 1;
      for (let j = 1; j < size; j++) {
        if (get(i, j) === get(i, j - 1)) {
          run += 1;
          if (run === 5) score += 3;
          else if (run > 5) score += 1;
        } else run = 1;
      }
      // N3: 1:1:3:1:1 finder-like patterns with four light modules on one side.
      for (let j = 0; j + 10 < size + 1; j++) {
        const seq = Array.from({ length: 11 }, (_, k) => (j + k < size ? get(i, j + k) : false));
        const pattern = [true, false, true, true, true, false, true];
        const before =
          seq.slice(0, 4).every((d) => !d) && pattern.every((p, k) => seq[4 + k] === p);
        const after = pattern.every((p, k) => seq[k] === p) && seq.slice(7, 11).every((d) => !d);
        if (before || after) score += 40;
      }
    }
  };
  lines((i, j) => at(j, i));
  lines((i, j) => at(i, j));
  // N2: 2×2 blocks of one colour.
  for (let y = 0; y + 1 < size; y++)
    for (let x = 0; x + 1 < size; x++) {
      const c = at(x, y);
      if (at(x + 1, y) === c && at(x, y + 1) === c && at(x + 1, y + 1) === c) score += 3;
    }
  // N4: how far the share of dark modules is from half.
  const dark = modules.reduce((n, row) => n + row.filter(Boolean).length, 0);
  const total = size * size;
  score += (Math.ceil(Math.abs(dark * 20 - total * 10) / total) - 1) * 10;
  return score;
}

/** The smallest version (level M) that holds `length` bytes, or null when none does. */
export function versionFor(length: number): number | null {
  for (let v = MIN_VERSION; v <= MAX_VERSION; v++) {
    const header = 4 + (v <= 9 ? 8 : 16);
    if (header + length * 8 <= dataCodewords(v) * 8) return v;
  }
  return null;
}

/** Encodes `text` (UTF-8, byte mode, level M). Throws when it is too long for a QR code. */
export function encodeQr(text: string): QrCode {
  const bytes = new TextEncoder().encode(text);
  const version = versionFor(bytes.length);
  if (version === null) throw new Error("Too long for a QR code");
  const codewords = interleave(dataCodewordsFor(bytes, version), version);
  let best: { mask: number; modules: boolean[][]; score: number } | null = null;
  for (let mask = 0; mask < 8; mask++) {
    const matrix = new Matrix(version);
    matrix.drawFunctionPatterns();
    matrix.drawCodewords(codewords);
    matrix.applyMask(mask);
    matrix.drawFormat(mask);
    const score = penalty(matrix.modules);
    if (!best || score < best.score) best = { mask, modules: matrix.modules, score };
  }
  if (!best) throw new Error("No mask");
  return { version, size: version * 4 + 17, mask: best.mask, modules: best.modules };
}

/**
 * The dark modules as horizontal runs `[x, y, width]`, offset by `quiet` modules: one SVG
 * `<rect>` per run keeps the markup small.
 */
export function darkRuns(code: QrCode, quiet = 4): [number, number, number][] {
  const runs: [number, number, number][] = [];
  code.modules.forEach((row, y) => {
    let start = -1;
    for (let x = 0; x <= row.length; x++) {
      const dark = row[x] === true;
      if (dark && start < 0) start = x;
      if (!dark && start >= 0) {
        runs.push([start + quiet, y + quiet, x - start]);
        start = -1;
      }
    }
  });
  return runs;
}
