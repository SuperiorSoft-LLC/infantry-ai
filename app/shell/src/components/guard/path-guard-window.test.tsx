// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
import { describe, expect, it, vi } from "vitest";
import { createElement } from "react";
import { renderToString } from "react-dom/server";
import type { OpenPrompt } from "@infantry/client";

vi.mock("@infantry/ui", () => ({ AppDialog: () => null, Button: () => null, Chip: ({ children }: { children: unknown }) => createElement("span", null, children as never) }));
vi.mock("@/components/session/use-prompts", () => ({ usePrompts: () => undefined }));

const card = (guard: Partial<NonNullable<OpenPrompt["guard"]>> = {}): OpenPrompt => ({
  promptId: "g1", sessionId: "sess-1234-abcd", kind: "question", createdAt: 1, tool: null, input: null, question: "q", options: [],
  multiSelect: false, allowOther: false, expiresAt: null, recommended: "Deny",
  guard: { agent: "fullstack", ticket: "ticket-2d6d7cdb", paths: ["D:\\x\\a.txt"], wants: "write", guardOff: false, ...guard },
});

describe("PathGuardWindow body", () => {
  it("names the agent, ticket, path and what it wants", async () => {
    const { GuardBody } = await import("./path-guard-window");
    const html = renderToString(createElement(GuardBody, { p: card(), waiting: 0 }));
    for (const t of ["fullstack", "ticket-2d6d7cdb", "D:\\x\\a.txt", "write to"]) expect(html).toContain(t);
    expect(html).not.toContain("switched off");
    expect(html).not.toContain("more waiting");
  });
  it("says so in plain words when the guard switch is off, and counts the queue", async () => {
    const { GuardBody } = await import("./path-guard-window");
    const html = renderToString(createElement(GuardBody, { p: card({ guardOff: true, wants: "run" }), waiting: 2 }));
    expect(html).toContain("switched off");
    expect(html).toContain("run a command in");
    expect(html).toContain("2 more waiting");
  });
});
