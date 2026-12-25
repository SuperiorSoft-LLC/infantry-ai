// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC

export interface AgoOptions {
  /** Count seconds under a minute ("12s ago") for a live ticking line; otherwise under a minute is "just now". */
  seconds?: boolean;
}

/** The days after which a time is shown as its date instead of "Nd ago". */
const DATE_AFTER_DAYS = 30;

/**
 * The one "time ago" text of the app (TEXT-AGO-1): "just now", "12s ago" (with `seconds`), "5m ago", "3h ago",
 * "2d ago", then the date after 30 days; "" without a time. [at] and [now] are epoch ms. Callers never add " ago".
 */
export function ago(at?: number | null, now: number = Date.now(), opts: AgoOptions = {}): string {
  if (at == null || !Number.isFinite(at) || at <= 0) return "";
  const s = Math.max(0, Math.floor((now - at) / 1000));
  if (s < (opts.seconds ? 1 : 60)) return "just now";
  if (s < 60) return `${s}s ago`;
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86_400) return `${Math.floor(s / 3600)}h ago`;
  if (s < 86_400 * DATE_AFTER_DAYS) return `${Math.floor(s / 86_400)}d ago`;
  return new Date(at).toLocaleDateString();
}
