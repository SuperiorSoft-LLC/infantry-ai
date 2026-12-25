// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// PLAN-MODE-1: the mode picker shows Normal and Plan, marks the picked one, and says what Plan does.
import { describe, expect, it } from "vitest";
import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { ModePicker, MODE_HINT } from "./mode-picker";

describe("ModePicker", () => {
  it("offers Normal and Plan with no typing, Normal by default", () => {
    const html = renderToString(createElement(ModePicker, { idPrefix: "t", value: "normal", onChange: () => {} }));
    expect(html).toContain("Normal");
    expect(html).toContain("Plan");
    expect(html).toMatch(/aria-label="Normal"[^>]*data-state="on"|data-state="on"[^>]*aria-label="Normal"/);
    expect(html).toContain(MODE_HINT.normal);
  });

  it("explains plan mode when Plan is picked", () => {
    const html = renderToString(createElement(ModePicker, { idPrefix: "t", value: "plan", onChange: () => {} }));
    expect(html).toContain("refused until you approve");
  });
});
