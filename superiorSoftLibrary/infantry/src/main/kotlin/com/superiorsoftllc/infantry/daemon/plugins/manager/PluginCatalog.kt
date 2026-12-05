// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
package com.superiorsoftllc.infantry.daemon.plugins.manager

import com.superiorsoftllc.infantry.plugin.api.ModuleManifest
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

/**
 * PLUGIN-MANAGER-1 (docs/PLUGIN-MANAGER.md sections 2-3): where a plugin came from. A label, never a trust level: the tier
 * (what the code may do) is still decided by the folder and the signature. A class never raises a tier.
 */
enum class PluginClass {
    OFFICIAL, COMMUNITY, CUSTOM;

    val label: String get() = name.lowercase()

    companion object {
        fun of(text: String?): PluginClass = entries.firstOrNull { it.label == text?.trim()?.lowercase() } ?: CUSTOM
    }
}

/** Version ranges (`SemVer` range syntax of the plugin host) the version works with; null = any. */
@Serializable
data class ApiRanges(val plugin: String? = null, val daemon: String? = null, val harness: String? = null)

/** One released version of a plugin: a stable [url] (https, file, or relative to the catalog), its [sha256] pin and the grants it asks for. */
@Serializable
data class CatalogVersion(
    val version: String,
    val api: ApiRanges = ApiRanges(),
    /** Exactly [RequestedGrants.of] of the package's module.json; the installer recomputes it, so a catalog cannot under-report. */
    val grants: List<String> = emptyList(),
    val url: String,
    val size: Long? = null,
    val sha256: String,
    val signer: String? = null,
    val published: String? = null,
    val notes: String? = null,
    /** REGISTRY-1a: a yanked version is never chosen by install (without an explicit version) or by update; installed copies show the reason. */
    val yanked: Boolean = false,
    val yankedReason: String? = null,
)

@Serializable
data class CatalogEntry(
    /** The module name (`ModuleManifest.name`), the folder name and the `modules.json` key. */
    val id: String,
    val description: String = "",
    /** Plain tags; stack names are tags and the manager never interprets them. */
    val tags: List<String> = emptyList(),
    /** An SPDX id; absent = shown as "licence not stated". */
    val license: String? = null,
    val homepage: String? = null,
    val versions: List<CatalogVersion> = emptyList(),
    /**
     * REGISTRY-1a: the plugin's source repository. PLUGIN-REPO-1: an entry with a [repo] and no [versions] installs from that
     * repo's latest release: a GitHub `owner/name` (or its `https://github.com/owner/name` page), or a plain https / file URL
     * to the release asset itself ([RepoRef]).
     */
    val repo: String? = null,
    /** PLUGIN-REPO-1: the name shown to people (a plugin list's `name`); null = the [id]. */
    val name: String? = null,
)

/** `catalog.json`, schema 1: static data, no code. */
@Serializable
data class Catalog(
    val schema: Int = 1,
    val id: String = "",
    @SerialName("class") val cls: String? = null,
    val generated: String? = null,
    val plugins: List<CatalogEntry> = emptyList(),
    /** PLUGIN-REPO-1: a plugin list's display name (`"SuperiorSoft plugins"`); null = the source id. */
    val name: String? = null,
)

/** One catalog source (data, in `<plugins root>/sources.json`): a catalog [url] (http(s)/file) or a [dir] (catalog.json, or bare `.ihq` files). */
@Serializable
data class CatalogSource(
    val id: String,
    @SerialName("class") val cls: String = "custom",
    val url: String? = null,
    val dir: String? = null,
    val enabled: Boolean = true,
) {
    val pluginClass: PluginClass get() = PluginClass.of(cls)
}

@Serializable
data class SourcesFile(
    val sources: List<CatalogSource> = emptyList(),
    /** PLUGIN-SOURCES-1: bundled default ids the user removed on purpose (not merged back in); null = a file saved before this field existed. */
    val removedDefaults: List<String>? = null,
)

/** `<plugins root>/installed.json`: what the manager installed, from where, and what was consented. */
@Serializable
data class LedgerRow(
    val version: String,
    @SerialName("class") val cls: String,
    val tier: String,
    val source: String,
    val sha256: String,
    val signer: String? = null,
    /** The grants the owner consented to at the last install/update/grants change. */
    val granted: List<String> = emptyList(),
    /** Versions kept under `_versions/<id>/`, newest last. */
    val history: List<String> = emptyList(),
    val license: String? = null,
)

