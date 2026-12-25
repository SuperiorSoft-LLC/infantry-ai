// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// SETTINGS-FIELDS-1 (refactor plan #18): scoped rows use ConfigCard's one field editor, so a `checkbox` field is a
// switch that saves a boolean (it was a text box saving the string "true"), and only target-scoped fields are listed.
import { describe, expect, it } from "vitest";
import { createElement } from "react";
import { renderToString } from "react-dom/server";
import type { ConfigField } from "@infantry/client";
import { FieldControl } from "@/components/settings/config-card";
import { editorField, scopedWriteValue, TARGET_SCOPES } from "./settings-page";

const chatCards: ConfigField = { key: "chat.cards", type: "checkbox", label: "Chat cards", scope: "project" } as ConfigField;

describe("SETTINGS-FIELDS-1 scoped field editor", () => {
  it("draws a checkbox field as a switch, not a text box", () => {
    const html = renderToString(createElement(FieldControl, { field: editorField(chatCards), value: false, onChange: () => {}, onCommit: () => {} }));
    expect(html).toContain('role="switch"');
    expect(html).not.toContain('type="text"');
  });
  it("saves a boolean for a checkbox field", () => {
    expect(scopedWriteValue(chatCards, true)).toEqual({ value: true });
    expect(scopedWriteValue(chatCards, false)).toEqual({ value: false });
  });
  it("saves a number for a number field and refuses one out of range", () => {
    const n = { key: "lanes.max", type: "number", min: 1, max: 5, scope: "project" } as ConfigField;
    expect(scopedWriteValue(n, "3")).toEqual({ value: 3 });
    expect(scopedWriteValue(n, "9").error).toMatch(/At most 5/);
    expect(scopedWriteValue(n, "")).toEqual({});
  });
  it("maps the old boolean/int names onto the one editor", () => {
    expect(editorField({ key: "a", type: "boolean" } as ConfigField).type).toBe("checkbox");
    expect(editorField({ key: "b", type: "int" } as ConfigField).type).toBe("number");
  });
  it("lists only project, role and session fields", () => {
    expect(["project", "role", "session"].every((s) => TARGET_SCOPES.has(s))).toBe(true);
    expect(["app", "daemon", "device"].some((s) => TARGET_SCOPES.has(s))).toBe(false);
  });
});
