import { escapeHtml, logScale, pct } from "./format";

interface Eval {
  alpha?: number;
  false_hit_rate: number;
  false_hit_ci95: [number, number];
  paraphrase_recall: number;
  regions_never_hit?: number;
}
interface StreamCfg {
  name: string;
  hit_rate: number;
  false_hits: number;
  false_hit_rate_per_negative_lookup: number;
  false_hit_rate_ci95: [number, number];
  negative_lookups: number;
}
export interface Bench {
  guarantee: Eval[];
  baselines: { slots_fixed_0_90: Eval; no_slots_fixed_0_90: Eval; no_slots_conformal: Eval[] };
  deployment: { queries: number; label_queries: number; configs: StreamCfg[] };
  corpus: { intents: number; test_pairs: number };
  sharing: {
    tenants: number;
    runs: { name: string; k: number | null; hit_rate: number; false_hits: number }[];
  };
}

const W = 640;
const H = 360;
const M = { l: 64, r: 16, t: 16, b: 56 };
const XLO = 0.0005;
const XHI = 0.14;
const YMAX = 0.06;

function x(a: number): number {
  return M.l + logScale(a, XLO, XHI) * (W - M.l - M.r);
}
function y(v: number): number {
  return H - M.b - (Math.min(v, YMAX) / YMAX) * (H - M.t - M.b);
}

export function guaranteeSvg(b: Bench): string {
  const parts: string[] = [];
  for (const t of [0, 0.01, 0.02, 0.03, 0.04, 0.05, 0.06]) {
    parts.push(`<line x1="${M.l}" x2="${W - M.r}" y1="${y(t)}" y2="${y(t)}" class="grid"/>`);
    parts.push(`<text x="${M.l - 8}" y="${y(t) + 4}" text-anchor="end" class="tick">${pct(t, 0)}</text>`);
  }
  for (const a of [0.001, 0.01, 0.05, 0.1]) {
    parts.push(`<text x="${x(a)}" y="${H - M.b + 20}" text-anchor="middle" class="tick">${a}</text>`);
  }
  parts.push(
    `<line x1="${x(XLO)}" y1="${y(XLO)}" x2="${x(0.06)}" y2="${y(0.06)}" class="bound"/><text x="${x(0.03)}" y="${y(0.06) + 14}" class="lbl bound-l">bound: rate = α</text>`,
  );
  const series = (pts: Eval[], cls: string, dx: number): void => {
    const path = pts.map((p, i) => `${i ? "L" : "M"}${x(p.alpha ?? 0) + dx},${y(p.false_hit_rate)}`).join("");
    parts.push(`<path d="${path}" class="line ${cls}"/>`);
    for (const p of pts) {
      const cx = x(p.alpha ?? 0) + dx;
      parts.push(
        `<line x1="${cx}" x2="${cx}" y1="${y(p.false_hit_ci95[0])}" y2="${y(p.false_hit_ci95[1])}" class="err ${cls}"/>`,
      );
      parts.push(
        `<circle cx="${cx}" cy="${y(p.false_hit_rate)}" r="4.5" class="dot ${cls}"><title>α ${p.alpha}: ${pct(p.false_hit_rate, 2)} false hits, ${pct(p.paraphrase_recall)} paraphrase recall</title></circle>`,
      );
    }
  };
  series(b.guarantee, "ours", 0);
  series(b.baselines.no_slots_conformal, "noslots", 6);
  const fixed = (e: Eval, cls: string, label: string): void => {
    parts.push(
      `<line x1="${M.l}" x2="${W - M.r}" y1="${y(e.false_hit_rate)}" y2="${y(e.false_hit_rate)}" class="fixed ${cls}"/>`,
    );
    parts.push(
      `<text x="${W - M.r - 4}" y="${y(e.false_hit_rate) - 6}" text-anchor="end" class="lbl ${cls}">${escapeHtml(label)} ${pct(e.false_hit_rate, 2)}</text>`,
    );
  };
  fixed(b.baselines.no_slots_fixed_0_90, "noslots", "no slots, fixed 0.90:");
  fixed(b.baselines.slots_fixed_0_90, "fixedslots", "slots, fixed 0.90:");
  parts.push(
    `<text x="${(M.l + W - M.r) / 2}" y="${H - 12}" text-anchor="middle" class="axis">target α (log scale)</text>`,
  );
  parts.push(
    `<text transform="translate(16 ${(M.t + H - M.b) / 2}) rotate(-90)" text-anchor="middle" class="axis">false-hit rate on held-out negatives (%)</text>`,
  );
  return `<svg viewBox="0 0 ${W} ${H}" role="img" aria-labelledby="chart-title chart-desc" class="chart">
    <title id="chart-title">False-hit rate against target α</title>
    <desc id="chart-desc">Measured false-hit rate stays at or below α for slot-aware conformal thresholds; error bars are Wilson 95% intervals.</desc>
    ${parts.join("")}</svg>`;
}

export function deploymentTable(b: Bench): string {
  const rows = b.deployment.configs
    .map(
      (
        c,
      ) => `<tr><th scope="row">${escapeHtml(c.name)}</th><td>${pct(c.hit_rate)}</td><td>${c.false_hits}</td>
      <td>${pct(c.false_hit_rate_per_negative_lookup, 2)} <span class="muted">[${pct(c.false_hit_rate_ci95[0], 1)}, ${pct(c.false_hit_rate_ci95[1], 1)}]</span></td></tr>`,
    )
    .join("");
  return `<table class="data"><caption>Serving ${b.deployment.queries.toLocaleString("en")} live queries after calibrating on shadow labels from ${b.deployment.label_queries.toLocaleString("en")} earlier ones</caption>
    <thead><tr><th scope="col">configuration</th><th scope="col">hit rate</th><th scope="col">false hits</th><th scope="col">false hits per negative lookup (95% CI)</th></tr></thead>
    <tbody>${rows}</tbody></table>`;
}

export async function mountCharts(root: HTMLElement): Promise<Bench> {
  const b = (await (await fetch("/demo/bench.json")).json()) as Bench;
  const chart = root.querySelector<HTMLElement>("#chart");
  const table = root.querySelector<HTMLElement>("#deployment");
  if (chart) chart.innerHTML = guaranteeSvg(b);
  if (table) table.innerHTML = deploymentTable(b);
  return b;
}
