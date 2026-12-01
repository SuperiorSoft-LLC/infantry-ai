// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// ASK-GLOBAL-1: an owner question raises the global prompt and an OS notice; an answer, a cancel or an auto-pick clears
// it on every client; several questions queue, oldest first.
import { describe, expect, it } from "vitest";
import { createAttentionStore, createOsNotifier, osNoticeOf, promptQueue, type AttentionLink, type Envelope, type OwnerQuestion } from "../src";

const q = (id: string, over: Partial<OwnerQuestion> = {}): OwnerQuestion => ({
  id, sessionId: `s-${id}`, role: "fullstack", question: `question ${id}`, options: [{ label: "A" }, { label: "B" }], recommended: "A", reason: "r", state: "open", createdAt: 1, ...over,
});

/** One client's link: frames the daemon broadcasts reach every client; frames the client sends are recorded. */
function client(): { link: AttentionLink; sent: Envelope[]; push(env: Envelope): void } {
  const listeners: Array<(env: Envelope) => void> = [];
  const sent: Envelope[] = [];
  return {
    sent,
    link: { sendFrame: (env) => (sent.push(env), true), onFrame: (fn) => (listeners.push(fn), () => undefined) },
    push: (env) => listeners.forEach((l) => l(env)),
  };
}
const question = (x: OwnerQuestion): Envelope => ({ type: "question", data: JSON.stringify(x) });

describe("promptQueue", () => {
  it("queues several open questions oldest first and skips the put-off and the resolved", () => {
    const qs = Object.fromEntries([q("b", { createdAt: 2 }), q("a", { createdAt: 1 }), q("c", { createdAt: 3, state: "answered" })].map((x) => [x.id, x]));
    expect(promptQueue(qs).map((x) => x.id)).toEqual(["a", "b"]);
    expect(promptQueue(qs, { a: true }).map((x) => x.id)).toEqual(["b"]);
  });
});

describe("the global prompt over the attention store", () => {
  it("shows an ask on every client and clears it everywhere once answered, cancelled or auto-picked", () => {
    const desk = client();
    const phone = client();
    const stores = [createAttentionStore(desk.link), createAttentionStore(phone.link)];
    const both = (env: Envelope) => [desk, phone].forEach((c) => c.push(env));
    both(question(q("q1", { createdAt: 1 })));
    both(question(q("q2", { createdAt: 2 })));
    both(question(q("q3", { createdAt: 3 })));
    for (const s of stores) expect(promptQueue(s.getState().questions).map((x) => x.id)).toEqual(["q1", "q2", "q3"]);

    // The owner answers on the phone: the answer goes to the daemon, which routes it to the asker's thread.
    expect(stores[1].getState().answer("q1", "A")).toBe(true);
    expect(phone.sent.at(-1)).toMatchObject({ type: "question_answer", data: JSON.stringify({ questionId: "q1", answer: "A" }) });
    both(question(q("q1", { state: "answered", answer: "A", resolvedBy: "owner" })));
    both(question(q("q2", { state: "cancelled", resolvedBy: "asker" })));
    both(question(q("q3", { state: "auto", answer: "A", resolvedBy: "auto" })));
    for (const s of stores) expect(promptQueue(s.getState().questions)).toEqual([]);
  });

  it("Later puts one off in this window only; unsnooze brings it back; a reconnect asks for the list again", () => {
    const c = client();
    const s = createAttentionStore(c.link);
    c.push(question(q("q1")));
    s.getState().snooze("q1");
    expect(promptQueue(s.getState().questions, s.getState().snoozed)).toEqual([]);
    s.getState().unsnooze();
    expect(promptQueue(s.getState().questions, s.getState().snoozed).map((x) => x.id)).toEqual(["q1"]);
    s.getState().reloadQuestions();
    expect(c.sent.at(-1)?.type).toBe("question_list");
  });
});

describe("the OS notice of a question", () => {
  const push = (id: string) => ({
    type: "notification_push",
    data: JSON.stringify({ id, title: "Question from fullstack (ticket-1)", body: "Which?", source: "question", channels: ["inApp", "os"], ticketId: "ticket-1", sessionId: "s1" }),
  });
  it("is keyed per question, so two questions of one ticket raise two notifications", () => {
    expect(osNoticeOf(push("question-a"))).toMatchObject({ key: "question:question-a", source: "question", sessionId: "s1" });
    const shown: string[] = [];
    const os = createOsNotifier((n) => shown.push(n.key), () => 0);
    os.frame(push("question-a"));
    os.frame(push("question-b"));
    os.frame(push("question-a"));
    expect(shown).toEqual(["question:question-a", "question:question-b"]);
  });
});
