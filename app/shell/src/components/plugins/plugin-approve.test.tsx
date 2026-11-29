// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// PLUGIN-APPROVE-1 (refactor plan #28): the optional-member switch and Remove go through ApprovalDialog / UninstallDialog.
import { describe, expect, it } from "vitest";
import manager from "./plugin-manager.tsx?raw";
import type { CatalogRow } from "@infantry/client";
import { optionalRow } from "./plugin-manager";

const o = { id: "x.opt", displayName: "Opt", description: "d", version: "1.0.0", app: "a" };

describe("optionalRow", () => {
  it("uses the catalog row (grants, signature) when Browse lists it", () => {
    const c = { ...optionalRow(o, []), grants: ["http"], signed: "signed" } as CatalogRow;
    expect(optionalRow(o, [c])).toBe(c);
  });
  it("falls back to the manifest facts, unsigned, no grants", () => {
    const r = optionalRow(o, []);
    expect(r).toMatchObject({ id: "x.opt", displayName: "Opt", version: "1.0.0", signed: "", grants: [] });
  });
});

describe("plugin manager acts only through the dialogs", () => {
  const s = manager;
  it("never installs or uninstalls directly from a card", () => {
    expect(s).not.toMatch(/getState\(\)\.install\(/);
    expect(s).not.toMatch(/getState\(\)\.uninstall\(/);
  });
});
