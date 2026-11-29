// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// POPOUT-DIALOGS-1: the composer's tools open their dialogs in a pop-out window too (the pop-out mounts the same hosts).
import { describe, expect, it, vi } from "vitest";
import { createElement } from "react";
import { renderToString } from "react-dom/server";

// renderToString reads a zustand store's initial state (the server snapshot); read the live one instead.
vi.mock("zustand", async (orig) => ({
  ...(await orig<typeof import("zustand")>()),
  useStore: (s: { getState: () => unknown }, sel?: (v: unknown) => unknown) => (sel ? sel(s.getState()) : s.getState()),
}));
vi.mock("@infantry/ui", () => ({
  AppDialog: ({ title }: { title: string }) => createElement("div", { "data-dialog": title }),
  Button: () => null,
  Input: () => null,
}));
vi.mock("@/daemon/daemon", () => ({ useDaemon: () => undefined, daemonStore: () => ({ getState: () => ({ onFrame: () => () => {} }) }) }));
vi.mock("@/daemon/agents", () => ({ useAgent: () => null }));
vi.mock("@/components/dialogs/new-agent-dialog", () => ({ useLauncher: () => ({ harnesses: [], catalog: [] }) }));
vi.mock("@/components/dialogs/context-limit-field", () => ({ ContextLimitField: () => null }));
vi.mock("@/components/dialogs/executor-picker", () => ({ ExecutorPicker: () => null }));
vi.mock("@/components/dialogs/dialog-host", () => ({ DialogHost: () => createElement("div", { "data-host": "dialogs" }) }));
vi.mock("@/components/layout/toast-host", () => ({ ToastHost: () => null }));
vi.mock("@/plugins/use-plugins", () => ({ usePluginsLoaded: () => undefined }));
vi.mock("./chat-panel", () => ({ ChatPanel: () => null }));

describe("PopoutView", () => {
  it("draws the Switch agent dialog the composer opens", async () => {
    const { PopoutView } = await import("./popout-view");
    const { openSessionDialog } = await import("./session-actions");
    expect(renderToString(createElement(PopoutView, { sessionId: "s1" }))).not.toContain("data-dialog");
    openSessionDialog("swap", "s1");
    const html = renderToString(createElement(PopoutView, { sessionId: "s1" }));
    expect(html).toContain('data-dialog="Switch provider or model"');
    expect(html).toContain('data-host="dialogs"'); // New agent (ui.dialog) draws in the pop-out too
  });
});
