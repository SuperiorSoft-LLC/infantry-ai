// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// MOBILE-HDR-1: the narrow title bar's plan: nothing is lost, attention badges the hamburger only when it is hidden there.
import { describe, expect, it } from "vitest";
import { layoutFor } from "@infantry/client";
import { HEADER_ACTIONS, narrowHeaderPlan, parseHeaderVariant, type HeaderVariant } from "./narrow-header";

describe("narrowHeaderPlan", () => {
  for (const v of ["A", "B", "C"] as HeaderVariant[]) {
    it(`${v}: every action shows exactly once`, () => {
      const p = narrowHeaderPlan(v, 3);
      const all = [...p.bar, ...p.menu, ...p.bottom];
      expect([...all].sort()).toEqual([...HEADER_ACTIONS].sort());
      expect(new Set(all).size).toBe(all.length);
    });
    it(`${v}: no attention count drops the attention action`, () => {
      const p = narrowHeaderPlan(v, 0);
      expect([...p.bar, ...p.menu, ...p.bottom]).not.toContain("attention");
      expect(p.menuBadge).toBe(false);
    });
  }
  it("A: everything sits in the hamburger, which carries the attention badge", () => {
    const p = narrowHeaderPlan("A", 2);
    expect(p.bar).toEqual([]);
    expect(p.menu).toEqual([...HEADER_ACTIONS]);
    expect(p.menuBadge).toBe(true);
  });
  it("B: + and attention stay beside the hamburger", () => {
    const p = narrowHeaderPlan("B", 1);
    expect(p.bar).toEqual(["new-ticket", "attention"]);
    expect(p.menuBadge).toBe(false);
  });
  it("C: the main actions move to the bottom bar", () => {
    const p = narrowHeaderPlan("C", 1);
    expect(p.bottom).toEqual(["new-ticket", "quick-agent", "assistant", "board", "attention"]);
    expect(p.menu).toEqual(["side-panel", "theme", "stats", "setup", "settings"]);
  });
});

describe("narrow breakpoint", () => {
  it("phone and small tablet are narrow, desktop keeps the wide bar", () => {
    expect(layoutFor(412).leftInline).toBe(false);
    expect(layoutFor(600).leftInline).toBe(false);
    expect(layoutFor(1280).leftInline).toBe(true);
  });
});

describe("parseHeaderVariant", () => {
  it("accepts A/B/C in any case, nothing else", () => {
    expect(parseHeaderVariant("b")).toBe("B");
    expect(parseHeaderVariant("x")).toBeNull();
    expect(parseHeaderVariant(null)).toBeNull();
  });
});
