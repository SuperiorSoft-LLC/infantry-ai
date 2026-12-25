// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// ASK-GLOBAL-1: mail is the owner's channel. The daemon posts a notice for each new mail to the owner and each owner
// question (toast + OS notification); this host keeps the mail and the questions loaded from the start (the Mail tab badge
// counts them on every view), loads them again after a reconnect, and opens what a notice tap names: `mail:<messageId>`
// opens that mail's thread in the Mail tab; `question:<questionId>` opens the asker's chat when the owner is in it (the
// question shows inline above the composer), else the Mail inbox, where decisions sit at the top.
import { useEffect, useRef } from "react";
import { openQuestions, unreadCount } from "@infantry/client";
import { useDaemon } from "@/daemon/daemon";
import { useUi } from "@/state/ui-state";
import { attentionStore, mailStore, useAttention, useMail } from "./use-mail";

/** The window event a notice tap (toast or OS notification) raises with the notice key as `detail`. */
export const OPEN_NOTICE_EVENT = "infantry:open-notice";

export function openNotice(key: string): void {
  window.dispatchEvent(new CustomEvent(OPEN_NOTICE_EVENT, { detail: key }));
}

/** The Mail tab badge: unread mail for the owner plus open questions. */
export function useMailBadge(): number {
  const mail = useMail((s) => unreadCount(s.messages));
  const asks = useAttention((s) => openQuestions(s.questions).length);
  return mail + asks;
}

export function MailNoticeHost() {
  const ui = useUi();
  const { set } = ui;
  const at = useRef({ tab: ui.sessionTab, agent: ui.selectedAgentId });
  at.current = { tab: ui.sessionTab, agent: ui.selectedAgentId };
  const open = useDaemon((s) => s.connection.state === "open");
  useEffect(() => {
    mailStore().getState().ensureLoaded();
    attentionStore().getState().ensureLoaded();
  }, []);
  // A reconnect: mail and questions sent, read or answered while the link was down.
  const was = useRef(open);
  useEffect(() => {
    if (open && !was.current) {
      mailStore().getState().refresh();
      attentionStore().getState().reloadQuestions();
    }
    was.current = open;
  }, [open]);
  useEffect(() => {
    const on = (e: Event): void => {
      const key = (e as CustomEvent<string>).detail ?? "";
      const [kind, id] = [key.slice(0, key.indexOf(":")), key.slice(key.indexOf(":") + 1)];
      if (kind === "mail") {
        mailStore().getState().focus(id);
        set("sessionTab", "mail");
      } else if (kind === "question") {
        const q = attentionStore().getState().questions[id];
        if (q && at.current.tab === "cli" && at.current.agent === q.sessionId) return;
        mailStore().getState().setFolder("inbox");
        set("sessionTab", "mail");
      }
    };
    window.addEventListener(OPEN_NOTICE_EVENT, on);
    return () => window.removeEventListener(OPEN_NOTICE_EVENT, on);
  }, [set]);
  return null;
}
