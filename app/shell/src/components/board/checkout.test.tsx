// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// BOARD-CHECKOUT-2: the checkout card (slim flag strip that drags like any card) and the inline title input.
import { describe, expect, it, vi } from "vitest";
import { createElement } from "react";
import { renderToString } from "react-dom/server";
import type { BoardTicket } from "@infantry/client";
vi.mock("@/plugins/web-plugins", () => ({ useSlotFills: () => [] }));
vi.mock("./use-board", () => ({ useBoard: () => undefined, boardStore: () => ({ getState: () => ({}) }) }));
import { TicketCardView } from "./ticket-card";
import { CheckoutTitleInput, checkoutKey } from "./checkout-input";

const checkout = (extra: Partial<BoardTicket> = {}): BoardTicket => ({ id: "ticket-c1", title: "Ship 0.9", status: "todo", position: 0, ticketType: "checkout", ...extra });

describe("checkout card", () => {
  it("is a slim dashed flag strip with its title, not the full card", () => {
    const html = renderToString(createElement(TicketCardView, { t: checkout() }));
    expect(html).toContain("border-dashed");
    expect(html).toContain("Ship 0.9");
    expect(html).toContain(">checkpoint<");
    expect(html).toContain("lucide-flag");
  });

  it("wraps a long title to two lines instead of cutting it to one, the full title on hover (BOARD-VISUAL-1)", () => {
    const html = renderToString(createElement(TicketCardView, { t: checkout({ title: "Release candidate 0.9 ready" }) }));
    expect(html).toContain("line-clamp-2");
    expect(html).not.toMatch(/truncate[^"]*">Release/);
    expect(html).toContain('title="Release candidate 0.9 ready"');
  });

  it("reads reached once done", () => {
    expect(renderToString(createElement(TicketCardView, { t: checkout({ status: "done" }) }))).toContain(">reached<");
  });

  it("takes the drag props the lane gives it, and marks itself while dragging", () => {
    const html = renderToString(createElement(TicketCardView, { t: checkout(), dragging: true, role: "button", "aria-roledescription": "sortable", tabIndex: 0 } as never));
    expect(html).toContain('data-dragging="true"');
    expect(html).toContain('aria-roledescription="sortable"');
    expect(html).toContain('role="button"');
    const overlay = renderToString(createElement(TicketCardView, { t: checkout(), overlay: true }));
    expect(overlay).toContain("board-overlay");
  });
});

describe("checkout title input", () => {
  it("Enter creates a non-empty title, refuses an empty one; Esc cancels", () => {
    expect(checkoutKey("Enter", "Ship 0.9")).toBe("create");
    expect(checkoutKey("Enter", "   ")).toBe("refuse");
    expect(checkoutKey("Escape", "anything")).toBe("cancel");
    expect(checkoutKey("a", "")).toBeNull();
  });

  it("renders a labelled text box, not a native prompt", () => {
    const html = renderToString(createElement(CheckoutTitleInput, { onCreate: () => {}, onCancel: () => {} }));
    expect(html).toContain('aria-label="Checkpoint title"');
    expect(html).toContain("<input");
  });
});

// BOARD-CHECKPOINT-1: the type is "checkpoint"; an old stored "checkout" still renders as a checkpoint strip.
describe("checkpoint type", () => {
  it("renders both the new and the old spelling as a checkpoint strip", () => {
    for (const ticketType of ["checkpoint", "checkout"]) {
      expect(renderToString(createElement(TicketCardView, { t: checkout({ ticketType }) }))).toContain(">checkpoint<");
    }
  });
});
