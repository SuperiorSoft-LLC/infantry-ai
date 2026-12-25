// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
import { cn } from "../lib/utils";
import type { StatusKind as AgentStatus, Tone } from "../types";

/**
 * STATUS-ONE-1: the one status-to-tone map. The dot, the status chips and the card pills all read it, so a card never
 * shows a green dot beside a blue "working" chip. Working is green (the "Working" counter's colour), review is blue
 * (the "To review" counter's colour), needs-input amber, error red, done green (as before); idle and waiting are calm.
 */
export const STATUS_TONE: Record<AgentStatus, Tone> = {
  idle: "neutral",
  working: "green",
  waiting: "neutral",
  "needs-input": "amber",
  review: "blue",
  done: "green",
  error: "red",
};

const dot: Record<Tone, string> = {
  neutral: "bg-muted-foreground",
  green: "bg-ok",
  blue: "bg-info",
  amber: "bg-warn",
  red: "bg-danger",
};
const pill: Record<Tone, string> = {
  neutral: "border-border text-muted-foreground",
  green: "border-ok/50 text-ok",
  blue: "border-info/50 text-info",
  amber: "border-warn/60 text-warn",
  red: "border-danger/60 text-danger",
};

/** The border and text classes of a small status pill, from [STATUS_TONE]. */
export function statusPillClass(status: AgentStatus): string {
  return pill[STATUS_TONE[status]];
}

export function StatusDot({ status, className, pulse }: { status: AgentStatus; className?: string; pulse?: boolean }) {
  return (
    <span
      role="img"
      aria-label={status}
      className={cn("inline-block size-2 shrink-0 rounded-full", dot[STATUS_TONE[status]], pulse && (status === "needs-input" ? "wait-pulse" : "busy-pulse"), className)}
    />
  );
}
