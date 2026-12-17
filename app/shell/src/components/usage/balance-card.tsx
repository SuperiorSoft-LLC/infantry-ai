// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// A re-up / prepaid balance account: left and spent (amount + currency), reset/period when the service has one, the
// last updated / source line, the reason when a figure is unknown, and the owner override dialog.
import { useState } from "react";
import { amountText, balanceFigureText, balanceNote, balanceSourceLine, meterTitle, resetLine, type MeterUsage } from "@infantry/client";
import { Button, Chip, PanelCard } from "@infantry/ui";
import { BalanceDialog } from "./usage-dialogs";
import { useUsage } from "./use-usage";

export function BalanceCard({ m, now }: { m: MeterUsage; now: number }) {
  const b = m.balance;
  const [open, setOpen] = useState(false);
  const clearBalance = useUsage((s) => s.clearBalance);
  if (!b) return null;
  const left = balanceFigureText(b.left, "left", b.currency);
  const spent = balanceFigureText(b.spent, "spent", b.currency);
  const note = balanceNote(m, now);
  const overrideActive = b.overrideUntil != null && b.overrideUntil > now;
  const detail = [b.period?.trim() || null, b.resetsAt != null ? resetLine(b.resetsAt) : null].filter(Boolean).join(" · ");
  return (
    <PanelCard
      title={meterTitle(m)}
      action={
        <span className="flex items-baseline gap-2 text-xs">
          {b.left.amount != null ? (
            <span className="text-[15px] font-semibold tabular-nums">{amountText(b.left.amount, b.currency)} left</span>
          ) : (
            <span className="text-muted-foreground">balance unknown</span>
          )}
        </span>
      }
    >
      <div className="space-y-3 text-xs">
        <div className="space-y-1.5">
          <div className="flex flex-wrap items-baseline justify-between gap-3">
            <span className="text-[13px] font-medium tabular-nums">{left}</span>
            <span className="text-[11px] text-muted-foreground tabular-nums">{spent}</span>
          </div>
          <p className="text-[11px] leading-4 text-muted-foreground">{balanceSourceLine(b, now, m.reason)}</p>
          {detail && <p className="text-[11px] text-muted-foreground">{detail}</p>}
          {note && (
            <p className={b.left.amount != null ? "text-[11px] leading-4 text-warn" : "text-[11px] leading-4 text-muted-foreground"} role="status">
              {note}
            </p>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Chip tone={b.left.amount != null && b.left.amount > 0 ? "green" : "amber"}>{b.kind.replace("_", " ")}</Chip>
          {overrideActive && <span className="text-[11px] text-info">owner override active</span>}
        </div>
        <div className="flex gap-2 pt-1">
          <Button variant="outline" size="sm" onClick={() => setOpen(true)}>
            Override balance
          </Button>
          {overrideActive && (
            <Button variant="ghost" size="sm" onClick={() => clearBalance(m.meter)}>
              Clear override
            </Button>
          )}
        </div>
      </div>
      <BalanceDialog meter={m} open={open} onClose={() => setOpen(false)} />
    </PanelCard>
  );
}
