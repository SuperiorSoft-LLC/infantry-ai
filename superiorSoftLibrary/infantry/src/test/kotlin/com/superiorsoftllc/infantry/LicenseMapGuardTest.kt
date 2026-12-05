// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
package com.superiorsoftllc.infantry

import java.io.File
import kotlin.test.Test
import kotlin.test.assertTrue

/**
 * LICENSE-APPLY-1: every source file carries the SPDX id the license map gives its path. The rule lives in
 * `scripts/license-paths.txt` (first prefix wins, default Apache-2.0); `scripts/license-headers.sh` writes the headers.
 * A new file without a header, or with the wrong one, fails here and names the file. DRAFT until the public launch.
 */
class LicenseMapGuardTest {
    private val root: File = generateSequence(File("").absoluteFile) { it.parentFile }
        .first { File(it, "settings.gradle.kts").isFile && File(it, "AGENTS.md").isFile }

    private val skipDirs = setOf("build", ".git", ".gradle", ".worktrees", "node_modules", ".idea", "out", "generated")
    private val extensions = setOf("kt", "kts", "sh", "ps1", "mjs")

    private val rules: List<Pair<String, String>> = File(root, "scripts/license-paths.txt").readLines()
        .filter { it.isNotBlank() && !it.startsWith("#") }
        .map { it.substringBefore('\t') to it.substringAfter('\t').trim() }

    private fun expected(path: String): String = rules.firstOrNull { path.startsWith(it.first) }?.second ?: "Apache-2.0"

    @Test
    fun everySourceFileHasTheSpdxIdOfItsPath() {
        val bad = mutableListOf<String>()
        var seen = 0
        root.walkTopDown().onEnter { it.name !in skipDirs }.filter { it.isFile && it.extension in extensions }.forEach { f ->
            val path = f.relativeTo(root).path.replace(File.separatorChar, '/')
            // app/src-tauri/gen/ is written by `tauri android init` (generated, skipped like scripts/license-headers.sh does).
            if (path.startsWith("gradle/wrapper/") || path.startsWith("app/src-tauri/gen/")) return@forEach
            seen++
            val head = f.useLines { it.take(6).toList() }
            val id = head.firstNotNullOfOrNull { Regex("""SPDX-License-Identifier:\s*(\S+)""").find(it)?.groupValues?.get(1) }
            val want = expected(path)
            if (id != want) bad += "$path: has ${id ?: "no header"}, map says $want"
            // Third-party paths (any id other than the default) keep their own copyright; never stamp ours on them.
            else if (want == "Apache-2.0" && head.none { "Copyright (c) SuperiorSoft LLC" in it }) bad += "$path: no copyright line"
        }
        assertTrue(seen > 0, "no source files found under $root")
        assertTrue(bad.isEmpty(), "Run scripts/license-headers.sh. ${bad.size} file(s) off the license map:\n" + bad.take(40).joinToString("\n"))
    }

    @Test
    fun licenseTextsExist() {
        assertTrue(File(root, "LICENSES/Apache-2.0.txt").length() > 10_000, "LICENSES/Apache-2.0.txt missing")
        assertTrue("Apache License" in File(root, "LICENSE").readText(), "the root LICENSE is not the Apache-2.0 text")
    }

    /** LICENSE-2 (owner 2026-12-04): Infantry AI is Apache-2.0 throughout; no directory carries an MPL LICENSE again. */
    @Test
    fun noDirectoryCarriesAnMplLicense() {
        val mpl = root.walkTopDown().onEnter { it.name !in skipDirs }
            .filter { it.isFile && it.name == "LICENSE" && "Mozilla Public License" in it.readText() }
            .map { it.relativeTo(root).path.replace(File.separatorChar, '/') }.toList()
        assertTrue(mpl.isEmpty(), "MPL LICENSE file(s) in an Apache-2.0 repo: $mpl")
    }
}
