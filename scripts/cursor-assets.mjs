// Renders the paper-plane cursor PNGs used inside Clickiee's own overlays
// (src/assets/cursor/plane-<size>.png) from src/assets/paper-plane.svg.
//
//   node scripts/cursor-assets.mjs
//
// The rasterizer mirrors src-tauri/src/platform/win/cursor_shapes.rs so the
// in-overlay cursor matches the system cursor installed in cursor mode.

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync } from "node:zlib";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const svg = readFileSync(join(root, "src/assets/paper-plane.svg"), "utf8");

function points(id) {
  const tag = svg.split("<").find(part => part.includes(`id="${id}"`));
  if (!tag) throw new Error(`paper-plane.svg has no #${id}`);
  return tag.match(/points="([^"]+)"/)[1].trim().split(/\s+/).map(pair => pair.split(",").map(Number));
}

const body = points("body");
const lowerWing = points("lower-wing");
const crease = points("crease");
const MINT = [167, 239, 196], SHADE = [98, 193, 147], CREASE = [30, 58, 46], INK = [16, 24, 21];

function segmentDistance(x, y, [ax, ay], [bx, by]) {
  const dx = bx - ax, dy = by - ay;
  const t = Math.min(1, Math.max(0, ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)));
  return Math.hypot(x - ax - t * dx, y - ay - t * dy);
}
const edges = outline => outline.map((point, i) => [point, outline[(i + 1) % outline.length]]);
function inside(x, y, outline) {
  return edges(outline).reduce((within, [[ax, ay], [bx, by]]) =>
    within !== ((ay > y) !== (by > y) && x < ax + (y - ay) * (bx - ax) / (by - ay)), false);
}
const edgeDistance = (x, y, outline) => Math.min(...edges(outline).map(([a, b]) => segmentDistance(x, y, a, b)));

function sample(x, y) {
  const edge = edgeDistance(x, y, body);
  const within = inside(x, y, body);
  if (edge <= 0.8 || (!within && edge <= 1.6)) return INK;
  if (!within) return null;
  if (segmentDistance(x, y, crease[0], crease[1]) <= 0.55) return CREASE;
  return inside(x, y, lowerWing) ? SHADE : MINT;
}

function render(size) {
  const samples = 4, scale = 32 / size;
  const rgba = Buffer.alloc(size * size * 4);
  for (let row = 0; row < size; row++) {
    for (let column = 0; column < size; column++) {
      let coverage = 0;
      const color = [0, 0, 0];
      for (let i = 0; i < samples; i++) {
        for (let j = 0; j < samples; j++) {
          const hit = sample((column + (i + 0.5) / samples) * scale, (row + (j + 0.5) / samples) * scale);
          if (!hit) continue;
          coverage++;
          for (let c = 0; c < 3; c++) color[c] += hit[c];
        }
      }
      const offset = (row * size + column) * 4;
      if (coverage) {
        for (let c = 0; c < 3; c++) rgba[offset + c] = Math.round(color[c] / coverage);
        rgba[offset + 3] = Math.round(coverage / (samples * samples) * 255);
      }
    }
  }
  return rgba;
}

const crcTable = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
function crc32(buffer) {
  let crc = 0xffffffff;
  for (const byte of buffer) crc = crcTable[(crc ^ byte) & 0xff] ^ (crc >>> 8);
  return (crc ^ 0xffffffff) >>> 0;
}
function chunk(type, data) {
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type, "ascii"), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body));
  return Buffer.concat([length, body, crc]);
}
function png(size, rgba) {
  const header = Buffer.alloc(13);
  header.writeUInt32BE(size, 0);
  header.writeUInt32BE(size, 4);
  header.set([8, 6, 0, 0, 0], 8);
  const rows = Buffer.alloc(size * (size * 4 + 1));
  for (let row = 0; row < size; row++) rgba.copy(rows, row * (size * 4 + 1) + 1, row * size * 4, (row + 1) * size * 4);
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(rows, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

const out = join(root, "src/assets/cursor");
mkdirSync(out, { recursive: true });
for (const size of [32, 48, 64, 96]) {
  writeFileSync(join(out, `plane-${size}.png`), png(size, render(size)));
  console.log(`src/assets/cursor/plane-${size}.png`);
}
