/** Motion preference helpers. The `data-motion` attribute on <html> is the single switch. */

export type Motion = "on" | "off";

export function motionFromQuery(reduced: boolean): Motion {
  return reduced ? "off" : "on";
}

export function applyMotion(root: HTMLElement, media: MediaQueryList): Motion {
  const set = (): Motion => {
    const m = motionFromQuery(media.matches);
    root.dataset.motion = m;
    return m;
  };
  media.addEventListener("change", set);
  return set();
}
