// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// MOBILE-HDR-1: the narrow title bar (layout A): every action sits in the hamburger with its label, the attention count
// badges the hamburger, the right-panel button sits next to it (not in it), and the wide bar keeps the desktop widths.
import barSrc from "./narrow-title-bar.tsx?raw";
import titleSrc from "./title-bar.tsx?raw";
import { describe, expect, it } from "vitest";
import { layoutFor } from "@infantry/client";
import { HEADER_ACTIONS, narrowHeaderPlan } from "./narrow-header";

const src = (f: string) => (f === "./title-bar.tsx" ? titleSrc : barSrc);

describe("narrowHeaderPlan", () => {
  it("lists every action in the hamburger, attention badged on it", () => {
    const p = narrowHeaderPlan(2);
    expect(p.menu).toEqual([...HEADER_ACTIONS]);
    expect(p.menu).toEqual(["new-ticket", "quick-agent", "assistant", "attention", "theme", "board", "stats", "setup", "settings"]);
    expect(p.menuBadge).toBe(true);
  });
  it("no attention: no attention row and no badge", () => {
    const p = narrowHeaderPlan(0);
    expect(p.menu).not.toContain("attention");
    expect(p.menuBadge).toBe(false);
  });
  it("the right-panel button is in the bar next to the hamburger, not a menu row", () => {
    expect(HEADER_ACTIONS).not.toContain("side-panel" as never);
    const bar = src("./narrow-title-bar.tsx");
    const right = bar.indexOf('data-testid="narrow-right-panel"');
    const ham = bar.indexOf("<HamburgerMenu ids=");
    expect(right).toBeGreaterThan(0);
    expect(ham).toBeGreaterThan(right);
    expect(bar.slice(right, ham)).toContain('ui.toggle("rightOpen")');
  });
});

describe("narrow title bar", () => {
  it("every menu action has a label and a handler", () => {
    const bar = src("./narrow-title-bar.tsx");
    for (const id of HEADER_ACTIONS) expect(bar).toMatch(new RegExp(`"?${id}"?: (\{ label|isMobile|\{\n)`));
  });
  it("keeps the left-panel button, the emblem without the wordmark, the compact project picker and the hamburger", () => {
    const bar = src("./narrow-title-bar.tsx");
    expect(bar).toContain('ui.toggle("leftOpen")');
    expect(bar).toContain("<BrandEmblem");
    expect(bar).not.toContain("<Brand />");
    expect(bar).toContain("<ProjectPicker compact />");
    expect(bar).toContain('data-testid="narrow-hamburger"');
  });
});

describe("breakpoint: the wide bar is unchanged above 900px", () => {
  it("phone and small tablet get the narrow bar, desktop keeps the wide one", () => {
    expect(layoutFor(412).leftInline).toBe(false);
    expect(layoutFor(600).leftInline).toBe(false);
    expect(layoutFor(900).leftInline).toBe(false);
    expect(layoutFor(901).leftInline).toBe(true);
    expect(layoutFor(1280).leftInline).toBe(true);
  });
  it("the title bar switches only on layout.leftInline", () => {
    expect(src("./title-bar.tsx")).toContain("if (!layout.leftInline) return <NarrowTitleBar headerActions={headerActions} />;");
  });
});
