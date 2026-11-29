// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
import { describe, expect, it } from "vitest";
import { DEFAULT_ROLE_COLOR, roleFaceColor } from "./agent-avatar";

describe("roleFaceColor", () => {
  it("prefers the avatar colour, then the role colour", () => {
    expect(roleFaceColor({ color: "#f80", avatar: { color: "#0f0" } })).toBe("#0f0");
    expect(roleFaceColor({ color: "#f80", avatar: null })).toBe("#f80");
  });
  it("is the same for the same role in every window", () => {
    const role = { color: "#f80" };
    expect(roleFaceColor(role)).toBe(roleFaceColor({ ...role }));
  });
  it("falls back only when the role is unknown", () => {
    expect(roleFaceColor(undefined)).toBe(DEFAULT_ROLE_COLOR);
  });
});
