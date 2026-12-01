// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// Centre column: header, tab bar, then either the live CLI transcript + composer or the selected tab's mock.
import { useEffect } from "react";
import { useUi } from "@/state/ui-state";
import { useAgent } from "@/daemon/agents";
import { useDaemon } from "@/daemon/daemon";
import { TabContent } from "@/components/tabs/tab-content";
import { removedTabTarget } from "@infantry/client";
import { useTabs } from "@/plugins/catalog";
import { SessionHeader } from "./session-header";
import { SessionTabBar } from "./session-tab-bar";
import { FullChatPanel } from "./chat-panel";
import { SessionDialogs } from "./session-actions";
import { useMailBadge } from "@/components/mail/mail-notice-host";

export function SessionView() {
  const ui = useUi();
  const agent = useAgent(ui.selectedAgentId);
  // CHAT-GONE-2: a selected worker the daemon reports gone keeps its chat open, which then says it is gone.
  const goneId = useDaemon((s) => (s.gone[ui.selectedAgentId] ? ui.selectedAgentId : null));
  const tabs = useTabs("center");
  const mailBadge = useMailBadge();
  const { sessionTab, set } = ui;

  // A tab whose plugin was disabled goes away: fall back to the CLI view.
  // A saved view or link naming a removed tab (Settings, Prompts) goes where it lives now: the cog's dialog, the right panel.
  useEffect(() => {
    const to = removedTabTarget(sessionTab);
    if (!to) return;
    if (to.kind === "dialog") set("dialog", to.dialog);
    else {
      set("rightTab", to.tab);
      set("rightOpen", true);
    }
    set("sessionTab", "cli");
  }, [sessionTab, set]);
  useEffect(() => {
    if (!removedTabTarget(sessionTab) && !tabs.some((t) => t.id === sessionTab)) set("sessionTab", "cli");
  }, [sessionTab, tabs, set]);

  return (
    <main className="flex min-w-0 flex-1 flex-col overflow-x-hidden bg-background">
      {agent && !ui.chatMax && <SessionHeader agent={agent} />}
      {!ui.chatMax && <SessionTabBar tabs={tabs} value={ui.sessionTab} onChange={(id) => ui.set("sessionTab", id)} badges={{ mail: mailBadge }} />}

      {ui.sessionTab === "cli" ? (
        <FullChatPanel sessionId={agent?.id ?? goneId} />
      ) : (
        <TabContent tab={ui.sessionTab} />
      )}
      <SessionDialogs />
    </main>
  );
}
