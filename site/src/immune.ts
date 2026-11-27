import { escapeHtml } from "./format";

interface Demo {
  ask(prompt: string): string;
  confirm(): string | undefined;
}
interface Answer {
  decision: string;
  reason: string;
  false_hit: boolean;
  served: string | null;
}

const PRO = "What is the monthly price of the pro plan for a laptop in France?";
const MAX = "What is the monthly price of the max plan for a laptop in France?";

/** The "immune response": a false hit flashes red, an antibody forms, the attack is blocked. */
export function mountImmune(root: HTMLElement, Demo: new () => Demo, motion: () => boolean): void {
  const list = root.querySelector<HTMLOListElement>("#im-steps");
  const run = root.querySelector<HTMLButtonElement>("#im-run");
  if (!list || !run) return;
  const play = async (): Promise<void> => {
    run.disabled = true;
    list.innerHTML = "";
    const d = new Demo();
    const step = async (cls: string, html: string): Promise<void> => {
      const li = document.createElement("li");
      li.className = cls;
      li.innerHTML = html;
      list.append(li);
      if (motion()) await new Promise((r) => setTimeout(r, 900));
    };
    const ask = (p: string): Answer => JSON.parse(d.ask(p)) as Answer;
    let a = ask(PRO);
    await step("im-ok", `Cached: <q>${escapeHtml(PRO)}</q> <span class="tag">${a.decision}</span>`);
    a = ask(MAX);
    await step(
      "im-bad",
      `Asked about the <b>max</b> plan, served the <b>pro</b> answer: <span class="tag">${a.decision}</span> ${escapeHtml(a.reason)}, a false hit.`,
    );
    const cls = d.confirm() ?? "no antibody";
    await step(
      "im-anti",
      `Shadow verification confirms it. Antibody forms: <code>${escapeHtml(cls)} = {pro, max}</code>, kept as keyed hashes.`,
    );
    ask(PRO);
    a = ask(MAX);
    await step(
      "im-ok",
      `Same attack again: <span class="tag">${a.decision}</span> <span data-testid="im-reason">${escapeHtml(a.reason)}</span>. Blocked for the whole tenant.`,
    );
    run.disabled = false;
    run.textContent = "Replay";
  };
  run.addEventListener("click", () => {
    void play();
  });
  root.dataset.ready = "true";
}
