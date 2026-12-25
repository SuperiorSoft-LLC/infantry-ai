// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// POPOUT-NOTICE-1: a main window and a pop-out both host toasts; a device notice is acked (and played) once, by the main one.
import { describe, expect, it, vi } from "vitest";

const sendFrame = vi.fn();
vi.mock("@/daemon/daemon", () => ({ daemonStore: () => ({ getState: () => ({ sendFrame, onFrame: () => () => {} }) }) }));
vi.mock("@infantry/client", async (orig) => ({
  ...(await orig<typeof import("@infantry/client")>()),
  toastOfFrame: () => null,
  devicePushOf: (env: { type: string }) => (env.type === "notify_push" ? { id: "n1", toast: { tone: "info", text: "hi" }, sound: null } : null),
}));

describe("handleToastFrame", () => {
  it("two hosts (main + pop-out) send one notify_ack", async () => {
    const { handleToastFrame } = await import("./toast-host");
    const env = { type: "notify_push", data: "{}" } as Parameters<typeof handleToastFrame>[0];
    handleToastFrame(env, true);
    handleToastFrame(env, false);
    expect(sendFrame).toHaveBeenCalledTimes(1);
    expect(sendFrame.mock.calls[0][0]).toMatchObject({ type: "notify_ack" });
  });
});
