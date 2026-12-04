// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
package com.superiorsoftllc.infantry.runner

import com.sun.jna.platform.win32.Kernel32
import com.sun.jna.platform.win32.WinNT
import java.util.UUID
import java.util.concurrent.TimeUnit
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/**
 * PROC-LEAK-1 (ticket 55312934): a session's Job Object keeps a DETACHED grandchild whose parent already exited, so the
 * process watch can still name (and at the session's end kill, by pid) what a tree walk loses.
 */
class SessionContainersTest {
    private val windows = System.getProperty("os.name").orEmpty().lowercase().contains("win")

    @Test fun `off Windows there is no container and nothing is claimed`() {
        if (windows) return
        val c = SessionContainers.forHost("t")
        assertEquals("none", c.kind)
        assertFalse(c.assign("s", ProcessHandle.current().pid()))
        assertTrue(c.members("s").isEmpty())
    }

    @Test fun `a shell's detached child stays in the session's job after the shell exits, and is gone once killed by pid`() {
        if (!windows) return
        val c = SessionContainers.forHost("test-" + UUID.randomUUID().toString().take(8))
        assertEquals("job object", c.kind)
        val key = "session-" + UUID.randomUUID().toString().take(8)
        // The shell waits for a line on stdin (QA-FIX-C: sent only once it is in the job; the old ~1 s ping wait lost the
        // race under a loaded full suite and forked before assign), starts a detached long ping, and exits.
        val shell = ProcessBuilder("cmd", "/c", "set /p gate= & start \"\" /b ping -n 120 127.0.0.1 >nul")
            .redirectErrorStream(true).redirectOutput(ProcessBuilder.Redirect.DISCARD).start()
        var detached: List<ProcessHandle> = emptyList()
        try {
            assertTrue(c.assign(key, shell.pid()), "the shell joins the session's job")
            shell.outputStream.use { it.write("go\r\n".toByteArray()) }
            assertTrue(shell.waitFor(30, TimeUnit.SECONDS), "the shell exits")
            val members = c.members(key)
            detached = members.mapNotNull { ProcessHandle.of(it).orElse(null) }
            val orphan = detached.firstOrNull { h -> h.info().command().orElse("").lowercase().endsWith("ping.exe") }
            assertTrue(orphan != null, "the detached child is still the session's: $members")
            assertFalse(orphan.parent().isPresent && orphan.parent().get().isAlive && orphan.parent().get().pid() == shell.pid(), "its parent is gone")
            assertFalse(ProcessHandle.current().pid() in members, "the daemon itself is never a member")

            // The session ends: its members are killed by pid (the process watch does this through its ledger).
            detached.forEach { it.destroyForcibly() }
            detached.forEach { it.onExit().get(10, TimeUnit.SECONDS) }
            assertTrue(detached.none { it.isAlive }, "the detached child is gone")
            assertTrue(c.members(key).isEmpty(), "an empty job lets go of its handle")
        } finally {
            detached.forEach { runCatching { it.destroyForcibly() } }
            shell.destroyForcibly()
            c.release(key)
        }
    }

    /**
     * QA-FIX-D: in the full suite the test above saw a member left after its detached child was killed: a terminated process
     * stays in the job's id list while any handle to it is open (another test's process scan held one). Here the test holds
     * that handle itself: the killed process is not a member any more, the handle still open.
     */
    @Test fun `a killed member is no longer a member while a handle to it is still open`() {
        if (!windows) return
        val c = SessionContainers.forHost("test-" + UUID.randomUUID().toString().take(8))
        val key = "session-" + UUID.randomUUID().toString().take(8)
        val child = ProcessBuilder("ping", "-n", "120", "127.0.0.1").redirectErrorStream(true)
            .redirectOutput(ProcessBuilder.Redirect.DISCARD).start()
        val k32 = Kernel32.INSTANCE
        val held = k32.OpenProcess(WinNT.SYNCHRONIZE or WinNT.PROCESS_QUERY_LIMITED_INFORMATION, false, child.pid().toInt())
        try {
            assertTrue(held != null, "the test holds a handle to the child")
            assertTrue(c.assign(key, child.pid()), "the child joins the session's job")
            val running = c.members(key)
            assertTrue(child.pid() in running, "a running child is a member: ${described(running)}")
            child.destroyForcibly()
            assertTrue(child.waitFor(10, TimeUnit.SECONDS), "the child is killed")
            val after = c.members(key)
            assertFalse(child.pid() in after, "a dead process is no member, even while a handle keeps it in the job's list: ${described(after)}")
            // QA-FIX-H: under a loaded full suite the child can start its console host only after it joined the job, so
            // that host is a member too and exits a moment after its client. The job then drains; it must not stay full.
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
            var left = after
            while (left.isNotEmpty() && System.nanoTime() < deadline) { Thread.sleep(50); left = c.members(key) }
            assertTrue(left.isEmpty(), "the job drains once the killed child's own processes have exited: ${described(left)}")
        } finally {
            held?.let { k32.CloseHandle(it) }
            child.destroyForcibly()
            c.release(key)
        }
    }

    private fun described(pids: List<Long>) = pids.map { pid ->
        pid to ProcessHandle.of(pid).flatMap { it.info().command() }.orElse("?")
    }
}
