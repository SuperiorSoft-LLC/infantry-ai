// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
import "./zod-config"; // first: some modules build zod schemas as they load
import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { initDaemon, daemonStore, daemonError, isMobile, needsPairing, perfScenario } from "./daemon/daemon";
import { ConnectScreen } from "./components/connect/connect-screen";
import { projectsStore } from "./components/git/use-projects";
import { runPerfScenario } from "./daemon/perf-scenario";
import { PerfOverlay, perfOn } from "./components/layout/perf-overlay";
import { promptsStore } from "./components/session/use-prompts";
import { uiPluginsStore } from "./plugins/web-plugins";
import { listenDaemonNotices, startUpdateCheck } from "./components/settings/desktop-install";
import { splashMessage, startFailed } from "./splash";
import "@infantry/ui/styles.css";

/** Removes the start splash (index.html) once the UI has rendered; a daemon fault shows its message on it instead. */
function hideSplash() {
  const el = document.getElementById("splash");
  if (!el) return;
  el.style.opacity = "0";
  setTimeout(() => el.remove(), 220);
}
/** BOOT-SPLASH-1: the daemon owns the boot steps; the splash only shows the current label and N of M, then hands over. */
function bootLabel(data: string): { label: string; ready: boolean } | null {
  try {
    const r = JSON.parse(data) as { label?: string; ready?: boolean };
    return typeof r.label === "string" ? { label: r.label, ready: r.ready === true } : null;
  } catch {
    return null;
  }
}
function followBoot(onReady: () => void): void {
  const store = daemonStore();
  let asked = false;
  const show = (text: string) => {
    const s = document.getElementById("splash-step");
    if (s) { s.textContent = text; s.hidden = false; }
  };
  store.getState().onFrame((env) => {
    if (env.type !== "boot_progress") return;
    const b = bootLabel(env.data);
    if (!b) return;
    show(b.label);
    if (b.ready) onReady();
  });
  const ask = () => {
    if (asked || store.getState().connection.state !== "open") return;
    asked = true;
    store.getState().sendFrame({ type: "boot_progress", data: "{}", requestId: "boot:1" });
  };
  store.subscribe(ask);
  ask();
}
// A daemon that never answers must not leave the loader up forever without saying why.
const splashTimer = setTimeout(() => splashMessage(/Android|iPhone|iPad|iPod/i.test(navigator.userAgent) ? "Still looking for your PC..." : "Still connecting to the Infantry AI daemon..."), 8000);

// The daemon store exists before the first render, so every component can read it synchronously.
void initDaemon().then(() => {
  clearTimeout(splashTimer);
  // A phone starts no daemon: its faults are the connect screen's reason, never this line (PHONE-1).
  if (daemonError && !isMobile) splashMessage(`The Infantry AI daemon did not start: ${daemonError}`);
  // An unpaired phone (RUST-MOBILE-1): the connect screen only; pairing reloads the window into the shell.
  if (needsPairing) {
    ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(<ConnectScreen />);
    hideSplash();
    return;
  }
  // The prompt store listens from the start: the connection burst carries the open prompt cards.
  promptsStore();
  // POPOUT-PROJECTS-1: the one project list of this window exists before the link's first burst, in every window.
  projectsStore();
  // Web UI plugins (WEBUI-1): the host global is in place, and the enabled ones load, as soon as the plugin list is in.
  uiPluginsStore();
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <App />
      {perfOn() && <PerfOverlay />}
    </React.StrictMode>,
  );
  listenDaemonNotices();
  // With a daemon fault the shell still opens (it shows its own banner); the message stays readable for a moment.
  // Otherwise the splash stays until the daemon reports boot ready (a short fallback keeps a silent daemon from holding it).
  if (daemonError && !isMobile) setTimeout(hideSplash, 2500);
  else {
    const fallback = setTimeout(hideSplash, 1500);
    followBoot(() => { clearTimeout(fallback); hideSplash(); });
  }
  if (perfScenario) requestAnimationFrame(() => void runPerfScenario(perfScenario as string));
  // RUST-UPD-1: an installed desktop checks its feed once at start and posts a notice; it never installs by itself.
  else startUpdateCheck();
}).catch((err) => startFailed(err, splashTimer));
