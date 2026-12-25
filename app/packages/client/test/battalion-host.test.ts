// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// BOS-8: the OS-app host is picked only for an `app-<id>` window; standalone and the browser keep today's host; under the OS the
// shell updater (the update / Armory half) does not exist.
import { afterEach, describe, expect, it, vi } from "vitest";
import { browserHost } from "../src/host";
import { battalionFrameHost } from "../../../shell/src/host/battalion/frame";
import { appIdOfLabel, endpointOf } from "../../../shell/src/host/battalion/os";
import { battalionRemoteHost } from "../../../shell/src/host/battalion/remote";
import { shellUpdater } from "../../../shell/src/plugins/shell-updater";

describe("host selection", () => {
  it("picks an OS app only for a window labelled app-<id>", () => {
    expect(appIdOfLabel("app-infantry-ai")).toBe("infantry-ai");
    for (const l of ["main", "login", "app-", "app-A", "app-x", "app-a/b", "", null, undefined]) expect(appIdOfLabel(l as string | null), String(l)).toBeNull();
  });
  it("standalone and a browser carry no os", () => {
    expect(browserHost().os ?? null).toBeNull();
  });
});

describe("endpoint from os_app_status", () => {
  it("turns the app's http url into its socket", () => {
    expect(endpointOf({ id: "infantry-ai", state: "running", url: "http://127.0.0.1:4242/" })).toMatchObject({ url: "ws://127.0.0.1:4242/ws", token: null, mode: "daemon" });
  });
  it("says why when the app is not running", () => {
    expect(() => endpointOf({ id: "a1", state: "stopped", url: null })).toThrow(/not running \(state: stopped\)/);
    expect(() => endpointOf({ id: "a1", state: "failed", url: null, lastError: "port busy" })).toThrow(/port busy/);
  });
});

describe("hidden update half", () => {
  const call = () => Promise.resolve(undefined as never);
  it("the desktop keeps its updater; inside the OS there is none", () => {
    expect(shellUpdater({ kind: "desktop", call, os: null })).not.toBeNull();
    expect(shellUpdater({ kind: "desktop", call })).not.toBeNull();
    expect(shellUpdater({ kind: "desktop", call, os: { appId: "infantry-ai", showDesktop: async () => {}, badge: async () => {} } })).toBeNull();
    expect(shellUpdater({ kind: "browser", call })).toBeNull();
  });
});

describe("a plugin's files (INFANTRY-PLUGINS-1)", () => {
  const FILE = "/ui-plugins/Infantry_Triggers/ui/dist/index.js";
  const at = { url: "ws://127.0.0.1:4242/ws", token: null };
  const link = { post: () => {}, listen: () => () => {}, parent: {} };
  const js = () => new Response("export default 1", { headers: { "Content-Type": "text/javascript" } });
  const text = async (b: Promise<ArrayBuffer>) => new TextDecoder().decode(await b);
  /** The page's fetch: [own] answers the page's own address; the daemon's port fails as a browser reports its 403 without CORS. */
  const page = (own: () => Response, daemon: () => Response = () => { throw new TypeError("Failed to fetch"); }) => {
    const f = vi.fn(async (url: string, _init?: RequestInit) => (url.startsWith("/") ? own() : daemon()));
    vi.stubGlobal("fetch", f);
    return f;
  };
  afterEach(() => vi.unstubAllGlobals());

  it("come from the page's own address, with its cookie and no token", async () => {
    const f = page(js);
    expect(await text(battalionFrameHost("infantry-ai", link).daemonGet(FILE, { ...at, token: "secret" }))).toBe("export default 1");
    expect(f.mock.calls.map((c) => c[0])).toEqual([FILE]);
    expect(f.mock.calls[0]![1]).toMatchObject({ credentials: "same-origin" });
    expect(JSON.stringify(f.mock.calls[0]![1])).not.toContain("secret");
  });
  it("come from the daemon when the OS has none there: a 404, its own page, or no answer", async () => {
    const none = [() => new Response("not found", { status: 404 }), () => new Response("<p>", { headers: { "Content-Type": "text/html; charset=utf-8" } }), () => { throw new TypeError("blocked"); }];
    for (const own of none) {
      const f = page(own, js);
      expect(await text(battalionFrameHost("infantry-ai", link).daemonGet(FILE, at))).toBe("export default 1");
      expect(f.mock.calls.map((c) => c[0])).toEqual([FILE, `http://127.0.0.1:4242${FILE}`]);
    }
  });
  it("say what both places answered when neither has them", async () => {
    page(() => new Response("no", { status: 404 }));
    await expect(battalionFrameHost("infantry-ai", link).daemonGet(FILE, at)).rejects.toThrow("Failed to fetch (at the page's own address: HTTP 404)");
  });
  it("only plugin files are read there", async () => {
    const f = page(js);
    await expect(battalionFrameHost("infantry-ai", link).daemonGet("/health", at)).rejects.toThrow(/only \/ui-plugins\//);
    expect(f).not.toHaveBeenCalled();
  });
  it("the phone's page asks the paired daemon as before", async () => {
    const f = page(js, js);
    const store = { getItem: () => null, setItem: () => {}, removeItem: () => {} };
    await battalionRemoteHost("infantry-ai", link, store).daemonGet(FILE, at);
    expect(f.mock.calls.map((c) => c[0])).toEqual([`http://127.0.0.1:4242${FILE}`]);
  });
});
