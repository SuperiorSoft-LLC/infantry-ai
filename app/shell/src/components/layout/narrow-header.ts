// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// MOBILE-HDR-1: what the title bar's hamburger lists below the left-panel breakpoint (layout.ts BREAKPOINTS.leftInline).
// The wide title bar is untouched; this plan only drives the narrow one (owner's pick, layout A: everything in ☰).

export type HeaderActionId =
  | "new-ticket"
  | "quick-agent"
  | "assistant"
  | "attention"
  | "theme"
  | "board"
  | "stats"
  | "setup"
  | "settings";

/** The hamburger's rows, in the wide bar's order. The right-panel button is not a row: it stays visible in the bar,
 *  next to the hamburger, for one-tap access (owner, 2026-12-01). */
export const HEADER_ACTIONS: readonly HeaderActionId[] = [
  "new-ticket",
  "quick-agent",
  "assistant",
  "attention",
  "theme",
  "board",
  "stats",
  "setup",
  "settings",
];

export interface NarrowHeaderPlan {
  /** Listed, with labels, in the hamburger menu. */
  menu: HeaderActionId[];
  /** The attention count shows as a badge on the hamburger. */
  menuBadge: boolean;
}

/** The narrow plan. `attention` is the open-attention count: 0 drops the attention row and the badge. */
export function narrowHeaderPlan(attention: number): NarrowHeaderPlan {
  const menu = HEADER_ACTIONS.filter((id) => id !== "attention" || attention > 0);
  return { menu, menuBadge: attention > 0 };
}
