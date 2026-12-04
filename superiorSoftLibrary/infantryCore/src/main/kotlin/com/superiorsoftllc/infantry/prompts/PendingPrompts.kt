// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
package com.superiorsoftllc.infantry.prompts

import com.superiorsoftllc.infantry.protocol.Envelope
import com.superiorsoftllc.infantry.protocol.PromptAsk
import com.superiorsoftllc.infantry.protocol.PromptDecisions
import com.superiorsoftllc.infantry.protocol.PromptKinds
import com.superiorsoftllc.infantry.protocol.PromptOption
import com.superiorsoftllc.infantry.protocol.PromptOutcomes
import com.superiorsoftllc.infantry.protocol.PromptRequest
import com.superiorsoftllc.infantry.protocol.PromptResolved
import com.superiorsoftllc.infantry.protocol.PromptResolvedBy
import com.superiorsoftllc.infantry.protocol.PromptResponse
import com.superiorsoftllc.infantry.session.SessionEvent
import com.superiorsoftllc.infantry.session.SessionState
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.Json
import java.util.UUID

/** PROMPT-1: the owner's answer to a tool approval. [allows] is what the harness acts on. */
enum class Decision(val wire: String) {
    ALLOW_ONCE(PromptDecisions.ALLOW_ONCE),
    ALLOW_SESSION(PromptDecisions.ALLOW_SESSION),
    /** PROMPT-6: allow, and store an [com.superiorsoftllc.infantry.protocol.ApprovalRule] for the session's project. */
    ALLOW_ALWAYS(PromptDecisions.ALLOW_ALWAYS),
    DENY(PromptDecisions.DENY);

    val allows: Boolean get() = this != DENY

    companion object {
        fun parse(text: String?): Decision? = entries.firstOrNull { it.wire == text?.trim() }
    }
}

/**
 * PROMPT-1: a select question a harness asks the owner. PROMPT-5: [timeoutMillis] replaces the daemon's
 * `prompts.timeoutSec` for this one question (null = the setting).
 */
data class QuestionSpec(
    val question: String,
    val options: List<PromptOption>,
    val multiSelect: Boolean = false,
    val allowOther: Boolean = false,
    val timeoutMillis: Long? = null,
    /** ASK-TIMER-2 (1.140.0): the label of the option the timer auto-selects at expiry; null = none (no answer). */
    val recommended: String? = null,
) {
    companion object {
        /** The longest question a `prompt_ask` may carry. */
        const val QUESTION_MAX = 2_000

        /**
         * PROMPT-5: the [QuestionSpec] a `prompt_ask` asks for. Refused ([IllegalArgumentException]): a blank or
         * over-long question, no options, a blank or repeated label, a `timeoutSec` outside 1..86400.
         */
        fun of(ask: PromptAsk): QuestionSpec {
            val question = ask.question.trim()
            require(question.isNotEmpty()) { "a question is required" }
            require(question.length <= QUESTION_MAX) { "the question is longer than $QUESTION_MAX characters" }
            require(ask.options.isNotEmpty()) { "at least one option is required" }
            val options = ask.options.map { PromptOption(it.label.trim(), it.description.trim()) }
            require(options.none { it.label.isEmpty() }) { "an option label cannot be blank" }
            val repeated = options.groupBy { it.label }.filterValues { it.size > 1 }.keys.firstOrNull()
            require(repeated == null) { "option '${repeated!!.take(80)}' is given twice" }
            val timeout = ask.timeoutSec?.also {
                require(it in PromptAsk.TIMEOUT_SEC_RANGE) {
                    "timeoutSec must be ${PromptAsk.TIMEOUT_SEC_RANGE.first}..${PromptAsk.TIMEOUT_SEC_RANGE.last}, got $it"
                }
            }
            val recommended = ask.recommended?.trim()?.takeIf { it.isNotEmpty() }?.also { rec ->
                require(options.any { it.label == rec }) { "recommended '${rec.take(80)}' is not one of the options" }
            }
            return QuestionSpec(question, options, ask.multiSelect, true, timeout?.let { it * 1_000L }, recommended)
        }

        /**
         * ASK-TIMER-2: the option a harness marked as recommended in its own label (Claude's AskUserQuestion convention,
         * "Use JWT (Recommended)"); null = none, or more than one.
         */
        fun recommendedIn(options: List<PromptOption>): String? =
            options.filter { RECOMMENDED_MARK.containsMatchIn(it.label) }.singleOrNull()?.label

        private val RECOMMENDED_MARK = Regex("""\(\s*recommended\s*\)""", RegexOption.IGNORE_CASE)
    }
}

