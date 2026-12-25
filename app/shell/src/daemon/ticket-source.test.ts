// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// CACHE-ONE-1: an agent's "review" comes from the board store; a ticket deleted from the board drops it.
import { describe, expect, it } from "vitest";
import type { SessionView } from "@infantry/client";
import { ticketSource, toAgent } from "./agents";

const view = { record: { id: "s-1", provider: "claude", workingDir: "/w", spawnedAt: 0, lastHeartbeat: 0, state: "IDLE", role: "pm", ticketId: "ticket-1" }, usage: {} } as unknown as SessionView;
const stale = { "ticket-1": { id: "ticket-1", title: "A", status: "pending" } };

describe("ticket source", () => {
  it("a deleted ticket drops its review", () => {
    expect(toAgent(view, {}, ticketSource({ loaded: true, tickets: stale }, stale)).status).toBe("review");
    expect(toAgent(view, {}, ticketSource({ loaded: true, tickets: {} }, stale)).status).toBe("idle");
  });
  it("the daemon copy stands in until the board loads", () => {
    expect(ticketSource({ loaded: false, tickets: {} }, stale)).toBe(stale);
  });
});
