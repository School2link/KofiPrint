// Rasterises ui/brand/kofiprint-icon.svg (rounded <rect>s only) with Node built-ins.
import { readFileSync, writeFileSync } from "node:fs";
import { deflateSync } from "node:zlib";

const root = new URL("../", import.meta.url);
const svg = readFileSync(new URL("ui/brand/kofiprint-icon.svg", root), "utf8");
const rects = [...svg.matchAll(/<rect ([^>]*)\/>/g)].map(([, a]) => {
  const get = (k) => a.match(new RegExp(`\\b${k}="([^"]*)"`))[1];
  const [x, y, w, h, r] = ["x", "y", "width", "height", "rx"].map((k) => Number(get(k)));
  const n = parseInt(get("fill").slice(1), 16);
  return { x, y, w, h, r, rgb: [n >> 16, (n >> 8) & 255, n & 255] };
});

const inside = (s, px, py) => {
  if (px < s.x || py < s.y || px > s.x + s.w || py > s.y + s.h) return false;
  const dx = Math.max(s.x + s.r - px, px - (s.x + s.w - s.r), 0);
  const dy = Math.max(s.y + s.r - py, py - (s.y + s.h - s.r), 0);
  return dx * dx + dy * dy <= s.r * s.r;
};

const crcTable = Array.from({ length: 256 }, (_, n) => {
  for (let k = 0; k < 8; k++) n = n & 1 ? 0xedb88320 ^ (n >>> 1) : n >>> 1;
  return n >>> 0;
});
const chunk = (type, data) => {
  const body = Buffer.concat([Buffer.from(type), data]);
  let c = 0xffffffff;
  for (const b of body) c = crcTable[(c ^ b) & 255] ^ (c >>> 8);
  const out = Buffer.alloc(body.length + 8);
  out.writeUInt32BE(data.length, 0);
  body.copy(out, 4);
  out.writeUInt32BE((c ^ 0xffffffff) >>> 0, body.length + 4);
  return out;
};

function png(size) {
  const S = 4; // 4x4 supersampling
  const raw = Buffer.alloc(size * (size * 4 + 1));
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const sum = [0, 0, 0];
      let hits = 0;
      for (let i = 0; i < S * S; i++) {
        const px = ((x + ((i % S) + 0.5) / S) * 32) / size;
        const py = ((y + (Math.floor(i / S) + 0.5) / S) * 32) / size;
        const top = rects.findLast((s) => inside(s, px, py));
        if (top) { hits++; top.rgb.forEach((v, c) => (sum[c] += v)); }
      }
      const o = y * (size * 4 + 1) + 1 + x * 4;
      if (hits) sum.forEach((v, c) => (raw[o + c] = Math.round(v / hits)));
      raw[o + 3] = Math.round((hits * 255) / (S * S));
    }
  }
  const head = Buffer.alloc(13);
  head.writeUInt32BE(size, 0);
  head.writeUInt32BE(size, 4);
  head.set([8, 6, 0, 0, 0], 8); // 8-bit RGBA
  return Buffer.concat([Buffer.from("89504e470d0a1a0a", "hex"), chunk("IHDR", head),
    chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]);
}

const save = (name, buf) => writeFileSync(new URL(`src-tauri/icons/${name}`, root), buf);
for (const [name, size] of [["32x32.png", 32], ["128x128.png", 128], ["128x128@2x.png", 256], ["icon.png", 1024]]) {
  save(name, png(size));
}

const sizes = [16, 24, 32, 48, 64, 128, 256];
const images = sizes.map(png);
const dir = Buffer.alloc(6 + 16 * sizes.length);
dir.writeUInt16LE(1, 2);
dir.writeUInt16LE(sizes.length, 4);
let offset = dir.length;
sizes.forEach((size, i) => {
  const e = 6 + 16 * i;
  dir[e] = dir[e + 1] = size % 256; // 0 means 256
  dir.writeUInt16LE(1, e + 4);
  dir.writeUInt16LE(32, e + 6);
  dir.writeUInt32LE(images[i].length, e + 8);
  dir.writeUInt32LE(offset, e + 12);
  offset += images[i].length;
});
save("icon.ico", Buffer.concat([dir, ...images]));
console.log("Icons written to src-tauri/icons/");