@Serializable
data class Ledger(val installed: Map<String, LedgerRow> = emptyMap())

internal val ManagerJson = Json { ignoreUnknownKeys = true; prettyPrint = true; encodeDefaults = true }

/**
 * One function for every caller (CLI, MCP, catalog validator, update diff): every grant [m] would need as a community
 * module. Service grants go to modules.json `allow`; `override:<node>` to `allowOverride`; `inject:<node>` to `allowInject`.
 * Matches what [com.superiorsoftllc.infantry.daemon.plugins.DaemonPluginHost] and `HarnessModules` check.
 */
object RequestedGrants {
    const val OVERRIDE = "override:"
    const val INJECT = "inject:"

    fun of(m: ModuleManifest): List<String> = buildList {
        addAll(m.services)
        val d = m.daemon
        if (d != null && (!d.entry.isNullOrBlank() || !d.jar.isNullOrBlank())) {
            add("daemon.code")
            if (d.tools.isNotEmpty()) add("daemon.tool")
            if (d.frames.isNotEmpty()) add("daemon.frame")
            d.hooks.forEach { add("daemon.hook.$it") }
            d.env.forEach { add("daemon.env:$it") }
            d.secrets.forEach { add("daemon.secret:$it") }
        }
        val h = m.harness
        if (h != null) {
            add("harness.code")
            if (h.cli != null) add("harness.cli")
            if (h.cli?.install?.npm != null) add("harness.cli.install")
            h.hooks.forEach { add("harness.hook.$it") }
            h.settings.forEach { add("harness.setting:$it") }
        }
        m.fills.forEach { add(OVERRIDE + it.node) }
        m.shell.forEach { add(OVERRIDE + it.nodeId) }
        m.inject.forEach { add(INJECT + it.targetId) }
    }.distinct().sorted()

    /** The three modules.json lists a consent set splits into. */
    fun split(granted: Collection<String>): Triple<List<String>, List<String>, List<String>> = Triple(
        granted.filter { !it.startsWith(OVERRIDE) && !it.startsWith(INJECT) }.sorted(),
        granted.filter { it.startsWith(OVERRIDE) }.map { it.removePrefix(OVERRIDE) }.sorted(),
        granted.filter { it.startsWith(INJECT) }.map { it.removePrefix(INJECT) }.sorted(),
    )
}

/** REGISTRY-1a (docs/PLUGIN-REPO-DESIGN.md 3.1): builds one schema-1 [Catalog] from a folder of per-plugin entry files. */
object CatalogBuilder {
    /** Reads every json file of [dir] as a [CatalogEntry]; returns the catalog, or the problems found (name != id, duplicate id, unreadable). */
    fun build(dir: java.io.File, id: String, cls: String, now: java.time.Instant = java.time.Instant.now()): Pair<Catalog?, List<String>> {
        val problems = mutableListOf<String>()
        val entries = mutableListOf<CatalogEntry>()
        val files = dir.listFiles { f -> f.isFile && f.name.endsWith(".json") }?.sortedBy { it.name }
        if (files == null) return null to listOf("${dir.path} is not a folder")
        for (f in files) {
            val e = runCatching { ManagerJson.decodeFromString(CatalogEntry.serializer(), f.readText()) }
                .getOrElse { problems += "${f.name}: not a catalog entry: ${it.message?.lineSequence()?.first()}"; continue }
            if (f.nameWithoutExtension != e.id) { problems += "${f.name}: file name must equal the entry id '${e.id}'"; continue }
            entries += e
        }
        entries.groupBy { it.id }.filter { it.value.size > 1 }.keys.forEach { problems += "$it: id is not unique" }
        if (problems.isNotEmpty()) return null to problems
        val generated = java.time.format.DateTimeFormatter.ISO_INSTANT.format(now.truncatedTo(java.time.temporal.ChronoUnit.SECONDS))
        return Catalog(1, id, cls, generated, entries.sortedBy { it.id }) to emptyList()
    }
}
