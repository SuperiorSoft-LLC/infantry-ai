// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// The centre tab bar. Its tabs come from the plugin registry (plugins/catalog.tsx `tabsFor("center")`): an enabled
// plugin's declared tab appears, a disabled one's goes. Scrolls horizontally when narrow.
import { cn, KeyHint } from "@infantry/ui";
import { ScrollStrip } from "@/components/layout/scroll-strip";
import type { TabEntry } from "@/plugins/catalog";

/** [badges]: a count per tab id (ASK-GLOBAL-1: the Mail tab's unread mail and open questions); 0 or absent shows none. */
export function SessionTabBar({ tabs, value, onChange, badges = {} }: { tabs: TabEntry[]; value: string; onChange: (id: string) => void; badges?: Record<string, number> }) {
  return (
    <ScrollStrip
      as="nav"
      label="tabs"
      activeKey={value}
      className="shrink-0 border-b px-3"
      rowClassName="gap-1"
      rowProps={{ role: "tablist", "aria-label": "Session views" }}
    >
      {tabs.map((t) => {
        const Icon = t.icon;
        const active = t.id === value;
        return (
          <button
            key={t.id}
            role="tab"
            aria-selected={active}
            title={t.plugin ? `${t.label} (${t.plugin})` : t.label}
            onClick={() => onChange(t.id)}
            className={cn(
              "relative flex h-10 shrink-0 items-center gap-1.5 px-2.5 text-[13px] transition-colors",
              active ? "font-semibold text-danger" : "text-muted-foreground hover:text-foreground",
            )}
          >
            <Icon className="size-3.5" aria-hidden />
            {t.label}
            {(badges[t.id] ?? 0) > 0 && (
              <span data-testid={`tab-badge-${t.id}`} aria-label={`${badges[t.id]} unread`} className="min-w-4 rounded-full bg-danger px-1 text-center text-[10px] leading-4 font-semibold text-white">
                {badges[t.id]}
              </span>
            )}
            {t.hint && <KeyHint className={active ? "text-danger/80" : ""}>{t.hint}</KeyHint>}
            {active && <span className="absolute inset-x-1 -bottom-px h-0.5 rounded-full bg-danger" />}
          </button>
        );
      })}
    </ScrollStrip>
  );
}
