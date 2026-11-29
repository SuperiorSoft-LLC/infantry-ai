// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// POPOUT-PROJECTS-1: the projects store loads itself on link open in every window, even when made after the link's
// first burst (a pop-out mounts no component that asked for it, so the composer said "Syncing…" for good).
import { describe, expect, it, vi } from "vitest";
import { createStore } from "zustand/vanilla";

const link = createStore(() => ({ connection: { state: "connecting" as string } }));
vi.mock("@/daemon/daemon", () => ({ daemonStore: () => link, useDaemon: () => null }));

describe("loadProjectsOnLinkOpen", () => {
  it("asks the list on each open, not on other link changes", async () => {
    const { loadProjectsOnLinkOpen } = await import("./use-projects");
    const ensureLoaded = vi.fn();
    const projects = createStore(() => ({ ensureLoaded })) as never;
    const stop = loadProjectsOnLinkOpen(projects);
    expect(ensureLoaded).not.toHaveBeenCalled();
    link.setState({ connection: { state: "open" } });
    link.setState({ connection: { state: "open" } });
    expect(ensureLoaded).toHaveBeenCalledTimes(1);
    link.setState({ connection: { state: "closed" } });
    link.setState({ connection: { state: "open" } });
    expect(ensureLoaded).toHaveBeenCalledTimes(2);
    stop();
  });

  it("asks at once when the store is made after the link opened (the pop-out case)", async () => {
    const { loadProjectsOnLinkOpen } = await import("./use-projects");
    const ensureLoaded = vi.fn();
    loadProjectsOnLinkOpen(createStore(() => ({ ensureLoaded })) as never)();
    expect(ensureLoaded).toHaveBeenCalledTimes(1);
  });
});

describe("current project across windows (PROJECTS-CURRENT-1)", () => {
  it("a pick saved by another window becomes this window's current project", async () => {
    const { followCurrentProject, CURRENT_PROJECT_KEY } = await import("./use-projects");
    const select = vi.fn();
    const projects = createStore(() => ({ projects: [{ id: "p1" }, { id: "p2" }], select })) as never;
    const win = new EventTarget();
    vi.stubGlobal("window", win);
    const fire = (key: string, newValue: string) => win.dispatchEvent(Object.assign(new Event("storage"), { key, newValue }));
    const stop = followCurrentProject(projects);
    fire(CURRENT_PROJECT_KEY, "p2");
    fire(CURRENT_PROJECT_KEY, "gone");
    fire("other", "p1");
    expect(select.mock.calls).toEqual([["p2"]]);
    stop();
    fire(CURRENT_PROJECT_KEY, "p1");
    expect(select).toHaveBeenCalledTimes(1);
    vi.unstubAllGlobals();
  });

  it("the device memory survives storage that throws", async () => {
    const { deviceCurrentProject } = await import("./use-projects");
    const off = () => { throw new Error("off"); };
    vi.stubGlobal("localStorage", { getItem: off, setItem: off, removeItem: off });
    expect(deviceCurrentProject.load()).toBeNull();
    expect(() => deviceCurrentProject.save("p1")).not.toThrow();
    const kept = new Map<string, string>();
    vi.stubGlobal("localStorage", { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => kept.set(k, v), removeItem: (k: string) => kept.delete(k) });
    deviceCurrentProject.save("p2");
    expect(deviceCurrentProject.load()).toBe("p2");
    vi.unstubAllGlobals();
  });
});
