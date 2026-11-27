/** Pure formatting helpers, unit-tested in tests/format.test.ts. */

export function escapeHtml(s: string): string {
  return s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
}

export function pct(x: number, digits = 1): string {
  return `${(x * 100).toFixed(digits)}%`;
}

/** Map a value on a log10 scale into [0, 1] between lo and hi. */
export function logScale(v: number, lo: number, hi: number): number {
  const l = Math.log10(Math.max(v, lo));
  return (l - Math.log10(lo)) / (Math.log10(hi) - Math.log10(lo));
}

export type Decision = "HIT" | "MISS" | "BYPASS";

export function decisionClass(d: string): string {
  return d === "HIT" ? "hit" : d === "BYPASS" ? "bypass" : "miss";
}

/** Split a template into text and `{KIND}` placeholder parts. */
export function templateParts(template: string): { text: string; slot: boolean }[] {
  const out: { text: string; slot: boolean }[] = [];
  const re = /\{([A-Z_]+)\}/g;
  let last = 0;
  for (const m of template.matchAll(re)) {
    const i = m.index ?? 0;
    if (i > last) out.push({ text: template.slice(last, i), slot: false });
    out.push({ text: m[1] ?? "", slot: true });
    last = i + m[0].length;
  }
  if (last < template.length) out.push({ text: template.slice(last), slot: false });
  return out;
}

/** Ease-out cubic, for counters. */
export function easeOut(t: number): number {
  const c = Math.min(1, Math.max(0, t));
  return 1 - (1 - c) ** 3;
}
