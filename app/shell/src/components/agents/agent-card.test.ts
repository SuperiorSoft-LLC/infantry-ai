import { describe, expect, it } from "vitest";
import { cardActivity, cardStateClasses } from "./agent-card";

describe("PULSE-BORDER-1 agent card border", () => {
  it("pulses while working", () => expect(cardStateClasses(true, false)).toContain("border-pulse"));
  it("does not pulse while idle", () => expect(cardStateClasses(false, false)).not.toContain("border-pulse"));
  it("working and stale: red ring and pulsing border together", () => {
    const c = cardStateClasses(true, true);
    expect(c).toContain("border-pulse");
    expect(c).toContain("ring-danger/50");
  });
});

describe("AGENT-ACTIVITY-1 card timer", () => {
  it("shows the session's own activity when the agent has nothing newer", () => {
    expect(cardActivity({ activityAt: 5 })).toEqual({ at: 5, title: "Last activity" });
  });
  it("shows the agent's newer activity in another session, and names it", () => {
    const c = cardActivity({ activityAt: 5, agentActivity: { at: 50, sessionId: "w0rker99", ticketId: "abcdef12", ticketTitle: "Ship it" } });
    expect(c.at).toBe(50);
    expect(c.title).toBe("Last activity of this agent: session w0rker99 on ticket abcdef12 (Ship it)");
  });
});
