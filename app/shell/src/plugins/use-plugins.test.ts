// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// POPOUT-PLUGINS-1: every window (a pop-out included) re-reads the plugin list when its link opens, so slot fills arrive.
import { describe, expect, it, vi } from "vitest";
import { createStore } from "zustand/vanilla";

const link = createStore(() => ({ connection: { state: "connecting" as string } }));
const refresh = vi.fn();
vi.mock("@/daemon/daemon", () => ({ daemonStore: () => link, useDaemon: () => null }));
vi.mock("@infantry/client", () => ({
  createPluginsStore: () => createStore(() => ({ plugins: [], loaded: false, refresh })),
  createHealthStore: () => createStore(() => ({})),
  slotRegistry: () => null,
}));

describe("refreshPluginsOnLinkOpen", () => {
  it("refreshes on each open, not on other link changes", async () => {
    const { refreshPluginsOnLinkOpen } = await import("./use-plugins");
    const stop = refreshPluginsOnLinkOpen();
    expect(refresh).not.toHaveBeenCalled();
    link.setState({ connection: { state: "open" } });
    expect(refresh).toHaveBeenCalledTimes(1);
    link.setState({ connection: { state: "open" } });
    expect(refresh).toHaveBeenCalledTimes(1);
    link.setState({ connection: { state: "closed" } });
    link.setState({ connection: { state: "open" } });
    expect(refresh).toHaveBeenCalledTimes(2);
    stop();
  });

  it("refreshes at once when the link is already open", async () => {
    refresh.mockClear();
    const { refreshPluginsOnLinkOpen } = await import("./use-plugins");
    refreshPluginsOnLinkOpen()();
    expect(refresh).toHaveBeenCalledTimes(1);
  });
});
