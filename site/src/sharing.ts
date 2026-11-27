interface SimCtor {
  new (k: number): { observe(tenant: string, prompt: string): string };
}
interface Observation {
  visibility: "private" | "shared";
  tenants: number;
  k: number;
  personal_data: boolean;
}

/** The "three companies" simulation: the entry turns from private to shared on the third. */
export function mountSharing(root: HTMLElement, Sim: SimCtor): void {
  const entry = root.querySelector<HTMLElement>("#sh-entry");
  const status = root.querySelector<HTMLElement>("#sh-status");
  const input = root.querySelector<HTMLInputElement>("#sh-input");
  const reset = root.querySelector<HTMLButtonElement>("#sh-reset");
  if (!entry || !status || !input || !reset) return;
  let sim = new Sim(3);
  const asked = new Set<string>();
  const show = (o: Observation | null): void => {
    const vis = o?.visibility ?? "private";
    entry.dataset.visibility = vis;
    entry.textContent = vis === "shared" ? "shared" : `private · ${o?.tenants ?? 0} of 3`;
    status.textContent = !o
      ? "Each company asks the same question independently."
      : o.personal_data
        ? "This question carries personal data: it is never shared."
        : vis === "shared"
          ? "Three companies asked independently: the answer joins the shared commons. Others now get it, padded to look like a miss."
          : `${o.tenants} of ${o.k} distinct companies so far. Asking twice from one company does not count twice.`;
  };
  for (const b of root.querySelectorAll<HTMLButtonElement>("[data-tenant]")) {
    b.addEventListener("click", () => {
      const tenant = b.dataset.tenant ?? "";
      asked.add(tenant);
      b.setAttribute("aria-pressed", "true");
      show(JSON.parse(sim.observe(tenant, input.value)) as Observation);
    });
  }
  const restart = (): void => {
    sim = new Sim(3);
    asked.clear();
    for (const b of root.querySelectorAll<HTMLButtonElement>("[data-tenant]"))
      b.setAttribute("aria-pressed", "false");
    show(null);
  };
  reset.addEventListener("click", restart);
  input.addEventListener("change", restart);
  show(null);
  root.dataset.ready = "true";
}
