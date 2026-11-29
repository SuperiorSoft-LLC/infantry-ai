// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
import { describe, expect, it, vi } from "vitest";
import { createStore } from "zustand/vanilla";
import { loadRolesWithRetry } from "@/components/knowledge/use-knowledge";
import { readRoleColor, writeRoleColors } from "./role-color-cache";
import { DEFAULT_ROLE_COLOR, faceColorFor, roleFaceColor } from "./agent-avatar";

describe("roleFaceColor", () => {
  it("prefers the avatar colour, then the role colour", () => {
    expect(roleFaceColor({ color: "#f80", avatar: { color: "#0f0" } })).toBe("#0f0");
    expect(roleFaceColor({ color: "#f80", avatar: null })).toBe("#f80");
  });
  it("is the same for the same role in every window", () => {
    const role = { color: "#f80" };
    expect(roleFaceColor(role)).toBe(roleFaceColor({ ...role }));
  });
  it("falls back only when the role is unknown", () => {
    expect(roleFaceColor(undefined)).toBe(DEFAULT_ROLE_COLOR);
  });
});

describe("AVATAR-CONSISTENT-2 faceColorFor", () => {
  it("draws the neutral placeholder (null) while the roles load and nothing is cached", () => {
    expect(faceColorFor(undefined, false, undefined)).toBeNull();
  });
  it("uses the cached colour on first paint, before the roles load", () => {
    expect(faceColorFor(undefined, false, "#f80")).toBe("#f80");
  });
  it("prefers the loaded role over the cache", () => {
    expect(faceColorFor({ color: "#0f0" }, true, "#f80")).toBe("#0f0");
  });
  it("falls back to blue only once loaded and the role is unknown", () => {
    expect(faceColorFor(undefined, true, undefined)).toBe(DEFAULT_ROLE_COLOR);
  });
});

describe("role colour cache", () => {
  it("round-trips through localStorage and survives a refusing storage", () => {
    const mem = new Map<string, string>();
    vi.stubGlobal("localStorage", { getItem: (k: string) => mem.get(k) ?? null, setItem: (k: string, v: string) => void mem.set(k, v) });
    writeRoleColors({ frontend: "#f80" });
    expect(readRoleColor("frontend")).toBe("#f80");
    vi.stubGlobal("localStorage", { getItem: () => { throw new Error("no"); }, setItem: () => { throw new Error("no"); } });
    expect(readRoleColor("frontend")).toBeUndefined();
    expect(() => writeRoleColors({ a: "#000" })).not.toThrow();
    vi.unstubAllGlobals();
  });
});

describe("loadRolesWithRetry", () => {
  it("retries after a failed load and stops once the real colour arrives", () => {
    const store = createStore<{ loaded: boolean; roles: Record<string, { id: string; color: string }>; ensureLoaded: () => void }>()((set) => ({
      loaded: false,
      roles: {},
      ensureLoaded: () => {
        asks++;
        if (asks === 2) set({ loaded: true, roles: { frontend: { id: "frontend", color: "#f80" } } });
      },
    }));
    let asks = 0;
    const timers: (() => void)[] = [];
    const timer = { set: ((fn: () => void) => (timers.push(fn), timers.length)) as never, clear: (() => {}) as never };
    loadRolesWithRetry(store as never, [10, 20, 40], timer);
    expect(asks).toBe(1);
    expect(faceColorFor(store.getState().roles.frontend, store.getState().loaded, undefined)).toBeNull();
    timers.shift()!();
    expect(asks).toBe(2);
    expect(faceColorFor(store.getState().roles.frontend, store.getState().loaded, undefined)).toBe("#f80");
    timers.shift()!();
    expect(asks).toBe(2);
  });
});
