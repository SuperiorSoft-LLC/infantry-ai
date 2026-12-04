// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
package com.superiorsoftllc.infantry.cli

import com.superiorsoftllc.infantry.daemon.plugins.manager.Catalog
import com.superiorsoftllc.infantry.daemon.plugins.manager.CatalogBuilder
import com.superiorsoftllc.infantry.daemon.plugins.manager.CatalogSource
import com.superiorsoftllc.infantry.daemon.plugins.manager.Inspection
import com.superiorsoftllc.infantry.daemon.plugins.manager.ManagerJson
import com.superiorsoftllc.infantry.daemon.plugins.manager.ManagerResult
import com.superiorsoftllc.infantry.daemon.plugins.manager.PluginManager
import com.superiorsoftllc.infantry.plugin.host.PluginFolders
import com.superiorsoftllc.infantry.session.stateDir
import java.io.File

/**
 * PLUGIN-MANAGER-1: `infantry plugin ...` manages the plugins root of THIS host (the same files the daemon and the app read).
 * PLUGIN-CLI-HOT-1: install/update/enable/disable/rollback/remove/grants go to a daemon running on this machine (frame `plugin_admin`),
 * whose manager hot-applies a daemon half; with no daemon they change the files and a daemon or harness half takes effect at the next start.
 * An install without `--grant` prints what the plugin asks for and stops (no prompt): consent is always explicit.
 */
internal object PluginCli {
    const val USAGE = """usage: infantry plugin <command>
  list                          installed and bundled plugins (class, tier, version, enabled)
  list import <file|url> [--id ID]   import a plugin list (JSON of plugin repos) as a community source
  list remove <id>              remove an imported list (the same as: sources remove <id>)
  search [text] [--tag t]       plugins in the configured catalogs
  show <ref>                    check a plugin and print its class, signer, licence and requested grants (installs nothing)
  install <ref> [--grant g]... [--grant-all-requested] [--no-grants] [--disabled]
  enable <id> | disable <id>
  grants <id> [--grant g]... [--grant-all-requested]
  updates                       newer versions of what the manager installed
  update <id>|--all [--grant g]... [--grant-all-requested] [--from <ref>]
  rollback <id> | remove <id> [--purge] | status <id>
  sources list | add <id> (--url U | --dir D) [--class official|community|custom] | remove <id> | refresh [id]
  catalog validate <catalog.json> [--assets dir]
  catalog build <dir> --id <catalogId> --class <official|community> [--out catalog.json] [--assets dir]
                                one catalog from <dir>/<id>.json entry files (file name = id, ids unique), then validated
<ref> = [source:]id[@version] from a catalog, a .ihq file, a plugin folder, or a URL (the last three are CUSTOM plugins)."""

    /** PLUGIN-CLI-HOT-1: the commands that change what is installed or loaded; with a daemon on this machine they run THERE, hot. */
    private val DAEMON_COMMANDS = setOf("install", "update", "enable", "disable", "rollback", "remove", "grants")

    /** A daemon on this machine shares the plugins root; a remote one does not (a `<ref>` may be a local path), so it is not used. */
    private fun isLocal(url: String): Boolean = runCatching { java.net.URI(url).host?.lowercase() }.getOrNull() in setOf("127.0.0.1", "localhost", "[::1]", "::1")

