// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
package com.superiorsoftllc.infantry.daemon

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/**
 * DAEMON-PLUGIN-1 (DP-4c). Core names the board only through OrchestratorLink / DaemonApi: session/ and mailbox/ import no
 * `backlog`/`context`/`brief`. The other importers are a closed ratchet (DP-5 shrinks it; a new one fails the test).
 */
class BoardImportGuardTest {
    private val main = File(TestDaemonPlugins.repo, "superiorSoftLibrary/infantry/src/main/kotlin/com/superiorsoftllc/infantry")
    private val boardPackages = setOf("backlog", "context", "brief")
    private val strict = setOf("session", "mailbox")
    private val importRe = Regex("""^\s*import\s+(com\.superiorsoftllc\.infantry\.[\w.]+)""")
    private val boardMain = File(TestDaemonPlugins.repo, "superiorSoftLibrary/infantryBoard/src/main/kotlin/com/superiorsoftllc/infantry")

    /**
     * DP-5f-5: keyed by MODULE, not package name. A board symbol is a top-level declaration in :infantryBoard (`pkg.Name`); an
     * importer is a file of :infantry (any package) that imports one. Moving the importer to the board, or its use behind a port,
     * removes it.
     */
    private val boardSymbols: Set<String> by lazy {
        val decl = Regex("""^(?:(?:public|internal|data|sealed|enum|abstract|open|annotation|value|inline|const|fun)\s+)*(?:class|interface|object|fun|val|var|typealias)\s+(?:<[^>]*>\s*)?(?:[\w.<>?, ]+\.)?(\w+)""")
        boardMain.walkTopDown().filter { it.isFile && it.extension == "kt" }.flatMap { f ->
            val lines = f.readLines()
            val pkg = lines.firstOrNull { it.startsWith("package ") }?.removePrefix("package ")?.trim() ?: return@flatMap emptySequence()
            lines.mapNotNull { decl.find(it)?.groupValues?.get(1) }.map { "$pkg.$it" }.filter { pkg.substringAfterLast(".") in boardPackages }.asSequence()
        }.toSet()
    }

    /** DP-5h-4: no core file imports a board class. Never add an entry. */
    private val remaining = emptySet<String>()

    private fun importers() = main.walkTopDown().filter { it.isFile && it.extension == "kt" }
        .filter { f -> f.readLines().any { l -> importRe.find(l)?.groupValues?.get(1) in boardSymbols } }
        .map { it.relativeTo(main).path.replace(File.separatorChar, '/') }.toSet()

    @Test fun `session and mailbox import no board package`() {
        assertTrue(main.isDirectory, "sources not found: $main")
        assertTrue(boardSymbols.size > 10, "infantryBoard declarations not found")
        val bad = importers().filter { it.substringBefore('/') in strict }
        assertTrue(bad.isEmpty(), "route through OrchestratorLink/DaemonApi instead:\n${bad.joinToString("\n")}")
    }

    @Test fun `other board importers are a closed list`() {
        assertEquals(remaining, importers().filter { it.substringBefore('/') !in strict }.toSet(), "new or removed board importer: update the list (it only shrinks)")
    }

    /** DP-5e: :infantryBoard names only the protocol, the daemon API and its own packages (the build also refuses an infantry dependency). */
    @Test fun `infantryBoard imports nothing of infantry`() {
        val board = File(TestDaemonPlugins.repo, "superiorSoftLibrary/infantryBoard/src/main/kotlin/com/superiorsoftllc/infantry")
        assertTrue(board.isDirectory, "sources not found: $board")
        val own = setOf("protocol", "daemon.api", "epics", "brief", "ledger", "context", "ticketfiles", "session", "agents", "worktree", "settings", "usage", "role", "persistence", "backlog", "mvp", "stories")
        val ref = Regex("""com\.superiorsoftllc\.infantry\.([a-z]+(?:\.api)?)""")
        val bad = board.walkTopDown().filter { it.isFile && it.extension == "kt" }.flatMap { f ->
            f.readLines().filterNot { it.trim().startsWith("*") || it.trim().startsWith("//") || it.trim().startsWith("/*") }
                .flatMap { ref.findAll(it).map { m -> m.groupValues[1] } }.filter { it !in own }.map { "${f.name}: $it" }
        }.toList()
        assertTrue(bad.isEmpty(), "infantryBoard must not import core:\n${bad.joinToString("\n")}")
    }
}
