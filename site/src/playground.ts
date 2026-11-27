import { decisionClass, escapeHtml, templateParts } from "./format";

interface Slot {
  kind: string;
  canonical: string;
  text: string;
}
interface Neighbour {
  prompt: string;
  similarity: number;
  slots_differ: string | null;
}
interface Answer {
  template: string;
  slots: Slot[];
  ttl: string;
  pii: Record<string, number>;
  injection: { flagged: boolean };
  decision: string;
  reason: string;
  tau: number | null;
  neighbours: Neighbour[];
}
interface PlaygroundCtor {
  new (corpus: string): { query(prompt: string, temperature: number): string; size(): number };
}
export interface WasmModule {
  default: (opts: { module_or_path: string }) => Promise<unknown>;
  Playground: PlaygroundCtor;
  SharingSim: new (k: number) => { observe(tenant: string, prompt: string): string };
  ImmuneDemo: new () => { ask(prompt: string): string; confirm(): string | undefined };
}

let loaded: Promise<WasmModule> | undefined;

/** Load and initialise the WebAssembly module once. */
export function loadWasm(): Promise<WasmModule> {
  if (!loaded) {
    const url = "/wasm/mnemosyne.js";
    loaded = (import(/* @vite-ignore */ url) as Promise<WasmModule>).then(async (mod) => {
      await mod.default({ module_or_path: "/wasm/mnemosyne_bg.wasm" });
      return mod;
    });
  }
  return loaded;
}

function render(out: HTMLElement, a: Answer): void {
  const template = templateParts(a.template)
    .map((p) => (p.slot ? `<span class="chip chip-slot">${escapeHtml(p.text)}</span>` : escapeHtml(p.text)))
    .join("");
  const slots = a.slots.length
    ? a.slots
        .map(
          (s) =>
            `<li class="chip"><b>${escapeHtml(s.kind)}</b> ${escapeHtml(s.text)} → <code>${escapeHtml(s.canonical)}</code></li>`,
        )
        .join("")
    : `<li class="muted">no slots: nothing exact to protect</li>`;
  const neighbours = a.neighbours
    .map((n) => {
      const w = Math.max(0, Math.min(1, n.similarity)) * 100;
      const note = n.slots_differ ? `<span class="nb-diff">${escapeHtml(n.slots_differ)}</span>` : "";
      return `<li><div class="nb-text">${escapeHtml(n.prompt)} ${note}</div>
        <div class="bar" role="img" aria-label="similarity ${n.similarity.toFixed(3)}"><span style="width:${w.toFixed(1)}%"></span></div>
        <div class="nb-sim">${n.similarity.toFixed(3)}</div></li>`;
    })
    .join("");
  const flags = [
    Object.keys(a.pii).length ? `personal data masked: ${escapeHtml(Object.keys(a.pii).join(", "))}` : "",
    a.injection.flagged ? "injection pattern flagged" : "",
  ]
    .filter(Boolean)
    .map((f) => `<li class="chip chip-warn">${f}</li>`)
    .join("");
  out.innerHTML = `
    <div class="decision ${decisionClass(a.decision)}" data-testid="decision">${escapeHtml(a.decision)}</div>
    <p class="reason" data-testid="reason">${escapeHtml(a.reason)}</p>
    <h3>Template</h3><p class="template">${template}</p>
    <h3>Slots</h3><ul class="chips">${slots}${flags}</ul>
    <p class="muted small">TTL class: ${escapeHtml(a.ttl)}${a.tau === null ? "" : ` · τ for this region: ${a.tau.toFixed(3)}`}</p>
    <h3>Nearest cached prompts</h3><ol class="neighbours">${neighbours || '<li class="muted">none</li>'}</ol>`;
}

export async function mountPlayground(root: HTMLElement): Promise<void> {
  const input = root.querySelector<HTMLInputElement>("#pg-input");
  const temp = root.querySelector<HTMLSelectElement>("#pg-temp");
  const out = root.querySelector<HTMLElement>("#pg-out");
  const status = root.querySelector<HTMLElement>("#pg-status");
  if (!input || !temp || !out || !status) return;
  const mod = await loadWasm();
  const corpus = await (await fetch("/demo/corpus.json")).text();
  const pg = new mod.Playground(corpus);
  status.textContent = `${pg.size()} prompts cached · running locally in your browser`;
  root.dataset.ready = "true";
  const run = (): void => {
    render(out, JSON.parse(pg.query(input.value, Number(temp.value))) as Answer);
  };
  input.addEventListener("input", run);
  temp.addEventListener("change", run);
  for (const b of root.querySelectorAll<HTMLButtonElement>("[data-example]")) {
    b.addEventListener("click", () => {
      input.value = b.dataset.example ?? "";
      run();
      input.focus();
    });
  }
  run();
}
