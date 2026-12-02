import { describe, expect, it } from "vitest";
import { pack } from "../src/pack";

describe("pack", () => {
  it("packs three items", () => {
    expect(pack([1, 2, 3]).length).toBeGreaterThan(1);
  });
});
