import { describe, expect, it } from "vitest";
import { motionFromQuery } from "../src/motion";

describe("motionFromQuery", () => {
  it("turns motion off when reduced motion is requested", () => {
    expect(motionFromQuery(true)).toBe("off");
    expect(motionFromQuery(false)).toBe("on");
  });
});
