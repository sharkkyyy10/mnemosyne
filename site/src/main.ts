import "@fontsource/fraunces/600.css";
import "@fontsource/inter/400.css";
import "@fontsource/inter/600.css";
import "./style.css";
import { applyMotion } from "./motion";

applyMotion(document.documentElement, window.matchMedia("(prefers-reduced-motion: reduce)"));
