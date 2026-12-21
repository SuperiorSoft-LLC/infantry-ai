// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// SUBTASKS-2: the ticket window's checklist: each subtask with its title, state, proof, who and when. Blocked ones are
// red with the reason, waived ones grey with the reason. Actions: add, edit, block, waive (a reason is required),
// reopen, remove. The daemon's SUBTASKS-1 rules decide what is allowed; a refusal shows as one plain sentence.
// Reuses: Button, Chip, Input, Textarea (packages/ui), the board's agent/ago helpers are not needed (changedBy is a label).
import { useState } from "react";
import { Check, CircleDot, Minus, OctagonAlert, Pencil, Plus, RotateCcw, Trash2 } from "lucide-react";
import { currentSubtask, type Subtask } from "@infantry/client";
import { Button, Chip, cn, Input, Textarea } from "@infantry/ui";
import { SubtaskProgressView } from "./subtask-progress";
import { subtasksStore, useSubtasks, useSubtasksStore } from "./use-subtasks";

const when = (at: number) => (at ? new Date(at).toLocaleString([], { dateStyle: "short", timeStyle: "short" }) : "");

/** The reason (block / waive) is asked inline; empty is refused on the page before it reaches the daemon. */
type Ask = { id: string; kind: "block" | "waive" | "done" } | null;

function Row({ s, ticketId, current }: { s: Subtask; ticketId: string; current: boolean }) {
  const [ask, setAsk] = useState<Ask>(null);
  const [text, setText] = useState("");
  const [edit, setEdit] = useState(false);
  const [title, setTitle] = useState(s.title);
  const [body, setBody] = useState(s.text);
  const [need, setNeed] = useState(false);
  const store = subtasksStore().getState();
  const submitAsk = () => {
    if (!ask) return;
    if (!text.trim()) return setNeed(true);
    if (ask.kind === "done") store.act(ticketId, { action: "done", subtaskId: s.id, proof: text.trim() });
    else store.act(ticketId, { action: ask.kind, subtaskId: s.id, reason: text.trim() });
    setAsk(null);
    setText("");
    setNeed(false);
  };
  const Icon = s.state === "done" ? Check : s.state === "blocked" ? OctagonAlert : s.state === "waived" ? Minus : CircleDot;
  return (
    <li
      data-testid="subtask-row"
      data-state={s.state}
      data-current={current || undefined}
      className={cn(
        "space-y-1 rounded-md border px-2.5 py-2 text-sm",
        s.state === "blocked" && "border-danger/60 bg-danger/10",
        s.state === "waived" && "bg-raised/40 text-muted-foreground",
        current && s.state === "open" && "border-info/60",
      )}
    >
      <div className="flex flex-wrap items-start gap-x-2 gap-y-1">
        <Icon aria-hidden className={cn("mt-0.5 size-4 shrink-0", s.state === "done" && "text-ok", s.state === "blocked" && "text-danger", s.state === "waived" && "text-muted-foreground", s.state === "open" && "text-info")} />
        <div className="min-w-0 flex-1">
          {edit ? (
            <div className="space-y-1.5">
              <Input aria-label={`Title of subtask ${s.position}`} value={title} onChange={(e) => setTitle(e.target.value)} onKeyDown={(e) => e.key === "Enter" && e.preventDefault()} />
              <Textarea aria-label={`Text of subtask ${s.position}`} rows={2} className="w-full" value={body} onChange={(e) => setBody(e.target.value)} />
              <div className="flex gap-1.5">
                <Button type="button" size="sm" disabled={!title.trim()} onClick={() => (store.act(ticketId, { action: "update", subtaskId: s.id, title: title.trim(), text: body }), setEdit(false))}>Save</Button>
                <Button type="button" size="sm" variant="ghost" onClick={() => (setEdit(false), setTitle(s.title), setBody(s.text))}>Cancel</Button>
              </div>
            </div>
          ) : (
            <p className={cn("break-words font-medium", s.state === "waived" && "line-through decoration-muted-foreground/60")}>
              <span className="mr-1 font-mono text-[11px] text-muted-foreground">{s.position}.</span>
              {s.title}
            </p>
          )}
        </div>
        <Chip tone={s.state === "done" ? "green" : s.state === "blocked" ? "red" : s.state === "waived" ? "neutral" : current ? "blue" : "neutral"}>{current && s.state === "open" ? "current" : s.state}</Chip>
      </div>
      {!edit && s.text && <p className="break-words pl-6 text-xs text-muted-foreground">{s.text}</p>}
      {s.state === "done" && s.proof && <p className="break-words pl-6 text-xs" data-testid="subtask-proof">{`Proof: ${s.proof}`}</p>}
      {s.state === "blocked" && <p className="break-words pl-6 text-xs font-medium text-danger" data-testid="subtask-reason">{`Blocked: ${s.reason || "no reason given"}`}</p>}
      {s.state === "waived" && <p className="break-words pl-6 text-xs" data-testid="subtask-reason">{`Waived: ${s.reason || "no reason given"}`}</p>}
      {s.state !== "open" && <p className="pl-6 text-[11px] text-muted-foreground">{s.changedBy}{s.changedAt ? ` · ${when(s.changedAt)}` : ""}</p>}
      {ask && (
        <div className="space-y-1 pl-6">
          <Input
            autoFocus
            aria-label={ask.kind === "done" ? "Proof" : "Reason"}
            aria-invalid={need}
            placeholder={ask.kind === "done" ? "Proof: what shows it is done" : ask.kind === "block" ? "Why is it blocked?" : "Why is it waived?"}
            value={text}
            onChange={(e) => (setText(e.target.value), setNeed(false))}
            onKeyDown={(e) => e.key === "Enter" && (e.preventDefault(), submitAsk())}
          />
          {need && <p role="alert" className="text-xs text-danger">{ask.kind === "done" ? "A proof is required." : "A reason is required."}</p>}
          <div className="flex gap-1.5">
            <Button type="button" size="sm" onClick={submitAsk}>{ask.kind === "done" ? "Mark done" : ask.kind === "block" ? "Block" : "Waive"}</Button>
            <Button type="button" size="sm" variant="ghost" onClick={() => (setAsk(null), setText(""), setNeed(false))}>Cancel</Button>
          </div>
        </div>
      )}
      {!edit && !ask && (
        <div className="flex flex-wrap gap-1.5 pl-6">
          {(s.state === "open" || s.state === "blocked") && <Mini label="Done" onClick={() => setAsk({ id: s.id, kind: "done" })} />}
          {s.state === "open" && <Mini label="Block" onClick={() => setAsk({ id: s.id, kind: "block" })} />}
          {(s.state === "open" || s.state === "blocked") && <Mini label="Waive" onClick={() => setAsk({ id: s.id, kind: "waive" })} />}
          {s.state !== "open" && <Mini label="Reopen" icon={<RotateCcw className="size-3" />} onClick={() => store.act(ticketId, { action: "reopen", subtaskId: s.id })} />}
          <Mini label="Edit" icon={<Pencil className="size-3" />} onClick={() => setEdit(true)} />
          <Mini label="Remove" icon={<Trash2 className="size-3" />} danger onClick={() => store.act(ticketId, { action: "remove", subtaskId: s.id })} />
        </div>
      )}
    </li>
  );
}

