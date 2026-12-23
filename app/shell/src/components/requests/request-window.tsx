// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// The OS request window (OS-ASK-QUEUE-2): a BattalionOS window (never a native dialog) that opens by itself when a
// request arrives, stacks every open request (oldest first) and draws each form the asker composed. The header (who
// is asking) is drawn here from the daemon's stamp, outside anything the asker wrote. The window never shows what a
// request is for: it only draws the input kinds.
import { useEffect, useMemo, useRef, useState } from "react";
import { missingFields, openRequests, type OsRequest, type RequestField, type RequestValue } from "@infantry/client";
import { Badge, Button, Input, Textarea } from "@infantry/ui";
import { requestsStore, useRequests } from "@/components/mail/use-mail";

type Values = Record<string, RequestValue>;

function asker(r: OsRequest): string {
  const who = r.role || r.agentId || `session ${r.sessionId.slice(0, 8)}`;
  return r.projectId ? `${who} · project ${r.projectId}` : who;
}

function FieldInput({ f, value, onChange }: { f: RequestField; value: RequestValue | undefined; onChange: (v: RequestValue) => void }) {
  const text = typeof value === "string" ? value : "";
  const picked = Array.isArray(value) ? value : typeof value === "string" && value ? [value] : [];
  const options = f.options?.length ? f.options : f.kind === "approve" ? [{ label: "allow" }, { label: "deny" }] : [];
  switch (f.kind) {
    case "hidden":
      // Masked, never autofilled, never echoed; the value goes to the keystore on the daemon.
      return <Input type="password" autoComplete="off" spellCheck={false} value={text} onChange={(e) => onChange(e.target.value)} aria-label={f.label} />;
    case "choose":
    case "approve":
      return (
        <div className="flex flex-wrap gap-2" role={f.multi ? "group" : "radiogroup"} aria-label={f.label}>
          {options.map((o) => {
            const on = picked.includes(o.label);
            return (
              <Button
                key={o.label}
                type="button"
                size="sm"
                variant={on ? "default" : "outline"}
                title={o.description}
                aria-pressed={on}
                onClick={() => onChange(f.multi ? (on ? picked.filter((p) => p !== o.label) : [...picked, o.label]) : o.label)}
              >
                {o.label}
              </Button>
            );
          })}
        </div>
      );
    default:
      return f.multiline ? <Textarea rows={4} value={text} onChange={(e) => onChange(e.target.value)} aria-label={f.label} /> : <Input value={text} onChange={(e) => onChange(e.target.value)} aria-label={f.label} />;
  }
}

function Detail({ r, onDone }: { r: OsRequest; onDone: () => void }) {
  const [values, setValues] = useState<Values>({});
  const refusal = useRequests((s) => s.refusal);
  useEffect(() => setValues({}), [r.id]);
  const missing = missingFields(r, values);
  const send = () => {
    if (missing.length) return;
    if (requestsStore().getState().answer(r.id, values)) {
      setValues({}); // drop typed values (a hidden one included) at once
      onDone();
    }
  };
  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="request-detail">
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3" data-testid="request-fields">
      <div className="flex items-center gap-2 text-xs text-muted-foreground" data-testid="request-asker">
        <Badge variant="secondary">asked by</Badge>
        <span className="font-medium text-foreground">{asker(r)}</span>
        {r.source !== "request" && <Badge variant="outline">{r.source === "prompt" ? "tool approval" : "question"}</Badge>}
      </div>
      <div className="text-sm font-semibold">{r.title}</div>
      {r.body && <div className="whitespace-pre-wrap text-sm text-muted-foreground">{r.body}</div>}
      {r.fields.map((f) => (
        // A div, not a label: a label around the option buttons would name each button after the whole field and make a click on
        // the label text press the first option. Each input carries its own aria-label.
        <div key={f.name} className="flex flex-col gap-1 text-sm">
          <span>
            {f.label}
            {f.required === false && <span className="text-muted-foreground"> (optional)</span>}
          </span>
          {f.help && <span className="text-xs text-muted-foreground">{f.help}</span>}
          <FieldInput f={f} value={values[f.name]} onChange={(v) => setValues((cur) => ({ ...cur, [f.name]: v }))} />
        </div>
      ))}
      {refusal && <div className="text-xs text-destructive">{refusal}</div>}
      </div>
      {/* The buttons stay in view however long the form is: only the fields above scroll. */}
      <div className="flex shrink-0 items-center justify-end gap-2 border-t p-3">
        {missing.length > 0 && <span className="mr-auto text-xs text-muted-foreground">needs: {missing.map((m) => m.label).join(", ")}</span>}
        {r.source === "request" && (
          <Button variant="ghost" onClick={() => requestsStore().getState().cancel(r.id)}>
            Decline
          </Button>
        )}
        <Button onClick={send} disabled={missing.length > 0}>
          Send
        </Button>
      </div>
    </div>
  );
}

export function RequestWindow() {
  const all = useRequests((s) => s.requests);
  const list = useMemo(() => openRequests(all), [all]);
  const [minimised, setMinimised] = useState(false);
  const [sel, setSel] = useState<string | null>(null);
  const seen = useRef<Set<string>>(new Set());
  useEffect(() => requestsStore().getState().ensureLoaded(), []);
  // A request we have not seen opens the window by itself. It is a floating panel, not a modal: nothing steals focus.
  useEffect(() => {
    const fresh = list.some((r) => !seen.current.has(r.id));
    list.forEach((r) => seen.current.add(r.id));
    if (fresh) setMinimised(false);
  }, [list]);
  if (list.length === 0) return null;
  const cur = list.find((r) => r.id === sel) ?? list[0];
  if (minimised) {
    return (
      <button
        type="button"
        data-testid="request-pill"
        className="fixed bottom-10 right-4 z-50 animate-pulse rounded-full border bg-card px-4 py-2 text-sm shadow-lg"
        onClick={() => setMinimised(false)}
      >
        {list.length} request{list.length > 1 ? "s" : ""} waiting for you
      </button>
    );
  }
  return (
    <div role="dialog" aria-label="Requests" data-testid="request-window" className="fixed bottom-10 right-4 z-50 flex h-[28rem] w-[40rem] max-w-[96vw] flex-col overflow-hidden rounded-lg border bg-card shadow-2xl ring-2 ring-primary/40">
      <div className="flex items-center justify-between border-b px-3 py-2">
        <div className="text-sm font-semibold">Needs you · {list.length}</div>
        <Button variant="ghost" size="sm" onClick={() => setMinimised(true)}>
          Later
        </Button>
      </div>
      <div className="flex min-h-0 flex-1">
        <div className="w-44 shrink-0 overflow-y-auto border-r" data-testid="request-stack">
          {list.map((r) => (
            <button
              key={r.id}
              type="button"
              onClick={() => setSel(r.id)}
              className={`block w-full border-b px-3 py-2 text-left text-xs hover:bg-muted ${r.id === cur.id ? "bg-muted" : ""}`}
            >
              <div className="truncate font-medium">{r.title}</div>
              <div className="truncate text-muted-foreground">{asker(r)}</div>
            </button>
          ))}
        </div>
        <Detail key={cur.id} r={cur} onDone={() => setSel(null)} />
      </div>
    </div>
  );
}
