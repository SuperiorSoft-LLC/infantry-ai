// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// SUBTASKS-2: the steps of a new ticket as rows (not bullets in the description). Pasting a numbered list into a row
// (or the add box) makes one row per line. Reuses: Input, Button (packages/ui).
import { useState } from "react";
import { Plus, X } from "lucide-react";
import { looksLikeList, parseSteps } from "@infantry/client";
import { Button, Input, Label } from "@infantry/ui";

/** Replace row [at] by the lines of [pasted] (or keep a plain one-line paste as text). Exported for the tests. */
export function applyPaste(rows: string[], at: number, pasted: string): string[] | null {
  if (!looksLikeList(pasted)) return null;
  const steps = parseSteps(pasted);
  if (!steps.length) return null;
  const next = [...rows];
  // At the end: append. In an empty row: the lines replace it. In a filled row: they go in after it.
  if (at < 0) next.push(...steps);
  else next.splice((rows[at] ?? "").trim() ? at + 1 : at, (rows[at] ?? "").trim() ? 0 : 1, ...steps);
  return next;
}

export function SubtaskRowsField({ rows, onChange }: { rows: string[]; onChange: (rows: string[]) => void }) {
  const [draft, setDraft] = useState("");
  const add = () => {
    if (!draft.trim()) return;
    onChange([...rows, draft.trim()]);
    setDraft("");
  };
  const paste = (at: number) => (e: React.ClipboardEvent<HTMLInputElement>) => {
    const next = applyPaste(rows, at, e.clipboardData.getData("text"));
    if (!next) return;
    e.preventDefault();
    onChange(next);
    setDraft("");
  };
  return (
    <div className="space-y-1.5" data-testid="subtask-rows">
      <Label htmlFor="subtask-new">Subtasks (optional)</Label>
      {rows.map((r, i) => (
        <div key={i} className="flex items-center gap-1.5">
          <span className="w-5 shrink-0 text-right font-mono text-[11px] text-muted-foreground">{i + 1}.</span>
          <Input aria-label={`Subtask ${i + 1}`} value={r} onChange={(e) => onChange(rows.map((x, j) => (j === i ? e.target.value : x)))} onPaste={paste(i)} />
          <Button type="button" size="icon-sm" variant="ghost" aria-label={`Remove subtask ${i + 1}`} onClick={() => onChange(rows.filter((_, j) => j !== i))}>
            <X />
          </Button>
        </div>
      ))}
      <div className="flex gap-1.5">
        <Input id="subtask-new" placeholder="Add a step, or paste a numbered list" value={draft} onChange={(e) => setDraft(e.target.value)} onPaste={paste(-1)} onKeyDown={(e) => e.key === "Enter" && (e.preventDefault(), add())} />
        <Button type="button" size="sm" variant="outline" onClick={add} disabled={!draft.trim()}>
          <Plus className="size-3.5" /> Add
        </Button>
      </div>
    </div>
  );
}
