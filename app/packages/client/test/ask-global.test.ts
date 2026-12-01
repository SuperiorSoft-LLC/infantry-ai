// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// ASK-GLOBAL-1: mail is the owner's channel. Owner mail and owner questions are notices that open that mail (toast tap,
// OS notification click); a question shows in the Mail inbox and inline in its asker's chat, and an answer, a cancel or an
// auto-pick clears it on every client; several questions queue, oldest first.
import { describe, expect, it } from "vitest";
import {
  createAttentionStore,
  createMailStore,
  createOsNotifier,
  createToasts,
  inboxDecisions,
  noticeTarget,
  osNoticeOf,
  sessionQuestions,
  toastOfFrame,
  unreadCount,
  type AttentionLink,
  type Envelope,
  type OwnerQuestion,
} from "../src";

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
const push = (n: Record<string, unknown>): Envelope => ({ type: "notification_push", data: JSON.stringify({ channels: ["inApp", "os"], ...n }) });

describe("noticeTarget", () => {
  it("opens owner mail, owner questions and their escalations; nothing else", () => {
    expect(noticeTarget({ id: "mail-m1", source: "mail" })).toBe("mail:m1");
    expect(noticeTarget({ id: "question-q1", source: "question" })).toBe("question:q1");
    expect(noticeTarget({ id: "mail-m1-overdue", source: "escalation" })).toBe("mail:m1");
    expect(noticeTarget({ id: "question-q1-overdue", source: "escalation" })).toBe("question:q1");
    expect(noticeTarget({ id: "mail-m1", source: "milestone" })).toBeNull();
    expect(noticeTarget({ id: "notification-1", source: "mail" })).toBeNull();
  });
});

describe("the notice of new owner mail and of a question", () => {
  it("toasts with a tap target (the phone's path) and raises one OS notification each (the desktop's)", () => {
    const mail = push({ id: "mail-m1", source: "mail", title: "Mail from pm", body: "Build is green" });
    const ask = push({ id: "question-q1", source: "question", title: "Question from fullstack (ticket-1)", body: "A or B?", level: "warning", ticketId: "ticket-1", sessionId: "s1" });
    expect(toastOfFrame(mail)).toEqual({ tone: "info", text: "Mail from pm", detail: "Build is green", open: "mail:m1" });
    expect(toastOfFrame(ask)).toMatchObject({ tone: "warn", open: "question:q1" });
    expect(toastOfFrame(push({ id: "x", source: "milestone", title: "Milestone" }))).not.toHaveProperty("open");
    expect(osNoticeOf(mail)).toMatchObject({ key: "mail:m1", title: "Mail from pm", source: "mail" });
    const shown: string[] = [];
    const os = createOsNotifier((n) => shown.push(n.key), () => 0);
    for (const f of [ask, push({ id: "question-q2", source: "question", title: "Question from fullstack (ticket-1)", ticketId: "ticket-1" }), ask, mail]) os.frame(f);
    expect(shown).toEqual(["question:q1", "question:q2", "mail:m1"]);
  });
  it("an escalation toasts as a warning with the same tap target", () => {
    expect(toastOfFrame(push({ id: "mail-m1-overdue", source: "escalation", title: "Unread for 5 min: Mail from pm", level: "urgent" }))).toMatchObject({ tone: "warn", open: "mail:m1" });
  });
  it("two toasts with one title keep the newest tap target", () => {
    const t = createToasts(() => undefined);
    t.getState().push({ tone: "info", text: "Mail from pm", open: "mail:m1" });
    t.getState().push({ tone: "info", text: "Mail from pm", open: "mail:m2" });
    expect(t.getState().toasts).toHaveLength(1);
    expect(t.getState().toasts[0]).toMatchObject({ count: 2, open: "mail:m2" });
  });
});

describe("the Mail badge and a notice tap", () => {
  it("counts unread owner mail; focus opens a message in the Inbox", () => {
    const c = client();
    const s = createMailStore(c.link);
    c.push({ type: "mail", data: JSON.stringify({ id: "m1", threadId: "t1", seq: 1, from: "pm", to: "owner", subject: "Hi", body: "b", sentAt: 1, state: "DELIVERED" }) });
    expect(unreadCount(s.getState().messages)).toBe(1);
    s.getState().setFolder("sent");
    s.getState().focus("m1");
    expect(s.getState()).toMatchObject({ focusId: "m1", folder: "inbox" });
    s.getState().focus(null);
    expect(s.getState().focusId).toBeNull();
  });
});

describe("questions in Mail and in the asker's chat", () => {
  it("shows an ask on every client, inline for its session, and clears it everywhere once answered, cancelled or auto-picked", () => {
    const desk = client();
    const phone = client();
    const stores = [createAttentionStore(desk.link), createAttentionStore(phone.link)];
    const both = (env: Envelope) => [desk, phone].forEach((c) => c.push(env));
    both(question(q("q2", { createdAt: 2, sessionId: "s1" })));
    both(question(q("q1", { createdAt: 1, sessionId: "s1" })));
    both(question(q("q3", { createdAt: 3, sessionId: "s2" })));
    for (const s of stores) {
      expect(inboxDecisions(s.getState().questions).map((x) => x.id)).toEqual(["q1", "q2", "q3"]);
      expect(sessionQuestions(s.getState().questions, "s1").map((x) => x.id)).toEqual(["q1", "q2"]);
    }
    expect(sessionQuestions(stores[0].getState().questions, null)).toEqual([]);

    // The owner answers on the phone: the answer goes to the daemon, which routes it to the asker's thread.
    expect(stores[1].getState().answer("q1", "A")).toBe(true);
    expect(phone.sent.at(-1)).toMatchObject({ type: "question_answer", data: JSON.stringify({ questionId: "q1", answer: "A" }) });
    both(question(q("q1", { sessionId: "s1", state: "answered", answer: "A", resolvedBy: "owner" })));
    both(question(q("q2", { sessionId: "s1", state: "cancelled", resolvedBy: "asker" })));
    both(question(q("q3", { sessionId: "s2", state: "auto", answer: "A", resolvedBy: "auto" })));
    for (const s of stores) {
      expect(inboxDecisions(s.getState().questions).every((x) => x.state !== "open")).toBe(true);
      expect(sessionQuestions(s.getState().questions, "s1")).toEqual([]);
    }
  });

  it("a reconnect asks the daemon for every question again", () => {
    const c = client();
    createAttentionStore(c.link).getState().reloadQuestions();
    expect(c.sent.at(-1)?.type).toBe("question_list");
  });
});
