import { describe, expect, it } from "vitest";
import { decisionClass, easeOut, escapeHtml, logScale, pct, templateParts } from "../src/format";

describe("format", () => {
  it("escapes html", () => {
    expect(escapeHtml(`<a href="x">'&'</a>`)).toBe("&#60;a href=&#34;x&#34;&#62;&#39;&#38;&#39;&#60;/a&#62;");
  });
  it("formats percentages", () => {
    expect(pct(0.0084, 2)).toBe("0.84%");
    expect(pct(0.5)).toBe("50.0%");
  });
  it("log scales", () => {
    expect(logScale(0.001, 0.001, 0.1)).toBe(0);
    expect(logScale(0.1, 0.001, 0.1)).toBe(1);
    expect(logScale(0.01, 0.001, 0.1)).toBeCloseTo(0.5);
    expect(logScale(0, 0.001, 0.1)).toBe(0);
  });
  it("classifies decisions", () => {
    expect(decisionClass("HIT")).toBe("hit");
    expect(decisionClass("MISS")).toBe("miss");
    expect(decisionClass("BYPASS")).toBe("bypass");
  });
  it("splits templates", () => {
    expect(templateParts("refund for {COUNTRY} on {DATE}")).toEqual([
      { text: "refund for ", slot: false },
      { text: "COUNTRY", slot: true },
      { text: " on ", slot: false },
      { text: "DATE", slot: true },
    ]);
    expect(templateParts("plain")).toEqual([{ text: "plain", slot: false }]);
  });
  it("eases", () => {
    expect(easeOut(0)).toBe(0);
    expect(easeOut(1)).toBe(1);
    expect(easeOut(2)).toBe(1);
  });
});
