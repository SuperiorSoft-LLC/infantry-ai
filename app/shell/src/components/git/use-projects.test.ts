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
