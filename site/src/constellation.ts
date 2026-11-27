import { easeOut, escapeHtml } from "./format";

type Point = [number, number, number, string];
interface Constellation {
  points: Point[];
  regions: { id: number; tau: number | null }[];
}

function colour(region: number, alpha: number): string {
  const hue = (region * 137.508) % 360;
  return `hsla(${hue.toFixed(0)}, 70%, 70%, ${alpha})`;
}

export async function mountConstellation(root: HTMLElement, motion: () => boolean): Promise<void> {
  const canvas = root.querySelector<HTMLCanvasElement>("canvas");
  const tip = root.querySelector<HTMLElement>("#cn-tip");
  if (!canvas || !tip) return;
  const data = (await (await fetch("/demo/constellation.json")).json()) as Constellation;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  let active = -1;
  const pad = 16;
  const draw = (): void => {
    const dpr = window.devicePixelRatio || 1;
    const w = canvas.clientWidth;
    const h = canvas.clientHeight;
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    for (const [x, y, r] of data.points) {
      const on = active === -1 || r === active;
      ctx.fillStyle = on ? colour(r, active === r ? 1 : 0.75) : "rgba(169,177,201,0.12)";
      const px = pad + x * (w - 2 * pad);
      const py = pad + (1 - y) * (h - 2 * pad);
      const size = active === r ? 3 : 1.8;
      if (active === r) {
        ctx.shadowColor = colour(r, 0.9);
        ctx.shadowBlur = 8;
      }
      ctx.beginPath();
      ctx.arc(px, py, size, 0, Math.PI * 2);
      ctx.fill();
      ctx.shadowBlur = 0;
    }
  };
  const nearest = (mx: number, my: number): Point | undefined => {
    const w = canvas.clientWidth;
    const h = canvas.clientHeight;
    let best: Point | undefined;
    let bd = 400;
    for (const p of data.points) {
      const dx = pad + p[0] * (w - 2 * pad) - mx;
      const dy = pad + (1 - p[1]) * (h - 2 * pad) - my;
      const d = dx * dx + dy * dy;
      if (d < bd) {
        bd = d;
        best = p;
      }
    }
    return best;
  };
  canvas.addEventListener("pointermove", (e) => {
    const rect = canvas.getBoundingClientRect();
    const p = nearest(e.clientX - rect.left, e.clientY - rect.top);
    const next = p ? p[2] : -1;
    if (p) {
      const tau = data.regions[p[2]]?.tau;
      tip.innerHTML = `<b>region ${p[2]}</b>${tau == null ? "" : ` · τ ${tau.toFixed(3)}`}<br>${escapeHtml(p[3])}`;
    } else {
      tip.textContent = "Point at a star to light up its region.";
    }
    if (next !== active) {
      active = next;
      draw();
    }
  });
  canvas.addEventListener("pointerleave", () => {
    active = -1;
    draw();
  });
  new ResizeObserver(draw).observe(canvas);
  draw();

  const counter = root.querySelector<HTMLElement>("#cn-counter");
  const target = Number(counter?.dataset.target ?? "0");
  if (counter) {
    const show = (v: number): void => {
      counter.textContent = `${v.toFixed(1)}%`;
    };
    if (!motion()) {
      show(target);
      return;
    }
    show(0);
    const io = new IntersectionObserver((entries) => {
      if (!entries.some((e) => e.isIntersecting)) return;
      io.disconnect();
      const t0 = performance.now();
      const step = (t: number): void => {
        const k = easeOut((t - t0) / 1600);
        show(target * k);
        if (k < 1 && motion()) requestAnimationFrame(step);
        else show(target);
      };
      requestAnimationFrame(step);
    });
    io.observe(counter);
  }
}
