// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// SESSION-NAME-1: the card shows the session's display name; blank falls back to the role name, the role stays.
import { describe, expect, it } from "vitest";
import { applyToView, Frame, type Envelope, type SessionView } from "@infantry/client";
import { agentLatest, COMPACTING_LABEL, toAgent } from "./agents";

const view = (displayName?: string | null): SessionView =>
  ({
    record: { id: "s-1234567890", provider: "claude", workingDir: "/w", spawnedAt: 0, lastHeartbeat: 0, state: "IDLE", role: "pm", displayName },
    items: [], cursor: 0, status: null, usage: {}, lastLine: "", activityAt: 0, activityLog: [],
  }) as unknown as SessionView;

describe("toAgent display name", () => {
  it("shows the display name and keeps the role", () => {
    const a = toAgent(view("PM - releases"), {}, {});
    expect(a.name).toBe("PM - releases");
    expect(a.roleId).toBe("pm");
  });
  it("falls back to the role name when blank", () => {
    expect(toAgent(view(""), {}, {}).name).toBe("Pm");
    expect(toAgent(view(null), {}, {}).name).toBe("Pm");
  });
});

// STUCK-RUNNING-1: an idle session with background tasks reads idle, never Running.
describe("toAgent background at rest", () => {
  const bgView = (state: string, turnActive: boolean) =>
    ({
      record: { id: "s-1", provider: "claude", workingDir: "/w", spawnedAt: 0, lastHeartbeat: 0, state, turnActive, backgroundTasks: [{ id: "b1", label: "sleep 600", startedAt: 0 }, { id: "m1", label: "Monitor", startedAt: 0 }] },
      items: [], cursor: 0, status: null, usage: {}, lastLine: "", activityAt: 0, activityLog: [],
    }) as unknown as SessionView;
  it("idle with tasks: status idle, line 'idle · 2 background'", () => {
    const a = toAgent(bgView("IDLE", false), {}, {});
    expect(a.status).toBe("idle");
    expect(a.statusLine).toBe("idle · 2 background");
    expect(a.backgroundTasks?.length).toBe(2);
  });
  it("a running turn still reads working", () => {
    expect(toAgent(bgView("BUSY", true), {}, {}).status).toBe("working");
  });
  // INFANTRY BUG 3d496b35: the count is the record's list, nothing kept on the client: once the daemon drops the tasks
  // (they ended, their CLI is gone, or no end was seen past the bound) the tag and the "N background" line go.
  it("tasks the daemon dropped leave no count behind", () => {
    const v = bgView("IDLE", false);
    expect(toAgent(v, {}, {}).backgroundTasks?.length).toBe(2);
    const dropped = { ...v, record: { ...v.record, backgroundTasks: [] } } as unknown as SessionView;
    const a = toAgent(dropped, {}, {});
    expect(a.backgroundTasks).toBeUndefined();
    expect(a.statusLine).toBe("idle");
  });
});

// PARITY-AUDIT-1 #18: the compacting status shows on the card line and clears on its end or the turn's finish.
describe("toAgent compacting", () => {
  const base = () =>
    ({
      record: { id: "s-c", provider: "claude", workingDir: "/w", spawnedAt: 0, lastHeartbeat: 0, state: "BUSY", turnActive: true },
      items: [], cursor: 0, status: null, usage: {}, lastLine: "", activityAt: 0, activityLog: [],
    }) as unknown as SessionView;
  const frame = (type: string, data: unknown, sequence: number) => ({ type, data: JSON.stringify(data), sequence, sessionId: "s-c" }) as unknown as Envelope;
  it("shows while compacting and clears on the end status", () => {
    let v = applyToView(base(), [frame(Frame.STATUS, { state: "BUSY", detail: "", compacting: true }, 1)]);
    expect(toAgent(v, {}, {}).statusLine).toBe(COMPACTING_LABEL);
    v = applyToView(v, [frame(Frame.STATUS, { state: "BUSY", detail: "", tool: "Bash", activity: "ls" }, 2)]);
    expect(toAgent(v, {}, {}).statusLine).toBe(COMPACTING_LABEL);
    v = applyToView(v, [frame(Frame.STATUS, { state: "BUSY", detail: "", compacting: false }, 3)]);
    expect(toAgent(v, {}, {}).statusLine).not.toBe(COMPACTING_LABEL);
  });
  it("a finished turn clears it", () => {
    let v = applyToView(base(), [frame(Frame.STATUS, { state: "BUSY", detail: "", compacting: true }, 1)]);
    v = applyToView(v, [frame(Frame.FINISHED, { outcome: "COMPLETED" }, 2)]);
    expect(toAgent(v, {}, {}).statusLine).not.toBe(COMPACTING_LABEL);
  });
});