/** PROMPT-1: the owner's answer to a [QuestionSpec]; [answered] false = no answer (timeout, session end, ...). */
data class Answer(val answers: List<String>, val otherText: String?, val answered: Boolean) {
    companion object {
        val NONE = Answer(emptyList(), null, answered = false)
    }
}

/**
 * PROMPT-1: the internal API a harness adapter calls when its CLI wants a human. Both calls SUSPEND until the owner
 * answers, the prompt times out, or the session ends; neither throws for those outcomes.
 */
interface PromptAsker {
    suspend fun requestApproval(session: String, tool: String, input: String): Decision

    /**
     * ASK-TIMER: [requestApproval], plus whether the prompt's timer decided it (so the worker is told why). ASK-TIMER-2:
     * [recommended] is the decision the asker recommends, which the timer auto-selects (null = `prompts.onTimeout`).
     */
    suspend fun requestApprovalOutcome(session: String, tool: String, input: String, recommended: Decision? = null): ApprovalOutcome =
        ApprovalOutcome(requestApproval(session, tool, input))
    suspend fun askQuestion(session: String, spec: QuestionSpec): Answer

    companion object {
        /** For a daemon (or a test) with no prompt relay: every approval is denied, every question unanswered. */
        val CANNOT_PROMPT: PromptAsker = object : PromptAsker {
            override suspend fun requestApproval(session: String, tool: String, input: String) = Decision.DENY
            override suspend fun askQuestion(session: String, spec: QuestionSpec) = Answer.NONE
        }
    }
}

/**
 * PROMPT-1 (contract 1.77.0): the daemon's open prompts, per session.
 *
 *  - [requestApproval] / [askQuestion] open a prompt, push `prompt_request` through [sink] and suspend the asker.
 *  - [respond] (a client's `prompt_response`) resolves it; an unknown, already resolved or malformed answer is an
 *    [IllegalArgumentException] and changes nothing.
 *  - Unanswered after [timeoutMillis] (read at every open; the daemon reads `prompts.timeoutSec`), a prompt resolves as
 *    deny / no answer. ASK-TIMER (1.139.0): [policyFor] gives the timer per session (0 = none) and the approval's
 *    action at expiry (`prompts.onTimeout`: deny | approve); `prompt_request.expiresAt` carries the deadline and the
 *    expiry is one [notice] line in the session's transcript. A session that ends ([onSessionEvent], [endSession]) resolves its open prompts the same way.
 *  - Every resolution, whoever caused it, pushes `prompt_resolved` through [sink], so every card closes.
 *  - `allow_session` remembers the tool for that session: a later [requestApproval] for it returns at once, with no
 *    prompt, until the session ends.
 *  - [snapshot] lists the prompts still open, for a client that (re)connects.
 *  - PROMPT-6 (1.78.0): `allow_always` also stores a rule in [rules] for the session's project ([projectOf]); a later
 *    [requestApproval] in ANY session of that project that a rule matches returns [Decision.ALLOW_ALWAYS] with no
 *    prompt, and [notice] gets "auto-allowed by rule <tool> [<prefix>]" for that session's transcript. Only `ask` mode
 *    reaches [requestApproval] (a `deny` run never relays a call here), so the rules are never consulted in `deny`.
 */
