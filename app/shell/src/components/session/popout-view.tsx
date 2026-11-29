// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// POPOUT-1: the page of a native pop-out window: one session's chat, no sidebar, title bar or panels. Its own daemon
// connection (the page's, as in the main window) keeps it in sync; the OS window bar carries the title and the buttons.
import { useEffect } from "react";
import { ChatPanel } from "./chat-panel";
import { useAgent } from "@/daemon/agents";
import { ToastHost } from "@/components/layout/toast-host";
import { DialogHost } from "@/components/dialogs/dialog-host";
import { SessionDialogs } from "./session-actions";

export function PopoutView({ sessionId }: { sessionId: string }) {
  const name = useAgent(sessionId)?.name;
  useEffect(() => {
    if (name) document.title = name;
  }, [name]);
  return (
    <div className="flex h-screen w-screen flex-col overflow-hidden bg-background text-foreground" data-popout="session">
      <ChatPanel sessionId={sessionId} variant="full" windowId={`native-${sessionId}`} sessionRequired empty={{ title: "Session not found", hint: "It may have been removed, or the daemon is still connecting." }} />
      {/* POPOUT-NOTICE-1: code toasts only; the main window plays and acks device notices. */}
      <ToastHost devicePush={false} />
      {/* POPOUT-DIALOGS-1: the same dialog hosts as the main window, so the composer's Switch agent, Max context, Remove,
          Restart and New agent open here too. */}
      <SessionDialogs />
      <DialogHost />
    </div>
  );
}