    /**
     * PLUGIN-CLI-HOT-1: runs [args] on the running local daemon (its manager hot-applies the change) and returns the exit code, or
     * null when no local daemon answers (the caller then takes the offline path, whose message says the change waits for a start).
     */
    private fun viaDaemon(args: List<String>, out: Appendable, err: Appendable, target: Target?): Int? {
        if (target == null || !isLocal(target.url) || args.firstOrNull() !in DAEMON_COMMANDS) return null
        if (daemonReady(target, target.answerTimeoutMs) == null) return null
        val stream = FrameStream.open(target, err)
        try {
            val body = kotlinx.serialization.json.buildJsonObject {
                put("args", kotlinx.serialization.json.JsonArray(args.map { kotlinx.serialization.json.JsonPrimitive(it) }))
            }
            val answer = kotlinx.coroutines.runBlocking {
                stream.request(com.superiorsoftllc.infantry.protocol.Envelope(com.superiorsoftllc.infantry.protocol.Envelope.PLUGIN_ADMIN, body.toString()), com.superiorsoftllc.infantry.protocol.Envelope.PLUGIN_ADMIN, "plugin ${args.first()}", idempotent = false)
            }
            val result = kotlinx.serialization.json.Json.parseToJsonElement(answer.data) as kotlinx.serialization.json.JsonObject
            fun text(k: String) = (result[k] as? kotlinx.serialization.json.JsonPrimitive)?.content.orEmpty()
            out.append(text("out")); err.append(text("err"))
            return text("code").toIntOrNull() ?: 1
        } catch (e: Exception) {
            // The daemon was reachable: the change may have been applied, so never fall back to a second, offline attempt.
            err.appendLine("error: the daemon did not complete `plugin ${args.first()}`: ${e.message?.lineSequence()?.first() ?: e::class.simpleName}")
            return 1
        } finally {
            stream.close()
        }
    }

    fun run(args: List<String>, out: Appendable, err: Appendable, getenv: (String) -> String?, daemon: (() -> Target?)? = null): Int {
        viaDaemon(args, out, err, daemon?.let { runCatching(it).getOrNull() })?.let { return it }
        val dir = stateDir { getenv(it) ?: com.superiorsoftllc.infantry.session.infantrySetting(it) }
        val root = PluginFolders.root(dir, { getenv(it) })
        // BUG FIRSTINSTALL (ticket 97ddfc96): the daemon finds its bundled modules (the official plugins) in the install's
        // `modules/` folder and records it in a system property; this CLI runs in another JVM with no such property, so it
        // must resolve the same folder itself, or `plugin list` shows none of the plugins `health` reports as loaded.
        val bundled = PluginFolders.bundledRoot({ getenv(it) }) ?: com.superiorsoftllc.infantry.daemon.installModules()
        return run(args, out, err, PluginManager(root, dir, bundled))
    }

