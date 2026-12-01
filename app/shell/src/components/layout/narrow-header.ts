// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// MOBILE-HDR-1: where each title-bar action goes below the left-panel breakpoint (layout.ts BREAKPOINTS.leftInline).
// The wide title bar is untouched; this plan only drives the narrow one.
// TEMPORARY: three variants behind a dev switch (`?hdr=A|B|C`, or localStorage `infantry.dev.hdrVariant`) so the owner
// can pick one; the chosen one stays and the switch goes.

export type HeaderVariant = "A" | "B" | "C";

export type HeaderActionId =
  | "new-ticket"
  | "quick-agent"
  | "assistant"
  | "attention"
  | "side-panel"
  | "theme"
  | "board"
  | "stats"
  | "setup"
  | "settings";

/** Every action, in the wide bar's order. */
export const HEADER_ACTIONS: readonly HeaderActionId[] = [
  "new-ticket",
  "quick-agent",
  "assistant",
  "attention",
  "side-panel",
  "theme",
  "board",
  "stats",
  "setup",
  "settings",
];

export interface NarrowHeaderPlan {
  /** Shown in the top bar, beside the hamburger. */
  bar: HeaderActionId[];
  /** Listed, with labels, in the hamburger menu. */
  menu: HeaderActionId[];
  /** Shown in the bottom action bar (variant C only). */
  bottom: HeaderActionId[];
  /** The attention count shows as a badge on the hamburger (it is not visible elsewhere). */
  menuBadge: boolean;
}

const BAR: Record<HeaderVariant, readonly HeaderActionId[]> = { A: [], B: ["new-ticket", "attention"], C: [] };
const BOTTOM: Record<HeaderVariant, readonly HeaderActionId[]> = {
  A: [],
  B: [],
  C: ["new-ticket", "quick-agent", "assistant", "board", "attention"],
};

/** The plan for one variant. `attention` is the open-attention count: 0 drops the attention action everywhere. */
export function narrowHeaderPlan(variant: HeaderVariant, attention: number): NarrowHeaderPlan {
  const keep = (id: HeaderActionId) => id !== "attention" || attention > 0;
  const bar = BAR[variant].filter(keep);
  const bottom = BOTTOM[variant].filter(keep);
  const menu = HEADER_ACTIONS.filter((id) => keep(id) && !bar.includes(id) && !bottom.includes(id));
  return { bar, menu, bottom, menuBadge: menu.includes("attention") };
}

export const HDR_VARIANT_KEY = "infantry.dev.hdrVariant";

export function parseHeaderVariant(v: string | null | undefined): HeaderVariant | null {
  const u = (v ?? "").trim().toUpperCase();
  return u === "A" || u === "B" || u === "C" ? u : null;
}

/** TEMPORARY dev switch: `?hdr=` wins (and is remembered), then localStorage, then A. */
export function devHeaderVariant(): HeaderVariant {
  if (typeof window === "undefined") return "A";
  try {
    const q = parseHeaderVariant(new URLSearchParams(window.location.search).get("hdr"));
    if (q) {
      window.localStorage.setItem(HDR_VARIANT_KEY, q);
      return q;
    }
    return parseHeaderVariant(window.localStorage.getItem(HDR_VARIANT_KEY)) ?? "A";
  } catch {
    return "A";
  }
}
