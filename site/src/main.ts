import "@fontsource/fraunces/600.css";
import "@fontsource/inter/400.css";
import "@fontsource/inter/600.css";
import "./style.css";
import { mountCharts } from "./charts";
import { mountConstellation } from "./constellation";
import { pct } from "./format";
import { mountImmune } from "./immune";
import { applyMotion } from "./motion";
import { loadWasm, mountPlayground } from "./playground";
import { mountSharing } from "./sharing";

const media = window.matchMedia("(prefers-reduced-motion: reduce)");
applyMotion(document.documentElement, media);
const motion = (): boolean => document.documentElement.dataset.motion !== "off";

function fill(key: string, text: string): void {
  for (const el of document.querySelectorAll<HTMLElement>(`[data-bench="${key}"]`)) el.textContent = text;
}

async function start(): Promise<void> {
  const pg = document.getElementById("pg");
  const cn = document.getElementById("constellation");
  const g = document.getElementById("guarantee");
  const jobs: Promise<unknown>[] = [];
  if (pg) jobs.push(mountPlayground(pg));
  const sh = document.getElementById("sharing");
  if (sh) jobs.push(loadWasm().then((m) => mountSharing(sh, m.SharingSim)));
  const im = document.getElementById("immune");
  if (im) jobs.push(loadWasm().then((m) => mountImmune(im, m.ImmuneDemo, motion)));
  if (g) {
    jobs.push(
      mountCharts(g).then((b) => {
        const ours = b.deployment.configs.find((c) => c.name.includes("alpha = 0.01"));
        const none = b.deployment.configs.find((c) => c.name.startsWith("no slots"));
        if (ours) {
          fill("hit", pct(ours.hit_rate));
          fill("fh", String(ours.false_hits));
          const counter = document.getElementById("cn-counter");
          if (counter) counter.dataset.target = String(ours.hit_rate * 100);
        }
        if (none) fill("noslots", String(none.false_hits));
        const g01 = b.guarantee.find((e) => e.alpha === 0.01);
        if (g01) fill("recall", pct(g01.paraphrase_recall, 0));
        const runs = b.sharing.runs;
        const priv = runs.find((r) => r.k === null);
        const k3 = runs.find((r) => r.k === 3);
        if (priv) fill("private-only", pct(priv.hit_rate));
        if (k3) {
          fill("shared-k3", pct(k3.hit_rate));
          fill("shared-k3-fh", String(k3.false_hits));
        }
        if (cn) return mountConstellation(cn, motion);
        return undefined;
      }),
    );
  }
  await Promise.all(jobs);
}

start().catch((e: unknown) => {
  const status = document.getElementById("pg-status");
  if (status) status.textContent = `Could not start the playground: ${String(e)}`;
});
