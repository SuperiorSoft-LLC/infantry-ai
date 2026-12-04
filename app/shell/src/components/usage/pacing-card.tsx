// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// One plan account: every window of the plan in a FIXED order (Current session on top, Current week below), each with
// its own bar, percent, reset, pace and projection in the same place; workers against the pacing allowance with a Free
// slot chip, the override line, and Set % / Override. The binding window is marked, never moved (USAGE-ORDER-1).
import { useState } from "react";
import { meterLines, meterName, meterRows, overrideLine, paceWords, resetLine, updatedLine, workersLine, type UsageWindowRow, type MeterUsage } from "@infantry/client";
import { Button, Chip, MeterBar, PanelCard } from "@infantry/ui";
import { OverrideDialog, TypePercentDialog } from "./usage-dialogs";
import { useUsage } from "./use-usage";

/** The even-pace position: the elapsed share of the window (percent minus the delta). */
const pacePoint = (percent: number | null, delta: number | null): number | null => (percent == null || delta == null ? null : percent - delta);

/** One window: label and percent, the bar, then projection and pace, then the reset. Same layout for every window. */
function WindowRow({ w, meter }: { w: UsageWindowRow; meter: string }) {
  const pace = paceWords(w.paceDelta);
  const ahead = (w.paceDelta ?? 0) > 0;
  return (
    <div className="space-y-1.5" data-window={w.label}>
      <div className="flex items-baseline justify-between gap-3">
        <span className="font-medium">
          {w.label}
          {w.binding && <span className="ml-2 text-[10px] font-normal text-muted-foreground">pacing by this</span>}
        </span>
        <span className="text-[15px] font-semibold tabular-nums">{w.percent == null ? "?" : `${Math.round(w.percent)}%`}</span>
      </div>
      <MeterBar value={w.percent} projected={w.projectedPercent} pace={pacePoint(w.percent, w.paceDelta)} label={`${meterName(meter)} ${w.label} usage`} />
      <div className="flex items-baseline justify-between gap-3 text-[11px]">
        <span className="text-muted-foreground">{w.projectedPercent == null ? resetLine(w.resetsAt) : `projected ${Math.round(w.projectedPercent)}% at reset`}</span>
        {pace && <span className={ahead ? "text-warn" : "text-ok"}>{pace}</span>}
      </div>
      {w.projectedPercent != null && w.resetsAt != null && <p className="text-[10px] text-muted-foreground">{resetLine(w.resetsAt)}</p>}
    </div>
  );
}

export function PacingCard({ m, now }: { m: MeterUsage; now: number }) {
  const [dialog, setDialog] = useState<"type" | "override" | null>(null);
  const clearOverride = useUsage((s) => s.clearOverride);
  const limits = useUsage((s) => s.limits);
  const free = m.allowance == null ? null : Math.max(0, m.allowance - m.running);
  const over = overrideLine(m, now);
  const lines = meterLines(m, limits, now);
  const rows = meterRows(m);
  const live = m.source === "live";
  const status = [m.source === "manual" ? "typed by hand" : live && !m.reason ? "live" : null, live ? updatedLine(m.updatedAt, now) : null].filter(Boolean).join(" · ");
  return (
    <PanelCard
      title={meterName(m.meter)}
      action={<span className="text-xs text-muted-foreground">{rows.length === 0 ? "no reading" : status}</span>}
    >
      <div className="space-y-3 text-xs">
        {rows.length > 0 && (
          <div className="space-y-3">
            {rows.map((w) => (
              <WindowRow key={w.label} w={w} meter={m.meter} />
            ))}
          </div>
        )}
        {lines.note && (
          <p className={m.percent != null ? "text-[11px] leading-4 text-warn" : "text-[11px] leading-4 text-muted-foreground"} role="status">
            {lines.note}
          </p>
        )}

        <div className="flex flex-wrap items-center gap-2">
          <span className="tabular-nums">{workersLine(m)}</span>
          {free == null || free > 0 ? <Chip tone="green">Free slot</Chip> : <Chip tone="amber">No free slot</Chip>}
        </div>

        {over && (
          <div className="flex items-start justify-between gap-2 rounded-md border border-info/40 bg-info/5 px-2 py-1.5 text-info">
            <span className="leading-5">{over}</span>
            <Button variant="ghost" size="xs" onClick={() => clearOverride(m.meter)}>
              Clear
            </Button>
          </div>
        )}
        {!over && m.reasoning && <p className="leading-5 text-muted-foreground">pacing: {m.reasoning}</p>}
        {lines.warning && <p className={m.percent != null ? "leading-5 text-danger" : "leading-5 text-muted-foreground"}>{lines.warning}</p>}

        <div className="flex gap-2 pt-1">
          <Button variant="outline" size="sm" onClick={() => setDialog("type")}>
            Set %
          </Button>
          <Button variant="outline" size="sm" onClick={() => setDialog("override")}>
            Override
          </Button>
        </div>
      </div>
      <TypePercentDialog meter={m} open={dialog === "type"} onClose={() => setDialog(null)} />
      <OverrideDialog meter={m} open={dialog === "override"} onClose={() => setDialog(null)} />
    </PanelCard>
  );
}