    fun run(args: List<String>, out: Appendable, err: Appendable, m: PluginManager): Int {
        val grants = mutableListOf<String>()
        var all = false
        var none = false
        var disabled = false
        var purge = false
        var from: String? = null
        var assets: String? = null
        var cls: String? = null
        var url: String? = null
        var dir: String? = null
        var id: String? = null
        var outFile: String? = null
        val tags = mutableSetOf<String>()
        val rest = mutableListOf<String>()
        var i = 0
        fun value(flag: String): String? = args.getOrNull(++i).also { if (it == null) err.appendLine("error: $flag needs a value") }
        while (i < args.size) {
            when (val a = args[i]) {
                "--grant" -> grants += value(a) ?: return 2
                "--grant-all-requested" -> all = true
                "--no-grants" -> none = true
                "--disabled" -> disabled = true
                "--purge" -> purge = true
                "--all" -> rest += a
                "--from" -> from = value(a) ?: return 2
                "--assets" -> assets = value(a) ?: return 2
                "--class" -> cls = value(a) ?: return 2
                "--url" -> url = value(a) ?: return 2
                "--id" -> id = value(a) ?: return 2
                "--out" -> outFile = value(a) ?: return 2
                "--dir" -> dir = value(a) ?: return 2
                "--tag" -> tags += value(a) ?: return 2
                else -> rest += a
            }
            i++
        }
        fun usage(msg: String): Int { err.appendLine("error: $msg"); err.appendLine(USAGE); return 2 }
        fun show(r: ManagerResult): Int {
            if (r.ok) { out.appendLine(r.message + if (r.restartNeeded) " (takes effect at the next daemon start)" else ""); return 0 }
            err.appendLine("refused [${r.code}]: ${r.message}")
            if (r.requested.isNotEmpty()) err.appendLine("to accept: --grant-all-requested, or --grant <g> for each of: ${r.requested.joinToString(" ")}")
            return 1
        }
        fun consent(requested: List<String>?): Set<String>? = when {
            none -> emptySet()
            all -> requested?.toSet() ?: emptySet()
            grants.isNotEmpty() -> grants.toSet()
            else -> null
        }
        val sub = rest.firstOrNull() ?: return usage("no plugin command given")
        val arg = rest.getOrNull(1)
        when (sub) {
            "list" -> {
                when (arg) {
                    "import" -> return show(m.importList(rest.getOrNull(2) ?: return usage("list import needs a file or URL"), id))
                    "remove" -> return show(m.removeSource(rest.getOrNull(2) ?: return usage("list remove needs a list id")))
                    null -> {}
                    else -> return usage("unknown list command '$arg' (import | remove)")
                }
                val rows = m.list()
                if (rows.isEmpty()) out.appendLine("no plugins")
                rows.forEach { out.appendLine("${it.id}  ${it.version}  ${it.cls.label}${if (it.bundled) "/bundled" else ""}  ${it.tierLabel.ifBlank { it.tier.name }.lowercase()}  ${if (it.enabled) "enabled" else "disabled"}  ${it.source ?: "unlisted"}${it.yanked?.let { y -> "  yanked: $y" } ?: ""}") }
                return 0
            }
            "search" -> {
                val hits = m.search(arg.orEmpty(), tags)
                if (hits.isEmpty()) out.appendLine("nothing found (sources: ${m.sources().joinToString { it.id }.ifEmpty { "none; add one with: plugin sources add" }})")
                hits.forEach { h ->
                    val ver = h.latest?.version ?: if (h.fromRepo) "latest release" else "no compatible version"
                    out.appendLine("${h.source}:${h.entry.id}  $ver  ${h.cls.label}  [${h.entry.tags.joinToString(",")}]  ${h.entry.name?.let { "$it: " } ?: ""}${h.entry.description}${h.entry.repo?.let { "  repo $it" } ?: ""}")
                }
                return 0
            }
            "show" -> {
                val ref = arg ?: return usage("show needs a plugin reference")
                val (insp, refused) = m.inspect(ref)
                if (insp == null) return show(refused!!)
                try { printInspection(insp, out) } finally { insp.file.delete() }
                return 0
            }
            "install" -> return show(m.install(arg ?: return usage("install needs a plugin reference"), consent(null), enable = !disabled, grantAll = all))
            "enable", "disable" -> return show(m.setEnabled(arg ?: return usage("$sub needs a plugin id"), sub == "enable"))
            "grants" -> {
                val id = arg ?: return usage("grants needs a plugin id")
                val row = m.status(id) ?: return show(ManagerResult.refused("NOT_INSTALLED", "$id is not installed"))
                if (grants.isEmpty() && !all && !none) {
                    out.appendLine("$id asks for: ${row.requested.joinToString().ifEmpty { "nothing" }}")
                    out.appendLine("granted: ${row.granted.joinToString().ifEmpty { "nothing" }}")
                    return 0
                }
                return show(m.setGrants(id, consent(row.requested) ?: emptySet()))
            }
            "updates" -> {
                val offers = m.checkUpdates()
                if (offers.isEmpty()) out.appendLine("everything the manager installed is up to date")
                offers.forEach { o -> out.appendLine("${o.id}  ${o.from} -> ${o.to}  (${o.source})" + if (o.grantsRaised) "  ASKS FOR NEW PERMISSIONS: ${o.newGrants.joinToString()}" else "") }
                return 0
            }
            "update" -> {
                val targets = if (arg == "--all") m.checkUpdates().map { it.id } else listOf(arg ?: return usage("update needs a plugin id or --all"))
                var code = 0
                for (id in targets) {
                    code = maxOf(code, show(m.update(id, consent(null), from, grantAll = all)))
                }
                if (targets.isEmpty()) out.appendLine("nothing to update")
                return code
            }
            "rollback" -> return show(m.rollback(arg ?: return usage("rollback needs a plugin id")))
            "remove" -> return show(m.remove(arg ?: return usage("remove needs a plugin id"), purge))
            "status" -> {
                val row = m.status(arg ?: return usage("status needs a plugin id")) ?: return show(ManagerResult.refused("NOT_INSTALLED", "$arg is not installed"))
                out.appendLine("${row.id} ${row.version}: ${row.cls.label}${if (row.bundled) " (bundled)" else ""}, ${row.tierLabel.ifBlank { row.tier.name }.lowercase()} tier, ${if (row.enabled) "enabled" else "disabled"}")
                out.appendLine("source: ${row.source ?: "unlisted"}  licence: ${row.license ?: "not stated"}")
                row.yanked?.let { out.appendLine("yanked: $it") }
                out.appendLine("asks for: ${row.requested.joinToString().ifEmpty { "nothing" }}")
                out.appendLine("granted: ${row.granted.joinToString().ifEmpty { "nothing" }}")
                out.appendLine("kept for rollback: ${row.history.joinToString().ifEmpty { "none" }}")
                return 0
            }
            "sources" -> when (arg ?: "list") {
                "list" -> { m.sources().forEach { out.appendLine("${it.id}  ${it.cls}  ${it.url ?: it.dir}  ${if (it.enabled) "on" else "off"}") }; if (m.sources().isEmpty()) out.appendLine("no sources"); return 0 }
                "add" -> return show(m.addSource(CatalogSource(rest.getOrNull(2) ?: return usage("sources add needs an id"), cls ?: "custom", url, dir)))
                "remove" -> return show(m.removeSource(rest.getOrNull(2) ?: return usage("sources remove needs an id")))
                "refresh" -> {
                    val r = m.refresh(rest.getOrNull(2))
                    r.forEach { out.appendLine("${it.source}: ${it.message} (${it.plugins} plugins)") }
                    return if (r.any { !it.ok && !it.stale }) 1 else 0
                }
                else -> return usage("unknown sources command '$arg'")
            }
            "catalog" -> {
                if (arg == "build") {
                    val src = File(rest.getOrNull(2) ?: return usage("catalog build needs a folder"))
                    val catId = id ?: return usage("catalog build needs --id")
                    val c = cls ?: return usage("catalog build needs --class official|community")
                    if (c != "official" && c != "community") return usage("--class must be official or community")
                    val (built, bad) = CatalogBuilder.build(src, catId, c)
                    if (built == null) { bad.forEach { err.appendLine("problem: $it") }; return 1 }
                    val target = File(outFile ?: "catalog.json").absoluteFile
                    val problems = m.validate(built, assets?.let(::File) ?: target.parentFile)
                    if (problems.isNotEmpty()) { problems.forEach { err.appendLine("problem: $it") }; return 1 }
                    target.writeText(ManagerJson.encodeToString(Catalog.serializer(), built))
                    out.appendLine("catalog written: ${target.path} (${built.plugins.size} plugin(s))")
                    return 0
                }
                if (arg != "validate") return usage("catalog needs: validate <catalog.json> | build <dir>")
                val f = File(rest.getOrNull(2) ?: return usage("catalog validate needs a file"))
                val catalog = runCatching { ManagerJson.decodeFromString(Catalog.serializer(), f.readText()) }.getOrElse { err.appendLine("error: ${f.path} is not a catalog: ${it.message?.lineSequence()?.first()}"); return 1 }
                val problems = m.validate(catalog, assets?.let(::File) ?: f.absoluteFile.parentFile)
                if (problems.isEmpty()) { out.appendLine("catalog ok: ${catalog.plugins.sumOf { it.versions.size }} version(s) of ${catalog.plugins.size} plugin(s)"); return 0 }
                problems.forEach { err.appendLine("problem: $it") }
                return 1
            }
            else -> return usage("unknown plugin command '$sub'")
        }
    }

    private fun printInspection(i: Inspection, out: Appendable) {
        out.appendLine("${i.id} ${i.version}: ${i.cls.label} plugin, ${i.tier.name.lowercase()} tier${if (i.installed) " (installed already)" else ""}")
        out.appendLine("source: ${i.source}  licence: ${i.license ?: "not stated"}")
        out.appendLine("signer: ${i.signer ?: "unsigned"}${if (i.signedByUserKey) " (a key you trust)" else ""}")
        out.appendLine("sha256: ${i.sha256}")
        out.appendLine("asks for: ${i.grants.joinToString().ifEmpty { "nothing" }}")
        i.warnings.forEach { out.appendLine("WARNING: $it") }
    }
}