// AGENT-ACTIVITY-1: the card shows the agent's newest activity across all its sessions, including a ticket worker
// session removed after its ticket (the daemon keeps it as the profile's lastActivity).
describe("agent latest activity", () => {
  const H = 3_600_000;
  const now = 10 * H;
  const old = {
    record: { id: "ca0226a1-old", provider: "claude", workingDir: "/w", spawnedAt: 0, lastHeartbeat: now - 8 * H, state: "EXITED", role: "devops", agentId: "agent-dev", ticketId: "ticket-07ba6cd6" },
    items: [], cursor: 0, status: null, usage: {}, lastLine: "", activityAt: now - 8 * H, activityLog: [],
  } as unknown as SessionView;
  const profile = (lastActivity?: { at: number; sessionId: string; ticketId?: string }) => ({
    "agent-dev": { id: "agent-dev", name: "Devops", role: "devops", lastActivity },
  });
  it("a removed worker session's newer turn is what the card shows", () => {
    const profiles = profile({ at: now - 2 * H, sessionId: "w0rker99-gone", ticketId: "ticket-abcdef12" });
    const latest = agentLatest([old], profiles);
    const a = toAgent(old, profiles, { "ticket-abcdef12": { id: "ticket-abcdef12", title: "Ship it" } }, [], latest["agent-dev"]);
    expect(a.activityAt).toBe(now - 8 * H);
    expect(a.agentActivity).toEqual({ at: now - 2 * H, sessionId: "w0rker99", ticketId: "abcdef12", ticketTitle: "Ship it" });
  });
  it("a newer live session of the same agent counts too", () => {
    const live = { ...old, record: { ...old.record, id: "live-session", state: "IDLE", ticketId: "ticket-11112222" }, activityAt: now - 60_000 } as unknown as SessionView;
    const latest = agentLatest([old, live], profile({ at: now - 2 * H, sessionId: "gone" }));
    expect(latest["agent-dev"]).toEqual({ at: now - 60_000, sessionId: "live-session", ticketId: "ticket-11112222" });
    expect(toAgent(live, profile(), {}, [], latest["agent-dev"]).agentActivity).toBeUndefined();
  });
  it("an older kept activity never replaces the session's own newer one", () => {
    const profiles = profile({ at: now - 9 * H, sessionId: "gone" });
    expect(toAgent(old, profiles, {}, [], agentLatest([old], profiles)["agent-dev"]).agentActivity).toBeUndefined();
  });
  it("a session with no saved agent profile is left alone", () => {
    expect(agentLatest([old], {})).toEqual({});
  });
});

// INFANTRY-UPDATE-0822: a long-lived PM session that took a turn minutes ago read "17h ago": the window's live stamp
// was stale (frames missed or replayed) while the session list had already brought the newer record.
describe("card time from the session's own record", () => {
  const H = 3_600_000;
  const now = 100 * H;
  const pm = (rec: Record<string, unknown>, activityAt: number) =>
    ({
      record: { id: "e0448476-pm", provider: "claude", workingDir: "/w", spawnedAt: now - 90 * H, lastHeartbeat: now - 17 * H, state: "IDLE", role: "pm", ...rec },
      items: [], cursor: 0, status: null, usage: {}, lastLine: "", activityAt, activityLog: [],
    }) as unknown as SessionView;
  it("a newer turn in the record wins over a stale live stamp", () => {
    const v = pm({ lastTurnAt: now - 3 * 60_000, lastOutputAt: now - 2 * 60_000, lastEventAt: now - 2 * 60_000 }, now - 17 * H);
    expect(toAgent(v, {}, {}).activityAt).toBe(now - 2 * 60_000);
  });
  it("a session record pushed by the daemon moves the card (a session frame alone stamps nothing)", () => {
    const stale = pm({}, now - 17 * H);
    const rec = { ...stale.record, lastTurnAt: now - 60_000, lastEventAt: now - 60_000 };
    const v = applyToView(stale, [{ type: Frame.SESSION, sessionId: rec.id, data: JSON.stringify(rec) } as Envelope]);
    expect(toAgent(v, {}, {}).activityAt).toBe(now - 60_000);
  });
  it("a live frame newer than the record keeps the card ticking from it", () => {
    const v = pm({ lastTurnAt: now - 10 * 60_000 }, now - 5_000);
    expect(toAgent(v, {}, {}).activityAt).toBe(now - 5_000);
  });
  it("the agent's latest activity uses the same rule", () => {
    const v = pm({ agentId: "agent-pm", lastTurnAt: now - 60_000 }, now - 17 * H);
    expect(agentLatest([v], { "agent-pm": { id: "agent-pm", name: "PM", role: "pm" } } as never)["agent-pm"].at).toBe(now - 60_000);
  });
});
