// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
package com.superiorsoftllc.infantry.protocol

import kotlinx.serialization.Serializable

/**
 * Contract 1.14.0 (story 9.5 wiring): what a trigger does when a run starts. Served: `start_next`
 * (hand out the top startable ticket, optionally only one assigned to [agentId] -- a profile id or
 * `role:<role>`) and, since 1.41.0, `prompt` (start a session for [agentId], REQUIRED, whose first message
 * is [prompt], with no ticket). A `pod` action is specified (PHASE9-SPEC 4.1) but not served yet, and is
 * refused rather than accepted and ignored; so is any other kind.
 */
@Serializable
data class TriggerAction(
    val kind: String = "start_next",
    /**
     * A profile id or `role:<role>`; since contract 1.155.0 (TRIG-API-1) also `session:<id>`: that one session, never replaced (a
     * session that is gone records `target_gone`). Served from TRIG-2d; until then a daemon refuses `session:` like any unknown target.
     */
    val agentId: String? = null,
    /** Contract 1.41.0: for kind `prompt`, the first message of the session the trigger starts; non-blank, at most [MAX_PROMPT_CHARS]. Refused on any other kind. */
    val prompt: String? = null,
) {
    companion object {
        const val MAX_PROMPT_CHARS = 4000
    }
}

/**
 * Contract 1.14.0: the `trigger_save` payload, decoded strictly. No [id] creates a trigger; an [id]
 * edits it (and keeps its state). Served kinds: `manual`, `schedule`, `ship`, `webhook` (since P9.6, see [webhookSecret]). `pod` actions are specified
 * but not served yet.
 */
@Serializable
data class TriggerSave(
    val id: String? = null,
    val name: String,
    val kind: String = "manual",
    val enabled: Boolean = true,
    /** Fixed coalescing window opened by the first event; 0 = start immediately (events mid-run still fold). */
    val coalesceMs: Long = 120_000,
    /** At most [ceilingRuns] starts per [ceilingWindowMs]; an event past it is refused and trips the trigger. */
    val ceilingRuns: Int = 6,
    val ceilingWindowMs: Long = 3_600_000,
    val action: TriggerAction = TriggerAction(),
    /** Contract 1.16.0: for kind `schedule`, the period between due events in ms; null = never due. */
    val intervalMs: Long? = null,
    /**
     * P9.6: for kind `webhook`, the per-hook HMAC secret (`POST /hooks/{id}` signs with it). REQUIRED on create,
     * 32..256 characters, no whitespace or control characters; on edit, absent keeps the stored one. WRITE-ONLY:
     * it is never echoed in a [TriggerView], an event or a log line. Refused on any other kind.
     */
    val webhookSecret: String? = null,
    /**
     * Contract 1.105.0 (TRIGGER-NUDGE): the project a `prompt` action mails into; the target role resolves among that
     * project's sessions. Null = no project (the prompt starts a ticketless session, as before 1.105.0). Refused on
     * an action other than `prompt`.
     */
    val projectId: String? = null,
    /**
     * Contract 1.155.0 (TRIG-API-1, additive; served since TRIG-AT-1): for kind `at` (a one-shot), when it fires, epoch ms. Required
     * for `at`, refused on any other kind. It fires once, then is disabled; a slot passed while the daemon was down fires once if it is
     * late by at most the setting `triggers.at.maxLateMs`, else it is recorded `missed`. No coalescing window or ceiling applies.
     */
    val fireAt: Long? = null,
    /** Contract 1.155.0: for kind `at`, delete the trigger once it has fired. False = keep it (disabled after its one firing). */
    val deleteAfterFire: Boolean = false,
    /**
     * Contract 1.155.0: the module that owns the trigger; null = a person. Stamped by the trigger service from the calling module
     * (daemon.api.triggers.TriggerOwnership), never taken from a client: since TRIG-AT-1 a `trigger_save` frame or capability call that names
     * an owner is refused, and a person cannot edit or delete an owned trigger. An owned trigger is dropped when its module is no longer loaded.
     */
    val owner: String? = null,
    /** Contract 1.155.0: the owner's own opaque key for the trigger (e.g. `calendar:cal-1a2b3c4d`); the service never reads it. */
    val ref: String? = null,
) {
    companion object {
        fun decode(text: String): TriggerSave = StrictJson.decode(serializer(), text, "trigger_save payload")
    }
}

/**
 * Contract 1.14.0: a trigger as the daemon holds it (`trigger` / `triggers`). [state] is `armed`,
 * `running`, `tripped` or `disabled`; a tripped trigger carries [trippedAt] and [trippedReason] and starts
 * nothing until `trigger_arm`.
 */
@Serializable
data class TriggerView(
    val id: String,
    val name: String,
    val kind: String,
    val action: TriggerAction,
    val enabled: Boolean,
    val state: String,
    val coalesceMs: Long,
    val ceilingRuns: Int,
    val ceilingWindowMs: Long,
    val createdAt: Long,
    val trippedAt: Long? = null,
    val trippedReason: String? = null,
    /** Contract 1.16.0: for kind `schedule`, the stored period in ms; null = not timed (or never due). */
    val intervalMs: Long? = null,
    /** Contract 1.105.0: the project a `prompt` action mails into; null = none. */
    val projectId: String? = null,
    /** Contract 1.105.0: when the trigger last ACCEPTED an event (started, folded, or mailed); null = never. */
    val lastFiredAt: Long? = null,
    /** Contract 1.105.0: for kind `schedule`, when the next event is due; null = not timed. Persisted: a slot already past at boot fires once. */
    val nextFireAt: Long? = null,
    /** Contract 1.155.0 (TRIG-API-1): for kind `at`, when it fires; null = not a one-shot. */
    val fireAt: Long? = null,
    /** Contract 1.155.0: for kind `at`, deleted once it has fired. */
    val deleteAfterFire: Boolean = false,
    /** Contract 1.155.0: the owning module; null = a person. The Triggers tab shows an owned trigger read-only. */
    val owner: String? = null,
    /** Contract 1.155.0: the owner's opaque key. */
    val ref: String? = null,
)

/**
 * Contract 1.14.0: one durable event row (`trigger_events`): every event gets one, oldest first, the last
 * 500 per trigger kept. [disposition] is lower snake case: `started`, `folded`, `followup_folded`,
 * `dropped_after_failure`, `refused_ceiling`, `suppressed_tripped`, `suppressed_disabled`, `duplicate`,
 * `missed`, `nothing_to_start`, `refused_launch_gate`, `wont_fix`; since 1.105.0 `mailed` (a `prompt` action's mail was
 * queued for its target) and `coalesced_pending` (an earlier prompt mail of this trigger is still undelivered, so this
 * event adds nothing); since 1.155.0 (TRIG-API-1, recorded from TRIG-2d) `target_gone` (a `session:<id>` target no longer exists;
 * nothing is spawned in its place).
 */
@Serializable
data class TriggerEventView(
    val eventId: String,
    val triggerId: String,
    val receivedAt: Long,
    val source: String,
    val disposition: String,
    val deliveryId: String? = null,
    val digest: String? = null,
)