class PendingPrompts(
    private val timeoutMillis: () -> Long = { DEFAULT_TIMEOUT_MS },
    private val clock: () -> Long = System::currentTimeMillis,
    private val newId: () -> String = { UUID.randomUUID().toString() },
    /** PROMPT-6 / DP-10b: the remembered "Always allow" rules, a port Infantry_Approvals fills; the default stores none. */
    val rules: com.superiorsoftllc.infantry.daemon.api.ApprovalRulesHook = NoApprovalRules,
    /** PROMPT-6: the project a session belongs to; null = none, so no rule is matched or stored for it. */
    private val projectOf: (String) -> String? = { null },
    /**
     * ASK-TIMER (1.139.0): the timer a prompt of a session gets (global `prompts.timeoutSec` / `prompts.onTimeout`
     * with the session's override over it). Default: [timeoutMillis] and deny. A timeout of 0 = no timer.
     */
    private val policyFor: (String) -> PromptTimeoutPolicy = { PromptTimeoutPolicy(timeoutMillis()) },
) : PromptAsker {
    /** Where `prompt_request` / `prompt_resolved` go: the daemon points it at every connected client. */
    @Volatile
    var sink: (Envelope) -> Unit = {}

    /** PROMPT-6: a one-line transcript notice for a session (the daemon emits it as an `[infantry]` stderr line). */
    @Volatile
    var notice: (sessionId: String, text: String) -> Unit = { _, _ -> }

    private sealed interface Resolution {
        data class Approval(val decision: Decision) : Resolution
        data class Question(val answer: Answer) : Resolution
    }

    /**
     * RUNNER-PROMPT-RELAY-1: told when a prompt opens (with the call's whole input) and when it resolves, whoever resolved it. The
     * daemon uses it on a runner to relay the prompts of the sessions its orchestrator started. A failing observer changes nothing.
     */
    @Volatile
    var observer: PromptObserver? = null

    /**
     * RUNNER-PROMPT-RELAY-1: true for a session whose prompts are answered ELSEWHERE (a runner's session its orchestrator started: the
     * card is shown in the orchestrator's app, whose own timer applies). Such a prompt gets no timer here; [expireHeld] resolves it
     * by `prompts.onTimeout` only when the orchestrator has been unreachable for a whole timer.
     */
    @Volatile
    var heldElsewhere: (sessionId: String) -> Boolean = { false }

    /**
     * [fullInput] is the call's whole input (the card only carries a summary): an `allow_always` rule is made from it.
     * RUNNER-PROMPT-RELAY-1: [projectId] is the project of a relayed prompt (its session is not a session of this daemon).
     */
    private class Open(
        val request: PromptRequest,
        val fullInput: String? = null,
        val result: CompletableDeferred<Resolution> = CompletableDeferred(),
        val projectId: String? = null,
    ) {
        /** Who resolved it; set before [result] completes. */
        @Volatile
        var resolvedBy: String? = null
    }

    private val lock = Any()
    private val open = LinkedHashMap<String, Open>()
    /** Recently resolved ids, so a late second answer is refused as a duplicate rather than as unknown. */
    private val resolved = object : LinkedHashMap<String, Unit>() {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Unit>?) = size > RESOLVED_MEMORY
    }
    private val sessionAllowed = HashMap<String, MutableSet<String>>()

    override suspend fun requestApproval(session: String, tool: String, input: String): Decision =
        requestApprovalOutcome(session, tool, input).decision

    override suspend fun requestApprovalOutcome(session: String, tool: String, input: String, recommended: Decision?): ApprovalOutcome {
        if (isAllowedForSession(session, tool)) return ApprovalOutcome(Decision.ALLOW_SESSION)
        // PROMPT-6: a remembered rule of the session's project answers with no card (and one transcript line).
        val rule = runCatching { rules.match(projectOf(session), tool, input) }.getOrNull()
        if (rule != null) {
            runCatching { notice(session, ruleNotice(rule)) }
            return ApprovalOutcome(Decision.ALLOW_ALWAYS)
        }
        val policy = runCatching { policyFor(session) }.getOrElse { PromptTimeoutPolicy(DEFAULT_TIMEOUT_MS) }
        val own = ownTimer(session, policy)
        // ASK-TIMER-2: the timer never stores a rule or a session grant: a recommended allow is auto-selected as allow once.
        val autoPick = recommended?.let { if (it.allows) Decision.ALLOW_ONCE else Decision.DENY }
        val now = clock()
        val request = PromptRequest(
            promptId = newId(),
            sessionId = session,
            kind = PromptKinds.TOOL_APPROVAL,
            createdAt = now,
            tool = tool,
            input = summarize(input),
            expiresAt = expiry(now, policy.timeoutMillis),
            onTimeout = (autoPick ?: policy.onTimeout.decision).wire,
            recommended = autoPick?.wire,
        )
        val settled = await(request, fullInput = input, policy = own)
        val decision = (settled.resolution as? Resolution.Approval)?.decision ?: Decision.DENY
        return ApprovalOutcome(decision, timedOut = settled.resolvedBy == PromptResolvedBy.TIMEOUT, timeoutSec = policy.timeoutMillis / 1_000)
    }

    override suspend fun askQuestion(session: String, spec: QuestionSpec): Answer {
        val global = runCatching { policyFor(session) }.getOrElse { PromptTimeoutPolicy(DEFAULT_TIMEOUT_MS) }
        // PROMPT-5: a question's own timeout replaces the session's / the global one.
        val policy = spec.timeoutMillis?.let { global.copy(timeoutMillis = it) } ?: global
        val now = clock()
        val request = PromptRequest(
            promptId = newId(),
            sessionId = session,
            kind = PromptKinds.QUESTION,
            createdAt = now,
            expiresAt = expiry(now, policy.timeoutMillis),
            question = spec.question,
            options = spec.options,
            multiSelect = spec.multiSelect,
            allowOther = spec.allowOther,
            recommended = spec.recommended?.takeIf { rec -> spec.options.any { it.label == rec } },
        )
        return (await(request, policy = ownTimer(session, policy)).resolution as? Resolution.Question)?.answer ?: Answer.NONE
    }

    /** True when the owner chose `allow_session` for [tool] earlier in [session]. */
    fun isAllowedForSession(session: String, tool: String): Boolean =
        synchronized(lock) { sessionAllowed[session]?.contains(tool) == true }

    /** The prompts still open, oldest first. */
    fun snapshot(): List<PromptRequest> = synchronized(lock) { open.values.map { it.request } }

    /**
     * A client's `prompt_response`, answered by [resolvedBy] (`client:<n>`). Returns the `prompt_resolved` it caused.
     * Refused ([IllegalArgumentException], nothing changes): an unknown id, one already resolved, or an answer that
     * does not fit the prompt's kind and options.
     */
    fun respond(response: PromptResponse, resolvedBy: String): PromptResolved {
        val id = response.promptId.trim()
        require(id.isNotEmpty()) { "promptId is required" }
        val entry = synchronized(lock) {
            open[id] ?: throw IllegalArgumentException(
                if (resolved.containsKey(id)) "prompt '${id.take(80)}' is already resolved" else "unknown prompt '${id.take(80)}'",
            )
        }
        val resolution = validate(entry.request, response)
        return resolve(id, resolvedBy, resolution)
            ?: throw IllegalArgumentException("prompt '${id.take(80)}' is already resolved")
    }

    /** The daemon's session stream: a turn's end or a terminal session resolves that session's open prompts. */
    fun onSessionEvent(event: SessionEvent) {
        when (event) {
            is SessionEvent.Exit -> resolveSession(event.sessionId, PromptResolvedBy.SESSION_END)
            is SessionEvent.Status -> if (event.session.state in ENDED) endSession(event.session.id)
            else -> Unit
        }
    }

    /** [sessionId] ended: its open prompts resolve as deny / no answer and its `allow_session` tools are forgotten. */
    fun endSession(sessionId: String) {
        resolveSession(sessionId, PromptResolvedBy.SESSION_END)
        synchronized(lock) { sessionAllowed.remove(sessionId) }
    }

    /** The daemon is stopping: every open prompt resolves as deny / no answer. */
    fun closeAll(resolvedBy: String = PromptResolvedBy.DAEMON_STOP) {
        val entries = synchronized(lock) { open.values.toList() }
        entries.forEach { resolve(it.request.promptId, resolvedBy, noAnswer(it.request)) }
    }

    private fun resolveSession(sessionId: String, resolvedBy: String) {
        val entries = synchronized(lock) { open.values.filter { it.request.sessionId == sessionId } }
        entries.forEach { resolve(it.request.promptId, resolvedBy, noAnswer(it.request)) }
    }

    /** RUNNER-PROMPT-RELAY-1: the timer this daemon itself runs for a prompt of [session]: none when it is [heldElsewhere]. */
    private fun ownTimer(session: String, policy: PromptTimeoutPolicy): PromptTimeoutPolicy =
        if (runCatching { heldElsewhere(session) }.getOrDefault(false)) policy.copy(timeoutMillis = 0) else policy

    /**
     * RUNNER-PROMPT-RELAY-1 (the runner's fall back): resolve every open prompt of a [heldElsewhere] session whose timer
     * (`prompts.timeoutSec` / the session's override; a question's own timeout) has run out with the orchestrator unreachable for
     * all of it: no outbox read since [lastOrchestratorRead] (epoch millis; 0 = none since start), counted from the later of the
     * prompt's opening and that read. It resolves exactly as an expired local prompt (`prompts.onTimeout`, its recommended option),
     * with the same transcript line. Returns how many it resolved.
     */
    fun expireHeld(lastOrchestratorRead: Long): Int {
        val now = clock()
        val held = synchronized(lock) { open.values.filter { runCatching { heldElsewhere(it.request.sessionId) }.getOrDefault(false) } }
        var n = 0
        for (entry in held) {
            val r = entry.request
            val timeout = r.expiresAt?.let { it - r.createdAt } ?: continue
            if (timeout <= 0 || now - maxOf(r.createdAt, lastOrchestratorRead) < timeout) continue
            val policy = runCatching { policyFor(r.sessionId) }.getOrElse { PromptTimeoutPolicy(DEFAULT_TIMEOUT_MS) }.copy(timeoutMillis = timeout)
            if (resolve(r.promptId, PromptResolvedBy.TIMEOUT, onExpiry(r, policy)) != null) {
                n++
                runCatching { notice(r.sessionId, expiryNotice(r, policy) + " (the orchestrator could not be reached)") }
            }
        }
        return n
    }

    /**
     * RUNNER-PROMPT-RELAY-1 (the orchestrator's side): show [request], a prompt a session raised on a runner, as an open prompt of
     * this daemon, so every client shows the same card and answers it with the same `prompt_response` (the same callers may answer
     * it as a local one). Suspends until it resolves; the answer is what the runner must apply, or null when the runner already
     * closed it ([closeRelayed]) or it was already shown (a replayed event).
     *
     * * The timer is the runner's: [PromptRequest.expiresAt] - [PromptRequest.createdAt] from now, resolving by [PromptRequest.onTimeout]
     *   (its recommended option first), as the runner itself would.
     * * A remembered "Always allow" rule of [projectId] answers a tool approval at once (one transcript line), as for a local
     *   session; an `allow_always` answer stores the rule here from [fullInput].
     */
    suspend fun relay(request: PromptRequest, fullInput: String?, projectId: String?): com.superiorsoftllc.infantry.daemon.api.orchestrator.PromptReply? {
        val id = request.promptId.trim()
        if (id.isEmpty()) return null
        synchronized(lock) { if (open.containsKey(id) || resolved.containsKey(id)) return null }
        if (request.kind == PromptKinds.TOOL_APPROVAL && request.tool != null) {
            val rule = runCatching { rules.match(projectId, request.tool!!, fullInput ?: request.input.orEmpty()) }.getOrNull()
            if (rule != null) {
                synchronized(lock) { resolved[id] = Unit }
                runCatching { notice(request.sessionId, ruleNotice(rule)) }
                return com.superiorsoftllc.infantry.daemon.api.orchestrator.PromptReply(id, decision = Decision.ALLOW_ALWAYS.wire)
            }
        }
        val timeout = request.expiresAt?.let { (it - request.createdAt).coerceAtLeast(0) } ?: 0L
        val onTimeout = if (Decision.parse(request.onTimeout) == Decision.ALLOW_ONCE) TimeoutAction.APPROVE else TimeoutAction.DENY
        val policy = PromptTimeoutPolicy(timeout, onTimeout)
        val now = clock()
        val shown = request.copy(promptId = id, createdAt = now, expiresAt = expiry(now, timeout))
        val settled = await(shown, fullInput, policy, projectId)
        if (settled.resolvedBy.startsWith(RUNNER_RESOLVED)) return null
        return when (val r = settled.resolution) {
            is Resolution.Approval -> com.superiorsoftllc.infantry.daemon.api.orchestrator.PromptReply(id, decision = r.decision.wire)
            // A question with no answer (timeout without a recommended option) goes back as no answer: the runner's own resolution.
            is Resolution.Question -> if (r.answer.answered) com.superiorsoftllc.infantry.daemon.api.orchestrator.PromptReply(id, answers = r.answer.answers, otherText = r.answer.otherText)
            else com.superiorsoftllc.infantry.daemon.api.orchestrator.PromptReply(id)
        }
    }

    /**
     * RUNNER-PROMPT-RELAY-1: the runner closed relayed prompt [frame] (answered from here, timed out there, its session ended): the
     * card closes here too, with the runner's outcome. False = it was not open here (already closed).
     */
    fun closeRelayed(frame: PromptResolved): Boolean {
        val entry = synchronized(lock) { open[frame.promptId.trim()] } ?: return false
        val resolution = if (entry.request.kind == PromptKinds.TOOL_APPROVAL) Resolution.Approval(Decision.parse(frame.outcome) ?: Decision.DENY)
        else if (frame.outcome == PromptOutcomes.ANSWERED) Resolution.Question(Answer(emptyList(), null, answered = true))
        else Resolution.Question(Answer.NONE)
        return resolve(entry.request.promptId, RUNNER_RESOLVED + frame.resolvedBy, resolution) != null
    }

    /**
     * RUNNER-PROMPT-RELAY-1: apply the orchestrator's answer [reply] to an open prompt of [sessionId], as a client's
     * `prompt_response` from [resolvedBy]. False = it was not open (already resolved, or not a prompt of that session); an answer
     * that does not fit the prompt is refused with [IllegalArgumentException].
     */
    fun answerRelayed(sessionId: String, reply: com.superiorsoftllc.infantry.daemon.api.orchestrator.PromptReply, resolvedBy: String): Boolean {
        val id = reply.promptId.trim()
        val entry = synchronized(lock) { open[id] } ?: return false
        if (entry.request.sessionId != sessionId) return false
        val response = PromptResponse(id, reply.decision, reply.answers, reply.otherText)
        // A question the orchestrator could not get answered comes back with nothing in it: no answer, as a local timeout.
        val resolution = if (entry.request.kind != PromptKinds.TOOL_APPROVAL && reply.decision == null && reply.answers.isEmpty() && reply.otherText.isNullOrBlank())
            Resolution.Question(Answer.NONE) else validate(entry.request, response)
        return resolve(id, resolvedBy, resolution) != null
    }

    /** How a prompt was settled: its [resolution] and who caused it (`client:<n>`, [PromptResolvedBy.TIMEOUT], ...). */
    private data class Settled(val resolution: Resolution, val resolvedBy: String)

    /**
     * Open [request] and suspend until it resolves. ASK-TIMER: [policy] is its timer (0 = none); on expiry it resolves
     * with [PromptTimeoutPolicy.onTimeout] (a question: no answer) and one transcript line goes to [notice].
     */
    private suspend fun await(request: PromptRequest, fullInput: String? = null, policy: PromptTimeoutPolicy, projectId: String? = null): Settled {
        val entry = Open(request, fullInput, projectId = projectId)
        synchronized(lock) { open[request.promptId] = entry }
        sink(Envelope(Envelope.PROMPT_REQUEST, json.encodeToString(PromptRequest.serializer(), request), request.sessionId))
        observer?.let { o -> runCatching { o.opened(request, fullInput) } }
        try {
            val answered = if (policy.timeoutMillis <= 0) entry.result.await()
            else withTimeoutOrNull(policy.timeoutMillis) { entry.result.await() }
            if (answered != null) return Settled(answered, entry.resolvedBy ?: "")
            if (resolve(request.promptId, PromptResolvedBy.TIMEOUT, onExpiry(request, policy)) != null) {
                runCatching { notice(request.sessionId, expiryNotice(request, policy)) }
            }
            // Whoever won the race (the timeout above, or an answer that landed just before it) completed it.
            return Settled(entry.result.await(), entry.resolvedBy ?: "")
        } catch (e: CancellationException) {
            // The asker went away (its run was stopped): close the card everywhere instead of leaving it dangling.
            resolve(request.promptId, PromptResolvedBy.CANCELLED, noAnswer(request))
            throw e
        }
    }

    /** Resolve [id] once; null when it was not open (already resolved). Pushes `prompt_resolved` on success. */
    private fun resolve(id: String, resolvedBy: String, resolution: Resolution): PromptResolved? {
        val entry = synchronized(lock) {
            val entry = open.remove(id) ?: return null
            resolved[id] = Unit
            if (resolution is Resolution.Approval && resolution.decision == Decision.ALLOW_SESSION) {
                entry.request.tool?.let { tool -> sessionAllowed.getOrPut(entry.request.sessionId) { HashSet() }.add(tool) }
            }
            entry
        }
        // PROMPT-6: remember the rule before the asker resumes, so its very next call already matches. A store failure
        // is logged, never turned into a refusal: the owner said allow, and this call is allowed either way.
        if (resolution is Resolution.Approval && resolution.decision == Decision.ALLOW_ALWAYS) {
            val tool = entry.request.tool
            if (tool != null) {
                // RUNNER-PROMPT-RELAY-1: a relayed prompt names its project itself; a close the runner reports stores nothing again.
                val stored = if (resolvedBy.startsWith(RUNNER_RESOLVED)) true
                else runCatching { rules.remember(entry.projectId ?: projectOf(entry.request.sessionId), tool, entry.fullInput ?: entry.request.input.orEmpty()) }
                    .onFailure { System.err.println("[infantry] allow_always rule not stored: ${it.message}") }.getOrDefault(false)
                // DP-10b: no rule store (plugin absent) or nothing to store: allow_always lasts the session, no error.
                if (!stored) synchronized(lock) { sessionAllowed.getOrPut(entry.request.sessionId) { HashSet() }.add(tool) }
            }
        }
        entry.resolvedBy = resolvedBy
        entry.result.complete(resolution)
        val frame = PromptResolved(id, resolvedBy, outcomeOf(resolution))
        runCatching {
            sink(Envelope(Envelope.PROMPT_RESOLVED, json.encodeToString(PromptResolved.serializer(), frame), entry.request.sessionId))
        }
        observer?.let { o -> runCatching { o.resolved(entry.request, frame) } }
        return frame
    }

    private fun validate(request: PromptRequest, response: PromptResponse): Resolution = when (request.kind) {
        PromptKinds.TOOL_APPROVAL -> {
            require(response.answers.isEmpty() && response.otherText == null) { "a tool_approval answer takes only 'decision'" }
            val decision = Decision.parse(response.decision)
                ?: throw IllegalArgumentException("unknown decision '${response.decision?.take(40)}' (known: ${PromptDecisions.ALL.joinToString()})")
            Resolution.Approval(decision)
        }
        else -> {
            require(response.decision == null) { "a question answer takes 'answers' / 'otherText', not 'decision'" }
            val labels = request.options.map { it.label }.toSet()
            val unknown = response.answers.firstOrNull { it !in labels }
            require(unknown == null) { "unknown option '${unknown!!.take(80)}'" }
            require(response.answers.distinct().size == response.answers.size) { "an option is answered twice" }
            require(request.multiSelect || response.answers.size <= 1) { "this question takes one answer" }
            val other = response.otherText?.trim()?.takeIf { it.isNotEmpty() }
            require(response.answers.isNotEmpty() || other != null) { "an answer needs 'answers' or 'otherText'" }
            Resolution.Question(Answer(response.answers, other, answered = true))
        }
    }

    /**
     * ASK-TIMER-2: what an expired prompt resolves as: its RECOMMENDED option when it has one (a question's label, an
     * approval's decision); else `prompts.onTimeout` for an approval and no answer for a question.
     */
    private fun onExpiry(request: PromptRequest, policy: PromptTimeoutPolicy): Resolution = when {
        request.kind == PromptKinds.TOOL_APPROVAL ->
            Resolution.Approval(Decision.parse(request.recommended) ?: policy.onTimeout.decision)
        request.recommended != null -> Resolution.Question(Answer(listOf(request.recommended!!), null, answered = true))
        else -> Resolution.Question(Answer.NONE)
    }

    private fun noAnswer(request: PromptRequest): Resolution =
        if (request.kind == PromptKinds.TOOL_APPROVAL) Resolution.Approval(Decision.DENY) else Resolution.Question(Answer.NONE)

    private fun outcomeOf(resolution: Resolution): String = when (resolution) {
        is Resolution.Approval -> resolution.decision.wire
        is Resolution.Question -> if (resolution.answer.answered) PromptOutcomes.ANSWERED else PromptOutcomes.NO_ANSWER
    }

    companion object {
        const val DEFAULT_TIMEOUT_MS = 600_000L

        /** RUNNER-PROMPT-RELAY-1: the `resolvedBy` prefix of a relayed prompt the runner closed (`runner:<its resolvedBy>`). */
        const val RUNNER_RESOLVED = "runner:"
        /** The longest `input` summary a `prompt_request` carries. */
        const val INPUT_SUMMARY_MAX = 200
        private const val RESOLVED_MEMORY = 1024
        private val ENDED = setOf(SessionState.EXITED, SessionState.ORPHANED, SessionState.FAILED)
        private val json = Json { encodeDefaults = true }

        /** PROMPT-6: the transcript line for a call a rule answered: "auto-allowed by rule <tool> [<prefix>]". */
        fun ruleNotice(rule: com.superiorsoftllc.infantry.daemon.api.ApprovalRuleMatch): String =
            "auto-allowed by rule ${rule.tool}" + (rule.prefix?.let { " $it" } ?: "")

        /** ASK-TIMER: the deadline of a prompt opened at [now] with [timeoutMillis]; null = no timer. */
        fun expiry(now: Long, timeoutMillis: Long): Long? = if (timeoutMillis <= 0) null else now + timeoutMillis

        /** ASK-TIMER: the transcript line an expired prompt leaves, e.g. "tool approval for Bash timed out after 600s: auto-denied". */
        fun expiryNotice(request: PromptRequest, policy: PromptTimeoutPolicy): String {
            val after = "timed out after ${policy.timeoutMillis / 1_000}s with no answer"
            // ASK-TIMER-2: a recommended option was auto-selected.
            request.recommended?.let { rec ->
                val what = if (request.kind == PromptKinds.TOOL_APPROVAL) "tool approval for ${request.tool ?: "a tool"}"
                else "question \"${request.question.orEmpty().take(80)}\""
                return "auto-selected recommended: ${optionLabel(request, rec)} ($what $after)"
            }
            return if (request.kind == PromptKinds.TOOL_APPROVAL) {
                val action = if (policy.onTimeout == TimeoutAction.APPROVE) "auto-approved (allow once)" else "auto-denied"
                "tool approval for ${request.tool ?: "a tool"} $after: $action (prompts.onTimeout = ${policy.onTimeout.wire})"
            } else {
                "question \"${request.question.orEmpty().take(80)}\" $after: resolved as no answer"
            }
        }

        /** ASK-TIMER-2: an option in words: an approval decision as Allow / Deny, a question's label as is. */
        fun optionLabel(request: PromptRequest, option: String): String =
            if (request.kind != PromptKinds.TOOL_APPROVAL) option
            else if (Decision.parse(option)?.allows == true) "Allow" else "Deny"

        /** One line, at most [INPUT_SUMMARY_MAX] characters: a card shows what the call is, never its whole payload. */
        fun summarize(input: String): String {
            val oneLine = input.replace(Regex("\\s+"), " ").trim()
            return if (oneLine.length <= INPUT_SUMMARY_MAX) oneLine else oneLine.take(INPUT_SUMMARY_MAX - 1) + "…"
        }
    }
}

/** RUNNER-PROMPT-RELAY-1: what [PendingPrompts.observer] is told: a prompt opened (with the call's whole input) and it resolved. */
interface PromptObserver {
    fun opened(request: PromptRequest, fullInput: String?)
    fun resolved(request: PromptRequest, frame: PromptResolved)
}

/** DP-10b: the approval-rule port with no store behind it (Infantry_Approvals absent): no rule matches, none is kept. */
object NoApprovalRules : com.superiorsoftllc.infantry.daemon.api.ApprovalRulesHook {
    override fun match(projectId: String?, tool: String, input: String): com.superiorsoftllc.infantry.daemon.api.ApprovalRuleMatch? = null
    override fun remember(projectId: String?, tool: String, input: String): Boolean = false
}
