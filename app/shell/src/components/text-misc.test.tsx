// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// TEXT-MISC-1 (refactor plan #30, 13b-e): one RefusalBanner, one session label, one attention row, Markdown for agent text.
import { describe, expect, it } from "vitest";
import { createElement } from "react";
import { renderToString } from "react-dom/server";
import type { AttentionItem, SessionView } from "@infantry/client";
import { RefusalBanner } from "@infantry/ui";
import { sessionLabel, toAgent } from "@/daemon/agents";
import { AttentionRow } from "./usage/attention-row";
import board from "./board/board-dialog.tsx?raw";
import mail from "./mail/mail-tab.tsx?raw";
import declared from "./settings/declared-settings.tsx?raw";
import providers from "./settings/providers-panel.tsx?raw";
import attention from "./usage/attention-panel.tsx?raw";
import usage from "./usage/usage-panel.tsx?raw";
import session from "./session/session-actions.tsx?raw";
import decision from "./mail/decision-card.tsx?raw";
import prompt from "./session/prompt-cards.tsx?raw";
import notes from "./knowledge/notes-tab.tsx?raw";
import notify from "./board/ticket-notify.tsx?raw";

const record = (o: Partial<SessionView["record"]> = {}): SessionView["record"] =>
  ({ id: "abcdef1234567890", provider: "claude", workingDir: "/w", spawnedAt: 0, lastHeartbeat: 0, state: "IDLE", role: "pm", ...o }) as SessionView["record"];

describe("refusal banners", () => {
  it("every refusal copy uses the kit RefusalBanner", () => {
    for (const src of [board, mail, declared, providers, attention, usage, session]) {
      expect(src).toContain("<RefusalBanner");
      expect(src).not.toMatch(/role="alert" className="[^"]*border-danger/);
    }
  });
  it("renders without a Dismiss when there is nothing to dismiss", () => {
    const html = renderToString(createElement(RefusalBanner, { text: "No." }));
    expect(html).toContain('role="alert"');
    expect(html).not.toContain("Dismiss");
    expect(renderToString(createElement(RefusalBanner, { text: "No.", onDismiss: () => {}, dismissLabel: "OK" }))).toContain("OK");
  });
});

describe("session labels", () => {
  it("lists and pickers name a session like the sidebar does", () => {
    const r = record({ displayName: "Builder" });
    const agent = toAgent({ record: r, usage: {} } as unknown as SessionView, {}, {});
    expect(sessionLabel(r)).toBe(`${agent.name} · ${agent.sessionId}`);
    expect(sessionLabel(r)).toBe("Builder · abcdef12");
    expect(sessionLabel(record())).toBe("Pm · abcdef12");
    expect(notify).not.toContain("slice(-8)");
  });
});

describe("attention row", () => {
  const item = (o: Partial<AttentionItem>): AttentionItem => ({ id: "a1", at: Date.now(), kind: "notice", triggerId: null, ticketId: null, podId: null, sessionId: null, outcome: "inbox:mail", detail: "hello", ackedAt: null, ...o });
  it("strips the inbox prefix and offers Mark read", () => {
    const html = renderToString(createElement(AttentionRow, { item: item({}), onRead: () => {} }));
    expect(html).toContain(">mail<");
    expect(html).not.toContain("inbox:");
    expect(html).toContain("Mark read");
  });
  it("a failure keeps its outcome line", () => {
    const html = renderToString(createElement(AttentionRow, { item: item({ kind: "hook_fail", outcome: "script crashed" }), onRead: () => {} }));
    expect(html).toContain("hook_fail");
    expect(html).toContain("script crashed");
  });
});

describe("agent text renders as Markdown", () => {
  it("mail, decisions, prompts and notes use Markdown", () => {
    for (const src of [mail, decision, prompt, notes]) expect(src).toContain("<Markdown text=");
  });
});
