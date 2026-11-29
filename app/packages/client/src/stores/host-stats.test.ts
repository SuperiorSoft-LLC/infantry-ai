// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
import { describe, expect, it } from "vitest";
import type { Envelope } from "../wire";
import { createHostStatsStore, hostStatsParts } from "./host-stats";

// TEXT-AGO-1: the time text is the kit's one ago(), passed in; the parts only place it.
const ago = (at: number, now: number): string => (now - at < 1000 ? "just now" : `${Math.floor((now - at) / 1000)}s ago`);

describe("hostStatsParts", () => {
  it("formats the old footer line", () => {
    const s = { freeMb: 10_854, totalMb: 32_000, agents: 2, agentsCpuPercent: 0.1 };
    expect(hostStatsParts(s, 1_000, 6_400, ago).join(" · ")).toBe("last frame 5s ago · RAM 10.6 GB free · agents CPU 0.1%");
  });
  it("leaves out what the daemon has not sent", () => {
    expect(hostStatsParts(null, null, 0, ago)).toEqual([]);
    expect(hostStatsParts({ freeMb: null, totalMb: null, agents: 0, agentsCpuPercent: null }, 100, 150, ago)).toEqual(["last frame just now"]);
  });
});

describe("createHostStatsStore", () => {
  it("keeps the stats and stamps every frame", () => {
    let tap: (e: Envelope) => void = () => {};
    let t = 10;
    const store = createHostStatsStore({ sendFrame: () => true, onFrame: (l) => ((tap = l), () => {}) }, () => t);
    tap({ type: "host_stats", data: JSON.stringify({ freeMb: 2048, totalMb: 4096, agents: 1, agentsCpuPercent: 3.5 }) });
    expect(store.getState().stats?.freeMb).toBe(2048);
    t = 20;
    tap({ type: "mail", data: "{}" });
    expect(store.getState().lastFrameAt).toBe(20);
    expect(store.getState().stats?.agentsCpuPercent).toBe(3.5);
  });
});
