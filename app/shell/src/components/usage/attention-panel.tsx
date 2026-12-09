// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// Attention tab: what needs the owner, live from the daemon. Owner questions first (answer with one click on an
// option, or write your own in the one modal), then attention items (acknowledge), then the notification bus feed, then
// (INF-ASK-WAIT-1) the live activity feed: every worker start, question, answer, wait, done and failure.
import { useEffect, useState } from "react";
import { Bell, CheckCircle2, X } from "lucide-react";
import { openItems, openQuestions, type OwnerQuestion } from "@infantry/client";
import { Button, EmptyState, RefusalBanner, SectionLabel, cn } from "@infantry/ui";
import { QuestionHistory } from "./question-history";
import { AttentionRow } from "./attention-row";
import { DecisionCard, OwnAnswerDialog } from "@/components/mail/decision-card";
import { useAttention } from "@/components/mail/use-mail";
import { ActivityFeed } from "./activity-feed";

export function AttentionPanel() {
  const items = useAttention((s) => s.items);
  const questions = useAttention((s) => s.questions);
  const notes = useAttention((s) => s.notifications);
  const activity = useAttention((s) => s.activity);
  const refusal = useAttention((s) => s.refusal);
  const { ensureLoaded, ack, dismiss, act, clearRefusal } = useAttention((s) => s);
  const [other, setOther] = useState<OwnerQuestion | null>(null);

  useEffect(() => ensureLoaded(), [ensureLoaded]);
  const qs = openQuestions(questions);
  const open = openItems(items);

  const answered = Object.values(questions).some((q) => q.state !== "open");
  if (qs.length === 0 && open.length === 0 && notes.length === 0 && !answered && activity.length === 0) {
    return <EmptyState icon={<CheckCircle2 className="size-6" />} title="Nothing needs you" hint="Questions, failures and notices show up here." />;
  }
  return (
    <div className="space-y-4">
      <RefusalBanner className="mb-0" text={refusal} onDismiss={clearRefusal} dismissLabel="OK" />
      {qs.length > 0 && (
        <section>
          <SectionLabel>Questions ({qs.length})</SectionLabel>
          <ul className="mt-2 space-y-2">
            {qs.map((q) => (
              <DecisionCard key={q.id} q={q} onOther={setOther} />
            ))}
          </ul>
        </section>
      )}
      {open.length > 0 && (
        <section>
          <SectionLabel>Needs a look ({open.length})</SectionLabel>
          <ul className="mt-2 space-y-2">
            {open.map((i) => (
              <li key={i.id} className={cn("rounded-lg border bg-card p-3", i.kind.includes("fail") && "border-danger/50")}>
                <AttentionRow item={i} onRead={ack} icon />
              </li>
            ))}
          </ul>
        </section>
      )}
      {notes.length > 0 && (
        <section>
          <SectionLabel>Notifications</SectionLabel>
          <ul className="mt-2 space-y-1.5">
            {notes.map((n) => (
              <li key={n.id} className="flex items-start gap-2 rounded-lg border bg-card px-3 py-2">
                <Bell className={cn("mt-0.5 size-3.5 shrink-0", n.level === "error" ? "text-danger" : n.level === "warning" ? "text-warn" : "text-info")} />
                <div className="min-w-0 flex-1">
                  <p className="truncate text-[13px] font-medium">{n.title}</p>
                  {n.body && <p className="line-clamp-2 text-xs text-muted-foreground">{n.body}</p>}
                  {n.actions && n.actions.length > 0 && (
                    <div className="mt-1.5 flex gap-1.5">
                      {n.actions.map((a) => (
                        <Button key={a.id} size="xs" variant="outline" onClick={() => act(n.id, a.id)}>
                          {a.label}
                        </Button>
                      ))}
                    </div>
                  )}
                </div>
                <button type="button" aria-label="Dismiss" onClick={() => dismiss(n.id)} className="text-muted-foreground hover:text-foreground">
                  <X className="size-3.5" />
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
      {answered && <QuestionHistory questions={questions} />}
      {activity.length > 0 && <ActivityFeed items={activity} />}
      <OwnAnswerDialog question={other} onClose={() => setOther(null)} />
    </div>
  );
}
