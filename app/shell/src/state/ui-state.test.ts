// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// POPOUT-PREFS-1: a theme or UI size saved in another window (a `storage` event) reaches this one.
import { describe, expect, it, vi } from "vitest";

describe("followThemeAndScale", () => {
  it("a storage event changes the theme and scale", async () => {
    const data = new Map<string, string>();
    vi.stubGlobal("localStorage", { getItem: (k: string) => data.get(k) ?? null, setItem: (k: string, v: string) => data.set(k, v) });
    const bus = new EventTarget();
    vi.stubGlobal("addEventListener", bus.addEventListener.bind(bus));
    vi.stubGlobal("removeEventListener", bus.removeEventListener.bind(bus));
    const { followThemeAndScale } = await import("./ui-state");
    const apply = vi.fn();
    const stop = followThemeAndScale(apply);
    data.set("infantry.theme", "light");
    data.set("infantry.uiScale", "1.15");
    bus.dispatchEvent(new Event("storage"));
    expect(apply).toHaveBeenLastCalledWith({ theme: "light", uiScale: 1.15 });
    stop();
    bus.dispatchEvent(new Event("storage"));
    expect(apply).toHaveBeenCalledTimes(1);
    vi.unstubAllGlobals();
  });
});