function Mini({ label, onClick, icon, danger }: { label: string; onClick: () => void; icon?: React.ReactNode; danger?: boolean }) {
  return (
    <button type="button" onClick={onClick} className={cn("inline-flex items-center gap-1 rounded-md border px-1.5 text-[11px] leading-5 text-muted-foreground hover:text-foreground", danger ? "hover:border-danger/60 hover:text-danger" : "hover:border-info/50")}>
      {icon}
      {label}
    </button>
  );
}

/** The ticket window's checklist, bound to the store. */
export function SubtaskChecklist({ ticketId }: { ticketId: string }) {
  const list = useSubtasks(ticketId);
  const refusal = useSubtasksStore((s) => s.refusal[ticketId]);
  return <SubtaskChecklistPanel ticketId={ticketId} list={list} refusal={refusal} />;
}

/** The checklist itself: a list, a refusal sentence (or none) and the add box. Pure, so the page tests render it as is. */
export function SubtaskChecklistPanel({ ticketId, list, refusal }: { ticketId: string; list: readonly Subtask[]; refusal?: string }) {
  const [title, setTitle] = useState("");
  const cur = currentSubtask(list);
  const add = () => {
    if (!title.trim()) return;
    subtasksStore().getState().act(ticketId, { action: "add", title: title.trim() });
    setTitle("");
  };
  return (
    <section className="space-y-2" aria-label="Subtasks" data-testid="subtask-checklist">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <h3 className="text-sm font-medium">Subtasks</h3>
        <SubtaskProgressView list={list} className="min-w-[8rem] flex-1" />
      </div>
      {refusal && (
        <p role="alert" data-testid="subtask-refusal" className="rounded-md border border-danger/50 bg-danger/10 px-2 py-1 text-xs text-danger" onClick={() => subtasksStore().getState().clearRefusal(ticketId)}>
          {refusal}
        </p>
      )}
      {list.length > 0 ? (
        <ul className="space-y-1.5">
          {list.map((s) => (
            <Row key={s.id} s={s} ticketId={ticketId} current={s.id === cur?.id} />
          ))}
        </ul>
      ) : (
        <p className="text-xs text-muted-foreground">No subtasks yet. The ticket closes when it has none, or when every one is done or waived.</p>
      )}
      <div className="flex gap-1.5">
        <Input aria-label="New subtask" placeholder="Add a subtask" value={title} onChange={(e) => setTitle(e.target.value)} onKeyDown={(e) => e.key === "Enter" && (e.preventDefault(), add())} />
        <Button type="button" size="sm" variant="outline" onClick={add} disabled={!title.trim()}>
          <Plus className="size-3.5" /> Add
        </Button>
      </div>
    </section>
  );
}
