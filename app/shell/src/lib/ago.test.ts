// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// TEXT-AGO-1: one ago() in the kit; every call site uses it and none appends its own " ago".
import { describe, expect, it } from "vitest";
import { ago } from "@infantry/ui";

const NOW = 1_800_000_000_000;

describe("ago", () => {
  it("reads 'just now', then m, h, d with 'ago', then the date", () => {
    expect(ago(NOW - 5_000, NOW)).toBe("just now");
    expect(ago(NOW - 5 * 60_000, NOW)).toBe("5m ago");
    expect(ago(NOW - 3 * 3_600_000, NOW)).toBe("3h ago");
    expect(ago(NOW - 2 * 86_400_000, NOW)).toBe("2d ago");
    expect(ago(NOW - 40 * 86_400_000, NOW)).toBe(new Date(NOW - 40 * 86_400_000).toLocaleDateString());
  });
  it("counts seconds for a live line", () => {
    expect(ago(NOW - 500, NOW, { seconds: true })).toBe("just now");
    expect(ago(NOW - 12_000, NOW, { seconds: true })).toBe("12s ago");
  });
  it("is empty without a time", () => {
    expect(ago(undefined, NOW)).toBe("");
    expect(ago(null, NOW)).toBe("");
    expect(ago(0, NOW)).toBe("");
  });
});

// Every non-test source of the shell, the client and the kit, as text (Vite's raw glob; no node types needed).
const raw = import.meta.glob(["/src/**/*.{ts,tsx}", "../../../packages/client/src/**/*.{ts,tsx}", "../../../packages/ui/src/**/*.{ts,tsx}", "!**/*.test.{ts,tsx}"], { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const all = Object.entries(raw);

describe("ago call sites", () => {
  it("only the kit defines a time-ago helper", () => {
    const defs = all.filter(([, t]) => /(function\s+ago(Text)?\s*\(|const\s+ago(Text)?\s*=)/.test(t)).map(([f]) => f.replace(/^.*packages\//, ""));
    expect(all.length).toBeGreaterThan(100);
    expect(defs).toEqual(["ui/src/lib/time.ts"]);
  });
  it("no call site appends ' ago' to ago() (the 'now ago' bug)", () => {
    const bad = all.filter(([, t]) => /\bago\([^)]*\)\}?\s*ago\b/.test(t)).map(([f]) => f);
    expect(bad).toEqual([]);
  });
});
