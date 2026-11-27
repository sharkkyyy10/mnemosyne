// Render the 1200x630 Open Graph card to public/og.png with the Playwright browser.
// Run with `npm run og`; the PNG is committed as a designed asset.
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "@playwright/test";

const here = dirname(fileURLToPath(import.meta.url));
const font = (p) => readFileSync(join(here, "..", "node_modules", p)).toString("base64");
const fraunces = font("@fontsource/fraunces/files/fraunces-latin-600-normal.woff2");
const inter = font("@fontsource/inter/files/inter-latin-400-normal.woff2");
const bench = JSON.parse(readFileSync(join(here, "..", "public", "demo", "bench.json"), "utf8"));
const ours = bench.deployment.configs.find((c) => c.name.includes("alpha = 0.01"));
const stars = Array.from({ length: 140 }, (_, i) => {
  const x = (i * 97.13) % 1200;
  const y = (i * 53.71 + (i % 7) * 31) % 630;
  const r = 0.6 + (i % 5) * 0.35;
  const c = i % 3 === 0 ? "#E8C36A" : i % 3 === 1 ? "#8B7CF6" : "#A9B1C9";
  return `<circle cx="${x.toFixed(1)}" cy="${y.toFixed(1)}" r="${r}" fill="${c}" opacity="${0.25 + (i % 4) * 0.15}"/>`;
}).join("");
const html = `<!doctype html><html><head><style>
@font-face{font-family:F;src:url(data:font/woff2;base64,${fraunces})}
@font-face{font-family:I;src:url(data:font/woff2;base64,${inter})}
body{margin:0;width:1200px;height:630px;background:#0B1020;color:#E9ECF5;font-family:I;overflow:hidden;position:relative}
svg{position:absolute;inset:0}
.c{position:absolute;left:88px;top:120px;right:88px}
.k{color:#8B7CF6;letter-spacing:.12em;text-transform:uppercase;font-size:22px}
h1{font-family:F;font-weight:600;font-size:76px;line-height:1.05;margin:24px 0}
p{font-size:28px;color:#A9B1C9;margin:0}
b{color:#E8C36A;font-weight:400}
</style></head><body><svg width="1200" height="630">${stars}</svg><div class="c">
<div class="k">Mnemosyne</div><h1>The cache that knows<br>France isn't Spain.</h1>
<p><b>${(ours.hit_rate * 100).toFixed(1)}%</b> of benchmark queries answered from memory, <b>${ours.false_hits}</b> false hits.</p>
</div></body></html>`;
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1200, height: 630 } });
await page.setContent(html);
await page.waitForTimeout(200);
writeFileSync(join(here, "..", "public", "og.png"), await page.screenshot({ type: "png" }));
await browser.close();
console.log("wrote public/og.png");
