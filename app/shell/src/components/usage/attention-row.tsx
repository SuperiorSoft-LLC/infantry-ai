// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// TEXT-MISC-1: the one row an attention item (a failure, a held notice) is drawn with. The Attention panel and the
// Notifications settings card both use it, so the kind reads the same ("inbox:" stripped) and the action is "Mark read".
import { AlertOctagon } from "lucide-react";
import { heldKind, type AttentionItem } from "@infantry/client";
import { Button, Chip, ago, cn } from "@infantry/ui";

/** The kind a row shows: a held notice's own kind (`inbox:<kind>` without the prefix), else the item kind. */
export function attentionKind(i: AttentionItem): string {
  return i.outcome.startsWith("inbox:") ? heldKind(i) : i.kind;
}

export function AttentionRow({ item: i, session, onRead, icon = false }: { item: AttentionItem; session?: string; onRead: (id: string) => void; icon?: boolean }) {
  const fail = i.kind.includes("fail");
  const notice = i.outcome.startsWith("inbox:");
  return (
    <div className="flex items-start gap-2" data-testid="attention-row">
      {icon && <AlertOctagon className={cn("mt-0.5 size-4 shrink-0", fail ? "text-danger" : "text-warn")} />}
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-1.5">
          <Chip mono className="h-5 text-[10px]">
            {attentionKind(i)}
          </Chip>
          <span className="text-[11px] text-muted-foreground">
            {session ? `${session} · ` : ""}
            {ago(i.at)}
          </span>
        </div>
        {!notice && i.outcome && <p className="mt-1 text-[13px]">{i.outcome}</p>}
        {i.detail && <p className="mt-1 line-clamp-2 whitespace-pre-line text-xs text-muted-foreground">{i.detail}</p>}
        {i.ticketId && <p className="text-xs text-muted-foreground">ticket {i.ticketId}</p>}
      </div>
      {i.ackedAt == null && (
        <Button variant="outline" size="xs" onClick={() => onRead(i.id)}>
          Mark read
        </Button>
      )}
    </div>
  );
}
