// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
package com.superiorsoftllc.infantry.daemon.plugins

import com.superiorsoftllc.infantry.daemon.api.board.TicketEvent
import com.superiorsoftllc.infantry.mailbox.Message
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import java.util.concurrent.ConcurrentHashMap

/**
 * SCRIPT-3: publishes the daemon's existing happenings as named events (names: [NamedEventBus.DAEMON_EVENTS]).
 * `ticket.commented` is published by the board plugin that owns comments, through `api.events.publish`.
 */
class DaemonEventPublisher(private val publish: (name: String, payload: String) -> Unit) {
    private val lastState = ConcurrentHashMap<String, String>()
    private val lastMcp = ConcurrentHashMap<String, String>()

    private fun obj(vararg f: Pair<String, Any?>) = JsonObject(f.filter { it.second != null }.associate { (k, v) ->
        k to (if (v is Number) JsonPrimitive(v) else JsonPrimitive(v.toString()))
    }).toString()

    fun ticket(e: TicketEvent) {
        val name = when (e.kind) {
            TicketEvent.CREATED -> "ticket.created"
            TicketEvent.UPDATED -> "ticket.updated"
            TicketEvent.DELETED -> "ticket.deleted"
            else -> "ticket.moved" // moved, started, done: all lane changes
        }
        publish(name, obj("ticketId" to e.ticketId, "from" to e.from, "to" to e.to, "kind" to e.kind, "seq" to e.seq))
    }

    /**
     * A session status push: [state] is the state name (`IDLE`, `BUSY`, ...). First sight of a session = started; entering IDLE = idle.
     * BRIDGE-EVENTS-1: the payload names the session's [ticketId] and [agentId] when it has them, so a `session.idle` hook knows whose turn ended.
     */
    fun sessionStatus(sessionId: String, state: String, role: String?, projectId: String?, ticketId: String? = null, agentId: String? = null) {
        val prev = lastState.put(sessionId, state)
        val p = obj("sessionId" to sessionId, "state" to state, "role" to role, "projectId" to projectId, "ticketId" to ticketId, "agentId" to agentId, "previous" to prev)
        if (prev == null) publish("session.started", p)
        if (state == "IDLE" && prev != "IDLE") publish("session.idle", p)
        // SCRIPT-SESSION-1: a turn is the time spent BUSY.
        if (state == "BUSY" && prev != "BUSY") publish("session.turn_started", p)
        if (prev == "BUSY" && state != "BUSY") publish("session.turn_ended", p)
    }

    /**
     * CLI-PTY-3: `session.mcp` when a session's MCP link ([mcp] = `connected` / `disconnected` / `reconnecting`, null = no live process)
     * differs from the last one seen. The first report of a session counts only when it is not null. Nothing else happens: a hook decides.
     */
    fun sessionMcp(sessionId: String, mcp: String?, at: Long?, role: String?, projectId: String?) {
        val key = mcp ?: NO_MCP
        val prev = lastMcp.put(sessionId, key)
        if (prev == key || (prev == null && mcp == null)) return
        publish("session.mcp", obj("sessionId" to sessionId, "state" to key, "previous" to prev?.takeIf { it != NO_MCP }, "at" to at, "role" to role, "projectId" to projectId))
    }

    fun sessionEnded(sessionId: String) {
        lastState.remove(sessionId)
        lastMcp.remove(sessionId)
        publish("session.ended", obj("sessionId" to sessionId))
    }

    /** SCRIPT-VIS-1: a prompt woke a session (`reason`: owner, agent, external, mail, mail-hook-delivered), or a hook handled a mail with no wake (`mail-handled`). */
    fun woken(sessionId: String, reason: String, ref: String?, projectId: String? = null) {
        publish("session.woken", obj("sessionId" to sessionId, "reason" to reason, "ref" to ref, "projectId" to projectId))
    }

    /** BRIDGE-EVENTS-1: `daemon.started`, once the port is bound; [payload] is [com.superiorsoftllc.infantry.session.DaemonStartedEvent.payload]. */
    fun daemonStarted(payload: String) = publish(com.superiorsoftllc.infantry.session.DaemonStartedEvent.NAME, payload)

    fun mail(m: Message) {
        publish("mail.sent", obj("id" to m.id, "from" to m.from, "to" to m.to, "subject" to m.subject, "threadId" to m.threadId))
    }

    private companion object {
        /** The `session.mcp` state of a session whose process is gone (its record carries no link). */
        const val NO_MCP = "none"
    }
}
