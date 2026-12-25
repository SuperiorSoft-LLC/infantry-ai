// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// BOARD-COLLAPSE-1: a collapsed lane is a narrow strip (rotated name, count) that expands on click and still takes drops.
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { DndContext } from "@dnd-kit/core";
import type { BoardTicket } from "@infantry/client";
import { CollapsedStrip, Lane, collapseKey, laneDropId, laneWidthClass, readCollapsed, writeCollapsed } from "./lane";

const mem = new Map<string, string>();
beforeEach(() => {
  mem.clear();
  vi.stubGlobal("localStorage", { getItem: (k: string) => mem.get(k) ?? null, setItem: (k: string, v: string) => void mem.set(k, v) });
});

const t = (id: string): BoardTicket => ({ id, title: id, status: "todo", position: 0 });
const lane = (project: string | null) =>
  renderToString(createElement(DndContext, null, createElement(Lane, { status: "todo", title: "To do", tickets: [t("a"), t("b")], total: 3, over: false, onOpen: () => {}, project })));

describe("collapsed lane", () => {
  it("is a 40px strip while expanded lanes share the width", () => {
    expect(laneWidthClass(true, false)).toContain("w-10");
    expect(laneWidthClass(true, false)).toContain("flex-none");
    expect(laneWidthClass(false, false)).toContain("flex-1");
    expect(laneWidthClass(false, true)).toContain("basis-full");
  });

  it("renders a strip with the rotated name and count, and no cards", () => {
    writeCollapsed("p1", "todo", true);
    const html = lane("p1");
    expect(html).toContain('data-collapsed="true"');
    expect(html).toContain("w-10");
    expect(html).toContain("vertical-rl");
    expect(html).toContain("2 of 3");
    expect(html).toContain('aria-expanded="false"');
    expect(html).not.toContain("Nothing here");
    expect(html).not.toContain('aria-label="a (');
  });

  it("is remembered per project", () => {
    writeCollapsed("p1", "todo", true);
    expect(readCollapsed("p1")).toEqual(["todo"]);
    expect(readCollapsed("p2")).toEqual([]);
    expect(collapseKey("p1")).not.toBe(collapseKey(null));
  });

  it("expands on click of the strip", () => {
    const onExpand = vi.fn();
    const el = CollapsedStrip({ title: "To do", count: 2, onExpand });
    expect(el.type).toBe("button");
    expect(el.props["aria-expanded"]).toBe(false);
    el.props.onClick();
    expect(onExpand).toHaveBeenCalledOnce();
  });

  it("keeps the lane drop id so a drop on the strip moves the card there", async () => {
    const { laneOfOver } = await import("./board-dialog");
    expect(laneOfOver(laneDropId("in_progress"))).toBe("in_progress");
  });
});
