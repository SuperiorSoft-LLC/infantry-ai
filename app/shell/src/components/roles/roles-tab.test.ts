// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// ROLES-FACE-1 (refactor plan #22): the Roles tab draws the one face colour, and open-and-save keeps it.
import { describe, expect, it } from "vitest";
import { DEFAULT_ROLE_COLOR, roleFaceColor } from "@/components/agents/agent-avatar";
import { roleSave } from "./roles-tab";

const draft = (role: { color?: string; avatar?: { color?: string } | null }, color?: string) => {
  const face = roleFaceColor(role);
  return { name: " QA ", color: color ?? face, color0: face, icon: "qa", description: "", persona: "" };
};

describe("ROLES-FACE-1 open-and-save", () => {
  it("keeps a colourless role's face colour (writes no colour)", () => {
    const saved = roleSave(draft({ color: "" }), "qa");
    expect("color" in saved).toBe(false);
    expect(roleFaceColor({ color: "", ...saved })).toBe(DEFAULT_ROLE_COLOR);
  });
  it("keeps a role's avatar colour", () => {
    const role = { color: "#f80", avatar: { color: "#0f0" } };
    const saved = roleSave(draft(role), "qa");
    expect(roleFaceColor({ ...role, ...saved })).toBe("#0f0");
  });
  it("writes the colour the user picked", () => {
    expect(roleSave(draft({ color: "#f80" }, "#123456"), "qa").color).toBe("#123456");
  });
});
