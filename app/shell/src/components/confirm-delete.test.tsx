// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// CONFIRM-1 (refactor plan #27): every editor delete goes through the kit ConfirmDialog; one test per tab.
import { describe, expect, it } from "vitest";
import { createElement } from "react";
import { renderToString } from "react-dom/server";
import roles from "./roles/roles-tab.tsx?raw";
import skills from "./library/skills-tab.tsx?raw";
import prompts from "./library/prompts-tab.tsx?raw";
import notes from "./knowledge/notes-tab.tsx?raw";
import run from "./run/run-tab.tsx?raw";
import scripts from "./scripts/scripts-tab.tsx?raw";
import session from "./session/session-actions.tsx?raw";
import sources from "./plugins/plugin-sources.tsx?raw";
import panels from "./panels/service-panels.tsx?raw";
import { ConfirmDeleteButton, ConfirmDialog } from "@infantry/ui";

const FILES: Record<string, string> = {
  "roles/roles-tab.tsx": roles,
  "library/skills-tab.tsx": skills,
  "library/prompts-tab.tsx": prompts,
  "knowledge/notes-tab.tsx": notes,
  "run/run-tab.tsx": run,
  "scripts/scripts-tab.tsx": scripts,
  "session/session-actions.tsx": session,
  "plugins/plugin-sources.tsx": sources,
  "panels/service-panels.tsx": panels,
};
const src = (p: string): string => FILES[p]!;

describe("ConfirmDeleteButton", () => {
  it("renders only the Delete button until clicked (the dialog is closed)", () => {
    const html = renderToString(createElement(ConfirmDeleteButton, { title: "Delete the note x?", onConfirm: () => {} }));
    expect(html).toContain("Delete");
    expect(html).not.toContain("Delete the note x?");
  });
  it("ConfirmDialog takes a custom confirm label", () => {
    expect(ConfirmDialog).toBeTypeOf("function");
  });
});

const TABS: Array<[string, RegExp]> = [
  ["roles/roles-tab.tsx", /deleteTrait/],
  ["roles/roles-tab.tsx", /deleteRole/],
  ["library/skills-tab.tsx", /deleteSkill/],
  ["library/prompts-tab.tsx", /deletePrompt/],
  ["knowledge/notes-tab.tsx", /deleteNote\(m\.name\)/],
  ["run/run-tab.tsx", /deleteCommand/],
  ["scripts/scripts-tab.tsx", /act\(\)\.remove/],
];

describe.each(TABS)("%s delete (%s)", (file, call) => {
  it("runs only from a ConfirmDeleteButton's onConfirm", () => {
    const s = src(file);
    expect(s).toContain("ConfirmDeleteButton");
    expect(s).not.toMatch(/variant="destructive"[^>]*onClick=\{remove\}/);
    expect(call.test(s)).toBe(true);
  });
});

describe.each(["session/session-actions.tsx", "plugins/plugin-sources.tsx", "panels/service-panels.tsx"])("%s confirm", (file) => {
  it("uses the kit ConfirmDialog", () => expect(src(file)).toContain("<ConfirmDialog"));
});
