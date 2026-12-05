import { build } from "esbuild";
import { gzipSync } from "node:zlib";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const outGz = resolve(here, "../assets/three-viewer.min.js.gz");

const result = await build({
  entryPoints: [resolve(here, "entry.js")],
  bundle: true,
  minify: true,
  format: "iife",
  target: ["es2020"],
  write: false,
  legalComments: "none",
});

const jsBuf = result.outputFiles[0].contents;
const gzBuf = gzipSync(jsBuf, { level: 9 });
mkdirSync(dirname(outGz), { recursive: true });
writeFileSync(outGz, gzBuf);
console.log(
  `Built three-viewer.min.js.gz: raw=${(jsBuf.length / 1024).toFixed(1)} KiB, gzip=${(gzBuf.length / 1024).toFixed(1)} KiB`
);
