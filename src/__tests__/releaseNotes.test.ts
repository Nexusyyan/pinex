import { describe, expect, it } from "vitest";
import { parseReleaseNotes } from "../lib/releaseNotes";

describe("pinex parseReleaseNotes", () => {
  it("parses structured latest.json What's Changed notes", () => {
    const raw = [
      "### What's Changed",
      "",
      "#### Features",
      "- **capture**: add live scroll stitching (`abc1234`)",
      "",
      "#### Fixes",
      "- **macos**: prevent HUD flicker on Retina displays (`def5678`)",
    ].join("\n");

    const parsed = parseReleaseNotes(raw);
    expect(parsed.blocks).toHaveLength(4);
    expect(parsed.blocks[0]).toEqual({ kind: "heading", text: "Features" });
    expect(parsed.blocks[2]).toEqual({ kind: "heading", text: "Fixes" });
  });

  it("handles plain single-line legacy latest.json blurbs gracefully", () => {
    const parsed = parseReleaseNotes("Pinex v0.1.9: Maintenance update.");
    expect(parsed.blocks).toHaveLength(1);
    expect(parsed.blocks[0].kind).toBe("paragraph");
  });
});
