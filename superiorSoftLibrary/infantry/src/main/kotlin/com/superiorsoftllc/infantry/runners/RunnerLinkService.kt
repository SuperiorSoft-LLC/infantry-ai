// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
package com.superiorsoftllc.infantry.runners

import com.superiorsoftllc.infantry.daemon.api.orchestrator.OrchestratorReply
import com.superiorsoftllc.infantry.daemon.api.orchestrator.RunnerLink
import com.superiorsoftllc.infantry.daemon.api.runners.LinkAnswer
import com.superiorsoftllc.infantry.daemon.api.runners.LinkFailure
import com.superiorsoftllc.infantry.daemon.api.runners.LinkHandler
import com.superiorsoftllc.infantry.daemon.api.runners.LinkServing
import com.superiorsoftllc.infantry.daemon.api.runners.LinkTlsMaterial
import com.superiorsoftllc.infantry.daemon.api.runners.RunnerLinkTransport
import com.superiorsoftllc.infantry.daemon.api.runners.RunnerLinks
import com.superiorsoftllc.infantry.settings.LimitDef
import com.superiorsoftllc.infantry.settings.LimitRegistry
import com.superiorsoftllc.infantry.settings.RunnerLinkSettings
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.put
import java.io.File
import java.util.UUID
import com.superiorsoftllc.infantry.daemon.api.runners.RunnerLinkWire as F

/**
 * RUNNER-POOL-5: the daemon's share of the runner link, run every `limits.runners.linkCheckSeconds` by [tick]:
 *
 * * Runner side: once this daemon is paired (by `infantry runner pair` on its console), it serves the link (wss on
 *   `limits.runners.linkPort`); after a detach from either side it stops serving it.
 * * Orchestrator side: rekeys every paired runner whose credential is `limits.runners.credentialRotateDays` old.
 *
 * A daemon that was never paired opens nothing: no listener, no link keystore ([RunnerLinkStore.exists]).
 *
 * RUNNER-POOL-6a: the transport is a plugin's ([transport], `hooks.runnerLinkTransport`, read at each use so a hot load or unload
 * is seen). With none loaded the daemon serves no link and [admin] refuses the operations that need one ([NO_TRANSPORT]). The
 * `infantry runner pair|add|rotate|detach <name>` commands reach the daemon as the owner-only [ADMIN] frame ([admin]), so only
 * the daemon loads the plugin; the pairing listener `runner pair` used to open in the CLI process is opened here.
 *
 * RUNNER-POOL-6: [links] is the orchestrator side's [RunnerLinks] (`api.runnerLinks`): one frame to a paired runner by name, with
 * the url, pin and credential this store keeps; [starts] is the runner side's clone-and-push for starts with a git remote.
 */
class RunnerLinkService(
    private val stateDir: File,
    private val limit: (LimitDef) -> Long,
    private val settings: () -> RunnerLinkSettings.Values,
    private val runner: RunnerLink?,
    private val transport: () -> RunnerLinkTransport?,
    private val host: String = ANY_HOST,
    private val log: (String) -> Unit = { System.err.println(it) },
    private val clock: () -> Long = System::currentTimeMillis,
    private val starts: RemoteStarts? = null,
    /** RUNNER-POOL-7 (runner side): the agent frames this runner forwards to its orchestrator. */
    private val forwarder: FrameForwarder? = null,
    /** RUNNER-POOL-7 (orchestrator side): pulls and answers the frames the paired runners forward; [tick] keeps it on every paired runner. */
    private val pump: ForwardPump? = null,
    /** RUNNER-UP-1: this daemon's deployment mode id (`both` | `runner` | `orchestrator`), so `runner up` can refuse a board-only daemon. */
    private val mode: () -> String = { BOTH_MODE },
    /** RUNNER-PAIR-1: runs the runner-side `runner pair` through the owner's command (op `connect`); tests pass a fake. */
    private val connectIssuer: RunnerConnect.Issuer = RunnerConnect.processIssuer(),
    /** RUNNER-CRED-1 (runner side): where the secrets an orchestrator lends a start are held (memory only); null = none kept. */
    private val lent: LentCredentials? = null,
    /**
     * RUNNER-BEARER-STALE-1: where the runner prints its endpoint and live bearer after a rotation or a pairing: the console the
     * owner reads (`docker logs`), not only the log file. Defaults to [log].
     */
    private val announce: (String) -> Unit = log,
    /** RUNNER-ENDPOINT-1: the process environment (`INFANTRY_RUNNER_HOST`, `INFANTRY_RUNNER_PUBLIC_PORT` from `docker run -e`). */
    private val env: (String) -> String? = { com.superiorsoftllc.infantry.session.InfantryEnv.get(it) },
) : AutoCloseable {
    /** RUNNER-CRED-1 (orchestrator side): the harness ids whose key this app lends runner (name) at each start, for the check. */
    var lentKeysOf: (runner: String) -> Set<String> = { emptySet() }
    /** RUNNER-CRED-1 (runner side): this runner's owner chose the harness's own login here (see [RunnerLinkServer]'s `ownLogin`). */
    var ownLoginOf: (harnessId: String) -> Boolean = { false }

    /** RUNNER-UNIFY-3 (runner side): the pushed stream of the orchestrator's sessions here; set once the stream sequencer exists. */
    @Volatile var frameFeed: RunnerFrameFeed? = null
    /** RUNNER-CRED-1 (orchestrator side): the git credential a start in (project) on runner (name) would carry, for the check's `git` row. */
    var lentGitOf: (runner: String, projectId: String?) -> com.superiorsoftllc.infantry.daemon.api.orchestrator.GitCredential? = { _, _ -> null }

    private var serving: LinkServing? = null
    private var pairing: Pairing? = null
    private var toldNoTransport = false
    private var closed = false

    /**
     * A `runner pair` in progress: its one-time code and its listener.
     *
     * RUNNER-GRANT-AT-PAIR-1: [answering] guards the listener while a PAIR is being answered. Since the code is spent at the
     * start of the answer and the grants are written to the runner's settings before the answer goes out, a `pair_status` poll
     * (the runner console polls every 500 ms) saw "expired" in that window and closed the listener under the answer, so the
     * orchestrator lost the pairing it had in fact made. The flag makes the poll report its last known state instead.
     */
    private class Pairing(val codes: PairCodes, val name: String) {
        @Volatile var serving: LinkServing? = null
        @Volatile var answering = false
    }

    private val dir: File get() = RunnerLinkStore.dir(stateDir)

    /** RUNNER-PAIR-1: this runner's long-lived pairing bearer (none until `infantry runner bearer` / the image's first start makes it). */
    private val bearer: RunnerBearer = RunnerBearer.of(stateDir)

    @Synchronized
    fun tick() {
        // A closed service never re-opens the link listener: its ticker may fire once more while the daemon shuts down, and the port must be free for the restart.
        if (closed) return
        pairing?.let { p ->
            if (!p.answering && (RunnerLinkStore.open(stateDir).orchestrator() != null || p.codes.liveName(clock()) == null)) closePairing()
        }
        if (!RunnerLinkStore.exists(stateDir) && !bearer.exists()) {
            pump?.sync(emptyList())
            return
        }
        val store = settle() ?: return
        pump?.sync(store.runners().map { it.name })
        if (store.runners().isNotEmpty()) {
            peers(store).rotateDue(limit(LimitRegistry.RUNNERS_CREDENTIAL_ROTATE_DAYS)).forEach { log("[infantry] $it") }
        }
    }

    /**
     * Opens or closes the paired link listener to match the store; null when no transport is loaded (nothing more to do).
     * RUNNER-LINK-PORT-1: [pairStatus] runs it too the moment a pairing ends, so the paired listener takes the port over at once
     * instead of up to `limits.runners.linkCheckSeconds` later: in that gap nothing listened, so a reused code got a connection
     * refusal instead of the runner's refusal, and a detach from the orchestrator could not reach the runner.
     */
    private fun settle(): RunnerLinkStore? {
        val store = RunnerLinkStore.open(stateDir)
        val paired = store.orchestrator() != null
        val t = transport()
        if (t == null) {
            if (serving != null) {
                closeServing()
                log("[infantry] runner link: the transport plugin was unloaded; the link listener is stopped")
            }
            if (paired && !toldNoTransport) log("[infantry] runner link: paired, but not served: $NO_TRANSPORT")
            toldNoTransport = true
            return null
        }
        toldNoTransport = false
        // RUNNER-PAIR-1: a runner with a bearer serves its link before it is paired too: the bearer's PAIR comes in on it.
        val standing = bearer.exists()
        if ((paired || standing) && serving == null && pairing == null) {
            // RUNNER-LINK-PORT-2: the port a pairing listener just closed can lag a moment; retry before waiting for the next tick.
            var failure: Throwable? = null
            for (attempt in 1..SERVE_ATTEMPTS) {
                failure = runCatching { serve(store, t) }.exceptionOrNull()
                if (failure == null) break
                if (attempt < SERVE_ATTEMPTS) Thread.sleep(com.superiorsoftllc.infantry.settings.LimitRegistry.RUNNER_SERVE_RETRY_MS.default)
            }
            failure?.let { log("[infantry] runner link: could not serve the link: ${it.message}") }
        } else if (!paired && !standing && serving != null) {
            closeServing()
            log("[infantry] runner link: detached; the link listener is stopped")
        }
        return store
    }

    private fun pairedServer(store: RunnerLinkStore) = RunnerLinkServer(
        store, RunnerAudit(File(dir, RunnerAudit.FILE)), codes = null, settings = settings, runner = { runner }, starts = starts,
        forwarder = forwarder, forwardWaitCapMs = ::forwardWaitMs,
        limit = limit, cloneRoot = ::cloneRootDir, bearer = bearer.takeIf { it.exists() }, lent = lent,
        ownLogin = { ownLoginOf(it) }, log = log, onPaired = { announceBearer("paired") },
        frameFeed = { frameFeed }, pushWaitCapMs = ::pushWaitMs, pushFramesMax = { limit(LimitRegistry.RUNNERS_PUSH_FRAMES_MAX).toInt() },
    )

    private fun serve(store: RunnerLinkStore, t: RunnerLinkTransport) {
        val server = pairedServer(store)
        val plain = settings().allowPlainTailnet
        val s = t.serve(handler(server), host, linkPort(), if (plain) null else tls(store), callTimeoutMs())
        serving = s
        val who = store.orchestrator()?.name?.let { "for orchestrator $it" } ?: "for a pairing with this runner's bearer"
        log("[infantry] runner link: serving ${if (plain) "PLAIN ws (runners.allowPlainTailnet)" else "wss"} on $host:${s.port} $who")
    }

    /** RUNNER-POOL-6: the paired runners by name, for a runner binding plugin (credentials stay here). */
    val links: RunnerLinks = object : RunnerLinks {
        override fun paired(): List<String> =
            if (RunnerLinkStore.exists(stateDir)) RunnerLinkStore.open(stateDir).runners().map { it.name }.sorted() else emptyList()

        override fun call(runner: String, type: String, data: String): LinkAnswer {
            if (!RunnerLinkStore.exists(stateDir)) throw LinkFailure("no paired runner '$runner'")
            val store = RunnerLinkStore.open(stateDir)
            val r = store.runner(runner) ?: throw LinkFailure("no paired runner '$runner'")
            val answer = clientCall(limit, settings, transport).call(r.url, r.fingerprint.ifBlank { null }, store.selfId(), r.credential, type, data, limit(LimitRegistry.RUNNERS_LINK_CALL_SECONDS))
            return LinkAnswer(answer.type, answer.data)
        }

        /** RUNNER-UPDATE-1: the url the runner was paired at (an updater recognises a runner on this machine by its port). */
        override fun endpoint(runner: String): String? =
            if (RunnerLinkStore.exists(stateDir)) RunnerLinkStore.open(stateDir).runner(runner)?.url else null
    }

    /** The port the paired link is served on, or null while it is not served. */
    @Synchronized
    fun servingPort(): Int? = serving?.port

    /** The orchestrator-side operations over the loaded transport, with the daemon's settings. */
    fun peers(store: RunnerLinkStore): RunnerPeers = RunnerPeers(
        store, clientCall(limit, settings, transport), clock,
        callTimeoutSec = { limit(LimitRegistry.RUNNERS_LINK_CALL_SECONDS) },
        hostTimeoutSec = { limit(LimitRegistry.RUNNERS_ADD_HOST_TIMEOUT_SEC) },
    )

    /**
     * RUNNER-POOL-6a: one owner `runner_admin` request (`{"op": ..., ...}`) -> its answer object: `{"ok": true, ...}`, or
     * `{"ok": false, "error": <reason>, "presentedFingerprint": <fp or null>}`. Ops: `pair {name, allowProjects?, allowHarnesses?,
     * hosts?, grantOnPair?, harnessCeiling?}`, `pair_status`, `pair_cancel`, `add {name, url, code, fingerprint?, orchestratorName}`
     * or `add {link, name?, orchestratorName, grant?, projectId?}` (RUNNER-ADD-LINK-1; RUNNER-GRANT-AT-PAIR-1 adds `grant`),
     * `rotate {name}`, `detach {name}`, `check {name, projectId?, harness?}` (RUNNER-CHECK-1) and `test {name, harness?, model?}`
     * (RUNNER-TEST-1: one throwaway turn there, its reply, harness, seconds and session id).
     */
    @Synchronized
    fun admin(request: JsonObject): JsonObject = try {
        fun str(key: String) = (request[key] as? JsonPrimitive)?.takeIf { it.isString }?.content
        fun flag(key: String) = (request[key] as? JsonPrimitive)?.content in setOf("true", "1")
        fun need(key: String) = str(key)?.takeIf { it.isNotBlank() } ?: throw IllegalArgumentException("$key is required")
        val op = need("op")
        if (op in NEEDS_TRANSPORT && transport() == null) throw IllegalArgumentException(NO_TRANSPORT)
        when (op) {
            "pair" -> pair(need("name"), str("allowProjects"), str("allowHarnesses"), str("hosts"), flag("grantOnPair"), str("harnessCeiling"), str("port"))
            "pair_preview" -> JsonObject(
                ok() +
                    ("mode" to JsonPrimitive(mode())) +
                    ("installedHarnesses" to JsonArray(installedHarnesses().map(::JsonPrimitive))) +
                    ("grantsAtPairing" to JsonPrimitive(limit(LimitRegistry.RUNNERS_GRANT_PROJECTS_MAX).toString())),
            )
            "pair_status" -> pairStatus()
            "list" -> list()
            // RUNNER-UPDATE-1: beat every runner now, then list: after an update the row reads its new contract at once.
            "refresh" -> { runCatching { settle() }; list() }
            "pair_cancel" -> { closePairing(); ok() }
            "pause", "resume" -> {
                val name = need("name")
                val known = name == "local" || (RunnerLinkStore.exists(stateDir) && RunnerLinkStore.open(stateDir).runner(name) != null)
                require(known) { "no runner '${name.filter { it in ' '..'~' }.take(SHOWN_OP_SIZE)}'" }
                setPaused(name, op == "pause")
                ok("name" to name, "paused" to (op == "pause").toString())
            }
            // RUNNER-PAIR-1 (runner side): make or show this runner's long-lived bearer and its endpoint (step 1 of the 2 steps).
            "bearer" -> bearer(str("name"), flag("rotate"), str("hosts"), str("port"), str("allowProjects"), str("allowHarnesses"))
            // RUNNER-PAIR-1 (orchestrator side, step 2): the endpoint and bearer the runner printed; nothing else is asked.
            "add" -> if (str("bearer") != null) {
                addByBearer(need("bearer"), need("endpoint"), str("name"), str("orchestratorName").orEmpty())
            } else {
                // RUNNER-ADD-LINK-1: a pasted link (the one-string flow) or the older name/url/code/fingerprint form; both keep it.
                val store = RunnerLinkStore.open(stateDir)
                val text = str("link")
                // RUNNER-GRANT-AT-PAIR-1: the owner confirmed the one-time grant in the CLI/UI; this side only carries it.
                val grantAsked = flag("grant")
                val outcome = if (text != null) {
                    val parsed = when (val p = RunnerPairLink.parse(text)) {
                        is RunnerPairLink.Parsed.Ok -> p.link
                        is RunnerPairLink.Parsed.Bad -> throw IllegalArgumentException(p.reason)
                    }
                    if (grantAsked && !parsed.grant) {
                        throw IllegalArgumentException(
                            "that link carries no grant authority: its code was not issued with `--grant-on-pair` on the runner, so this " +
                                "pairing may not widen its grants; run `infantry runner pair --grant-on-pair` there, or grant by hand on the runner",
                        )
                    }
                    val project = str("projectId")?.takeIf { it.isNotBlank() }
                    if (grantAsked && project == null) {
                        throw IllegalArgumentException("granting at pairing needs the project to grant: run `infantry runner add ... --grant --project <id>` (or set INFANTRY_PROJECT_ID)")
                    }
                    val name = str("name")?.takeIf { it.isNotBlank() } ?: parsed.name
                    val grants = if (grantAsked) PairGrants(listOf(project!!), installedHarnesses()) else null
                    peers(store).addLink(parsed, name, str("orchestratorName").orEmpty(), settings().allowPlainTailnet, grants)
                } else {
                    if (grantAsked) throw IllegalArgumentException("`--grant` works with a pairing link (`infantry runner add '<infantry://runner?...>' --grant`); the by-hand form has no link to check the grant authority against")
                    val r = peers(store).add(need("name"), need("url"), need("code"), str("fingerprint"), str("orchestratorName").orEmpty())
                    AddOutcome(r, emptyList())
                }
                added(outcome)
            }
            // RUNNER-PAIR-1: one-step connect: the runner-side `pair` through the owner's command, its link redeemed here, never shown.
            "connect" -> connect(need("name"), need("via"), str("host"), str("port"), str("orchestratorName").orEmpty())
            "rotate" -> ok("name" to peers(RunnerLinkStore.open(stateDir)).rotate(need("name")).name)
            // RUNNER-CHECK-1: the health check (link, contract, sign-in, grants, git, disk) with the fix for each failing row.
            "check" -> check(need("name"), str("projectId"), str("harness"))
            // RUNNER-TEST-1: one throwaway turn on the runner, so the owner sees a real answer (and not only green check rows).
            "test" -> test(need("name"), str("harness"), str("model"))
            "detach" -> {
                if (!RunnerLinkStore.exists(stateDir)) throw IllegalArgumentException("this machine never paired")
                ok("remote" to peers(RunnerLinkStore.open(stateDir)).detach(need("name")))
            }
            else -> throw IllegalArgumentException("unknown runner_admin op '${op.filter { it in ' '..'~' }.take(SHOWN_OP_SIZE)}'")
        }
    } catch (e: LinkFailure) {
        failed(e.message, e.presentedFingerprint)
    } catch (e: IllegalArgumentException) {
        failed(e.message, null)
    }

    /** RUNNER-CHECK-1: where this runner keeps its clones (the check's disk row and its `ls-remote` folder). */
    private fun cloneRootDir(): File = RemoteStarts.cloneRootDir(runCatching { settings().cloneRoot }.getOrDefault(""), stateDir)

    /**
     * RUNNER-GRANT-AT-PAIR-1: the harness ids this daemon can run (its local runner's hello), without the no-harness placeholder.
     * On the runner they are the installed harnesses a pairing grant is intersected with (and the ceiling's default); on the
     * orchestrator they are what it asks to grant there (the runner keeps only the ones it has).
     */
    private fun installedHarnesses(): List<String> =
        runner?.hello()?.let { (it as? OrchestratorReply.Ok)?.value }?.harnesses.orEmpty()
            .map { it.id }
            .filter { it != com.superiorsoftllc.infantry.harness.NoHarnessProvider.ID }

    /**
     * RUNNER-CHECK-1 (docs/wiki/RunnerPairing-design.md 4, step 4): one health check of runner [name], from this side.
     *
     * The runner answers its own rows ([F.CHECK]); this adds the two only the orchestrator can decide:
     *
     * * `link`: it was reached, in how many ms (or the transport error, as a failing row instead of an exception).
     * * `git:origin`: the project's checkout has an `origin` to give the runner at all; without one the remote start would fail
     *   (when a `projectId` is named and this daemon can look the project up).
     *
     * A runner that does not know [F.CHECK] answers an error: one `contract` row says it is too old.
     */
    private fun check(name: String, projectId: String?, harness: String?): JsonObject {
        val store = RunnerLinkStore.open(stateDir)
        val r = store.runner(name) ?: throw IllegalArgumentException("no paired runner '${name.filter { it in ' '..'~' }.take(SHOWN_OP_SIZE)}'")
        val project = projectId?.takeIf { it.isNotBlank() }
        val remote = project?.let { runCatching { projectRemoteOf(it) }.getOrNull() }?.takeIf { it.isNotBlank() }
        val rows = mutableListOf<F.CheckRow>()
        if (project != null && remote == null) {
            rows += F.CheckRow(
                "git:origin", false, "project '$project' has no git remote: its checkout has no `origin`, so the runner has nothing to clone",
                "git -C <the project's folder on this machine> remote add origin <a url the runner can reach>",
            )
        }
        // RUNNER-GIT-IDENT-1: the identity a start for this project would carry, so the runner's `git:identity` row is the real answer.
        val identity = project?.let { runCatching { projectIdentityOf(it) }.getOrNull() }
        val request = F.CheckRequest(
            projectId = project, harness = harness?.takeIf { it.isNotBlank() }, gitRemote = remote, contract = F.CONTRACT,
            gitName = identity?.first, gitEmail = identity?.second,
            lentKeys = runCatching { lentKeysOf(name) }.getOrDefault(emptySet()).sorted(),
            git = remote?.let { runCatching { lentGitOf(name, project) }.getOrNull() },
        )
        val data = F.json.encodeToString(F.CheckRequest.serializer(), request)
        // The runner may spend limits.runners.checkGitSec in its git row: give the call that on top of a normal link call.
        val timeout = limit(LimitRegistry.RUNNERS_LINK_CALL_SECONDS) + limit(LimitRegistry.RUNNERS_CHECK_GIT_SEC)
        val started = clock()
        val answer = try {
            clientCall(limit, settings, transport).call(r.url, r.fingerprint.ifBlank { null }, store.selfId(), r.credential, F.CHECK, data, timeout)
        } catch (e: LinkFailure) {
            rows += F.CheckRow(
                "link", false, "cannot reach runner '$name' at ${r.url}: ${e.message}",
                "check the runner is running and its link port is reachable from this machine (a firewall or tailnet rule)",
            )
            return rowsJson(rows)
        }
        rows += F.CheckRow("link", true, "reached ${r.url} in ${clock() - started} ms")
        // RUNNER-REPAIR-1: a runner another app took over with its bearer (or one detached there) refuses this credential.
        if (!answer.ok && RunnerLinkServer.NOT_PAIRED in answer.data) {
            rows += F.CheckRow(
                "pairing", false,
                "runner '$name' is no longer paired with this app: another app paired it with its bearer, or it was detached there",
                "to use it here, Add runner again with its endpoint and bearer (the runner prints them at every start; `infantry runner bearer` there); that moves it back",
            )
            return rowsJson(rows)
        }
        if (!answer.ok) {
            rows += F.CheckRow(
                "contract", false,
                "runner too old for checks; update it (it answered: ${answer.data.filter { it in ' '..'~' }.take(SHOWN_OP_SIZE * 4)})",
                "update the runner to the same release as this daemon (restart it with the current image or install), then check again",
            )
            return rowsJson(rows)
        }
        val remoteRows = runCatching { F.json.decodeFromString(F.CheckAnswer.serializer(), answer.data) }.getOrNull()
            ?: return rowsJson(rows + F.CheckRow("contract", false, "the runner's check answer could not be read", "update the runner to the same release as this daemon"))
        return rowsJson(rows + remoteRows.rows)
    }

    private fun rowsJson(rows: List<F.CheckRow>): JsonObject = JsonObject(
        ok() + mapOf("rows" to JsonArray(rows.map { F.json.encodeToJsonElement(F.CheckRow.serializer(), it) })),
    )

    /**
     * RUNNER-TEST-1 (docs/wiki/RunnerPairing-design.md 4, step 6): "test this runner": one throwaway turn there, so the owner sees a
     * real answer from that machine and not only green check rows (RUNNER-E2E-3 found a start that "ran" and returned no output).
     *
     * The start is a start the orchestrator already sends ([F.START]): a provider, a model and a one-line prompt, with no ticket, no
     * git remote and no project, so the runner clones nothing and touches no project checkout. Its own grants still decide: a harness
     * not in its `runner.harnesses` is refused there, and that refusal is the answer's error, verbatim.
     *
     * The harness is the one asked for, else `echo` when the runner lists it (a test with it spends nothing), else the first harness
     * the runner reports signed IN; a runner with none refuses here, before anything runs. A test on a real model harness spends one
     * small turn of that account (docs/RUNNER-POOL.md section 5 says so, and the Runners card says it beside its Test button).
     *
     * The answer is read with [F.TRANSCRIPT] every `limits.runners.testPollMs` until a turn answer is there or
     * `limits.runners.testTurnSec` passes; then the session is removed for good ([F.REMOVE], which ends a live session first), so
     * neither side keeps a worker that did nothing. Answer: `{ok, harness, model, seconds, ms, sessionId, reply}`, or
     * `{ok: false, error, lastLines}` when no answer came back.
     *
     * This op holds the admin lock while it waits (one `test` at a time); a `runner pair` polling `pair_status` elsewhere waits for it.
     */
    private fun test(name: String, harness: String?, model: String?): JsonObject {
        val shown = name.filter { it in ' '..'~' }.take(SHOWN_OP_SIZE)
        if (!RunnerLinkStore.exists(stateDir) || RunnerLinkStore.open(stateDir).runner(name) == null) {
            throw IllegalArgumentException("no paired runner '$shown'")
        }
        val helloAnswer = links.call(name, F.HELLO, "{}")
        if (helloAnswer.type != F.REPLY) return testFailure("runner '$shown' answered its hello with: ${helloAnswer.data.ifBlank { "no reason" }}", emptyList(), "", null, 0)
        val hello = runCatching { F.json.decodeFromString(F.HelloAnswer.serializer(), helloAnswer.data) }.getOrNull()
            ?: return testFailure("runner '$shown' answered a hello this daemon cannot read", emptyList(), "", null, 0)
        val provider = harness?.takeIf { it.isNotBlank() } ?: run {
            // "none" is the no-harness placeholder, never a pick; an empty list means the runner reports no harness at all.
            val installed = hello.harnesses.filter { it.id != com.superiorsoftllc.infantry.harness.NoHarnessProvider.ID }
            if (installed.any { it.id == TEST_HARNESS }) TEST_HARNESS
            else installed.firstOrNull { it.loggedIn }?.id
                ?: throw IllegalArgumentException(
                    "no logged-in harness on '$shown'; run `infantry runner check $shown` to see what it can run and sign one in there",
                )
        }
        val chosenModel = model?.takeIf { it.isNotBlank() }
        val startedAt = clock()
        val start = links.call(
            name, F.START,
            F.json.encodeToString(
                F.StartRequest.serializer(),
                F.StartRequest(startId = "test-" + UUID.randomUUID(), provider = provider, model = chosenModel, prompt = TEST_PROMPT),
            ),
        )
        val startAnswer = if (start.type == F.REPLY) runCatching { F.json.decodeFromString(F.StartAnswer.serializer(), start.data) }.getOrNull() else null
        if (start.type != F.REPLY) return testFailure(start.data.ifBlank { "runner '$shown' refused the start" }, emptyList(), provider, chosenModel, clock() - startedAt)
        if (startAnswer == null) return testFailure("runner '$shown' answered a start this daemon cannot read", emptyList(), provider, chosenModel, clock() - startedAt)
        val sessionId = startAnswer.sessionId
        if (sessionId == null) return testFailure(startAnswer.refusal ?: "runner '$shown' started no session", emptyList(), provider, chosenModel, clock() - startedAt)

        val deadline = startedAt + limit(LimitRegistry.RUNNERS_TEST_TURN_SEC) * MS_PER_SECOND
        val pollMs = limit(LimitRegistry.RUNNERS_TEST_POLL_MS)
        var lines: List<String> = emptyList()
        var reply: String? = null
        while (true) {
            transcriptOf(name, sessionId)?.let { lines = it }
            reply = lines.asReversed().firstOrNull(::isTestAnswer)?.trim()?.let(::resultText)?.takeIf { it.isNotEmpty() }
            if (reply != null || clock() >= deadline) break
            sleepUntilNextPoll(pollMs, deadline)
        }
        val turnMillis = maxOf(0, clock() - startedAt)
        val cleaned = cleanUp(name, sessionId)
        val chars = limit(LimitRegistry.RUNNERS_TEST_REPLY_CHARS).toInt()
        return if (reply == null) {
            val out = testFailure("no answer from '$provider' on '$shown' within ${secondsOf(turnMillis)} s (limits.runners.testTurnSec)", lines, provider, chosenModel, turnMillis)
            if (cleaned) out else JsonObject(out + ("cleanup" to JsonPrimitive(LEFT_BEHIND)))
        } else {
            val out = buildJsonObject {
                put("ok", true)
                put("harness", provider)
                put("model", chosenModel ?: "")
                put("seconds", secondsOf(turnMillis))
                put("ms", turnMillis)
                put("sessionId", sessionId)
                put("reply", reply.take(chars))
            }
            if (cleaned) out else JsonObject(out + ("cleanup" to JsonPrimitive(LEFT_BEHIND)))
        }
    }

    /** RUNNER-TEST-1: the shape a test that got no answer answers: what failed, and the transcript it did have. */
    private fun testFailure(error: String, lines: List<String>, harness: String, model: String?, millis: Long): JsonObject {
        val budget = limit(LimitRegistry.RUNNERS_TEST_REPLY_CHARS).toInt()
        val tail = ArrayList<String>()
        var used = 0
        for (line in lines.asReversed()) {
            if (tail.isNotEmpty() && used + line.length > budget) break
            tail.add(0, line.take(budget))
            used += line.length
        }
        return buildJsonObject {
            put("ok", false)
            put("error", error)
            put("harness", harness)
            put("model", model ?: "")
            put("seconds", secondsOf(millis))
            put("ms", millis)
            put("lastLines", JsonArray(tail.map(::JsonPrimitive)))
        }
    }

    /** One greeting at the test session's transcript, or null when the runner did not answer it. */
    private fun transcriptOf(name: String, sessionId: String): List<String>? {
        val answer = runCatching {
            links.call(name, F.TRANSCRIPT, F.json.encodeToString(F.TranscriptRequest.serializer(), F.TranscriptRequest(sessionId)))
        }.getOrNull() ?: return null
        if (answer.type != F.REPLY) return null
        return runCatching { F.json.decodeFromString(F.TranscriptAnswer.serializer(), answer.data).lines }.getOrNull()
    }

    /**
     * RUNNER-TEST-1: whether [line] is a turn answer (what the harness said), not the request or a failure: the runner's transcript
     * marks the turn it was asked `[turn] ...` and its errors `error: ...`.
     */
    /** RUNNER-CLAUDE-PROOF-1: claude's stream-json `result` event carries the reply in its `result` field; show that text, not the event. */
    private fun resultText(line: String): String {
        if (!line.startsWith("{")) return line
        val obj = runCatching { F.json.parseToJsonElement(line) as? JsonObject }.getOrNull() ?: return line
        return replyTextOf(obj) ?: line
    }

    /**
     * The model's reply text in a JSON event line, or null when the event carries none: a stream-json `result` event (`result`)
     * or a `text` event whose `part.text` is the reply (opencode's JSON stream; RUNNER-PAIR-1: the runner answered "ready" there
     * and the test read it as noise, so a working runner showed "no answer").
     */
    private fun replyTextOf(obj: JsonObject): String? {
        fun str(o: JsonObject?, key: String) = (o?.get(key) as? JsonPrimitive)?.takeIf { it.isString }?.content
        return when (str(obj, "type")) {
            "result" -> str(obj, "result")
            "text" -> str(obj["part"] as? JsonObject, "text") ?: str(obj, "text")
            else -> null
        }?.takeIf { it.isNotBlank() }
    }

    private fun isTestAnswer(line: String): Boolean {
        val t = line.trim()
        // RUNNER-TEST-ANSWER-1: a failed turn ("[infantry] turn failed: ...") and a stream-json system event (claude's init line)
        // are not what the harness said: the first made a signed-out claude "answer", the second a reply of only {"type":"system"...}.
        return t.isNotEmpty() && !t.startsWith(TURN_LINE) && !t.startsWith(ERROR_LINE) &&
            !t.startsWith(FAILED_TURN_LINE) && !t.startsWith(SYSTEM_EVENT_LINE) && !t.startsWith(SESSION_NOTE_LINE) &&
            !isHarnessNoise(t)
    }

    /**
     * RUNNER-TEST-ANSWER-2: banner and protocol lines a real harness writes before it answers (opencode "server listening on ...",
     * pi `extension_ui_request` / other non-reply JSON events) are not the model's reply; the test keeps waiting past them.
     */
    private fun isHarnessNoise(t: String): Boolean {
        if (t.contains("server listening", ignoreCase = true)) return true
        if (!t.startsWith("{")) return false
        val obj = runCatching { F.json.parseToJsonElement(t) as? JsonObject }.getOrNull() ?: return false
        val type = (obj["type"] as? JsonPrimitive)?.content
        return type != null && replyTextOf(obj) == null
    }

    /**
     * RUNNER-TEST-1: end the test session for good and remove it, so no worker that did nothing stays on either session list. One
     * frame does both ([F.REMOVE] ends a live session first); an older runner that does not know it is still stopped ([F.STOP],
     * force) so no turn keeps running, and the answer then carries [LEFT_BEHIND]. True = nothing is left on the runner's list.
     */
    private fun cleanUp(name: String, sessionId: String): Boolean {
        val removed = runCatching {
            links.call(name, F.REMOVE, F.json.encodeToString(F.RemoveRequest.serializer(), F.RemoveRequest(sessionId)))
        }.getOrNull()
        // `removed = false` is "the runner no longer had it": nothing is left behind either.
        if (removed?.type == F.REPLY) return true
        runCatching { links.call(name, F.STOP, F.json.encodeToString(F.StopRequest.serializer(), F.StopRequest(sessionId, TEST_STOP_REASON, force = true))) }
        return false
    }

    /** Wait [pollMs], but never past [deadline]. */
    private fun sleepUntilNextPoll(pollMs: Long, deadline: Long) {
        val wait = minOf(pollMs, deadline - clock()).coerceAtLeast(0)
        if (wait > 0) Thread.sleep(wait)
    }

    /** Whole seconds a test turn took, at least 1 (a sub-second answer reads as "1 s", never "0 s"). */
    private fun secondsOf(millis: Long): Long = ((millis + MS_PER_SECOND - 1) / MS_PER_SECOND).coerceAtLeast(1)

    /**
     * RUNNER-POOL-10: what the Runners card shows. The pool fills health, workers and caps through [rowStatus] (one runner name -> its
     * fields); this adds the paired url and pinned fingerprint. `enabled` is [enabledNow]. Read only: pause is the setting
     * `runners.<name>.paused`, detach and rotate are the ops above.
     */
    @Volatile var rowStatus: (String) -> Map<String, String> = { emptyMap() }
    @Volatile var enabledNow: () -> Boolean = { false }
    /** RUNNER-POOL-11: writes `runners.<name>.paused` for the `pause` / `resume` ops; the daemon wires the setting. */
    @Volatile var setPaused: (String, Boolean) -> Unit = { _, _ -> }
    /** RUNNER-ADD-LINK-1: writes `runners.enabled`; the first successful add turns it on so one paste is enough. */
    @Volatile var setEnabled: (Boolean) -> Unit = { }
    /** RUNNER-CARD-STALE-1b: runs one heartbeat round after a list-changing op, before clients are told, so a new runner is not listed `down` until the next period. */
    @Volatile var settle: () -> Unit = { }
    /**
     * RUNNER-CHECK-1: the git remote of a project (`origin` of its checkout), the same lookup a remote start uses; null = the
     * project has none, which the check reports as its `git:origin` row.
     */
    @Volatile var projectRemoteOf: (String?) -> String? = { null }

    /** RUNNER-GIT-IDENT-1: the git identity (name, email) of a project's checkout, the same lookup a remote start uses; null = none. */
    @Volatile var projectIdentityOf: (String?) -> Pair<String, String>? = { null }

    private fun list(): JsonObject {
        val paired = if (RunnerLinkStore.exists(stateDir)) RunnerLinkStore.open(stateDir).runners() else emptyList()
        val rows = (listOf("local") + paired.map { it.name }).map { name ->
            val peer = paired.firstOrNull { it.name == name }
            JsonObject((rowStatus(name) + listOfNotNull("name" to name, peer?.let { "url" to it.url }, peer?.let { "fingerprint" to it.fingerprint })).mapValues { JsonPrimitive(it.value) })
        }
        return JsonObject(ok().plus(mapOf("enabled" to JsonPrimitive(enabledNow()), "runners" to JsonArray(rows))))
    }

    /** The answer of a successful add (op `add` and op `connect`). */
    private fun added(outcome: AddOutcome): JsonObject {
        // Adding a runner IS the owner's consent (`runner_admin` is owner-only), so the first add turns the feature on too.
        val turnedOn = !enabledNow() && runCatching { setEnabled(true) }.isSuccess
        val r = outcome.runner
        return JsonObject(
            ok(
                "name" to r.name, "url" to r.url, "runnerId" to r.runnerId,
                "skipped" to outcome.skipped.joinToString("; ").takeIf { it.isNotEmpty() },
                "enabledTurnedOn" to turnedOn.toString(),
                "grantRefusal" to outcome.grantRefusal,
                "replaced" to outcome.replacedOrchestrator,
            ) + mapOf(
                "grantedProjects" to JsonArray(outcome.grantedProjects.map(::JsonPrimitive)),
                "grantedHarnesses" to JsonArray(outcome.grantedHarnesses.map(::JsonPrimitive)),
            ),
        )
    }

    /**
     * RUNNER-PAIR-1 ([RunnerConnect]): runs `<via> infantry runner pair --name [name] --allow-projects * --allow-harnesses *` and
     * redeems the link it prints, exactly like `add '<link>'`. The link stays here: the answer carries the runner, never the link.
     */
    private fun connect(name: String, via: String, host: String?, port: String?, orchestratorName: String): JsonObject {
        require(RunnerLinkStore.NAME.matches(name)) { "runner name '${name.filter { it in ' '..'~' }.take(SHOWN_OP_SIZE)}' must be 1-32 of a-z, 0-9 and '-' (starting with a letter or digit)" }
        val store = RunnerLinkStore.open(stateDir)
        // Connect again is always allowed: a runner that still answers is already connected (nothing to pair); one that does not
        // (recreated container, wiped volume) gets a fresh code, and only once the runner issued one is the stale entry replaced.
        val existing = store.runner(name)
        if (existing != null && answers(name)) {
            val turnedOn = !enabledNow() && runCatching { setEnabled(true) }.isSuccess
            return ok("name" to name, "url" to existing.url, "runnerId" to existing.runnerId, "already" to "true", "enabledTurnedOn" to turnedOn.toString())
        }
        val (reachHost, reachPort) = RunnerConnect.address(host, port)
        val viaWords = RunnerConnect.splitVia(via)
        val argv = RunnerConnect.pairCommand(viaWords, name)
        val waitMs = limit(LimitRegistry.RUNNERS_CONNECT_SEC) * MS_PER_SECOND
        val issued = connectIssuer.issue(argv, waitMs)
        var finished = false
        try {
            val text = issued.link ?: throw IllegalArgumentException(issued.failure ?: "the runner printed no pairing link")
            val parsed = when (val p = RunnerPairLink.parse(text)) {
                is RunnerPairLink.Parsed.Ok -> RunnerConnect.reachAt(p.link, reachHost, reachPort)
                is RunnerPairLink.Parsed.Bad -> throw IllegalArgumentException("the runner printed a pairing link this machine cannot read (${p.reason})")
            }
            // The runner issued a fresh code, so it is not paired with the entry kept here any more: that entry is stale.
            if (existing != null) store.removeRunner(name)
            val outcome = try {
                peers(store).addLink(parsed, name, orchestratorName, settings().allowPlainTailnet, null)
            } catch (e: LinkFailure) {
                throw LinkFailure(RunnerConnect.unreachableHint(e.message, host, port), e.presentedFingerprint)
            }
            log("[infantry] runner link: connected runner '$name' in one step" + if (existing != null) " (replaced its stale pairing)" else "")
            issued.finish(waitMs)
            finished = true
            settleRunner(viaWords, name, waitMs)
            return added(outcome)
        } finally {
            if (!finished) issued.finish(waitMs)
        }
    }

    /** Whether the paired runner [name] answers a hello now. */
    private fun answers(name: String): Boolean = runCatching { links.call(name, F.HELLO, "{}").type == F.REPLY }.getOrDefault(false)

    /**
     * RUNNER-PAIR-1: a runner opens its paired listener when its own `pair_status` sees the pairing end; a runner older than this
     * fix could miss that and wait for its next tick (up to `limits.runners.linkCheckSeconds`), so the check the app opens right
     * after Connect was red. Ask it once through the same command ([RunnerConnect.settleCommand]), then wait until it answers.
     */
    private fun settleRunner(via: List<String>, name: String, waitMs: Long) {
        if (answers(name)) return
        val deadline = clock() + waitMs
        runCatching { connectIssuer.issue(RunnerConnect.settleCommand(via, name), waitMs).finish(0) }
        val pollMs = limit(LimitRegistry.RUNNERS_TEST_POLL_MS)
        while (!answers(name) && clock() < deadline) sleepUntilNextPoll(pollMs, deadline)
    }

    /** RUNNER-DEFAULTS-1: stores the owner's explicit grant (`runner.projects` / `runner.harnesses`); the daemon wires the setting. */
    @Volatile var grant: (key: String, ids: List<String>) -> Unit = { _, _ -> }

    private fun pair(
        name: String,
        allowProjects: String? = null,
        allowHarnesses: String? = null,
        hosts: String? = null,
        grantOnPair: Boolean = false,
        harnessCeiling: String? = null,
        /** RUNNER-LINK-HOST-1: the port the link advertises when it differs from the listener (a Docker `-p 18921:8790`). */
        advertisePort: String? = null,
    ): JsonObject {
        val advertised = advertisePort?.takeIf { it.isNotBlank() }?.let { p ->
            p.toIntOrNull()?.takeIf { it in 1..65535 } ?: throw IllegalArgumentException("--port must be a port number (1-65535), the one the orchestrator reaches this runner on")
        }
        require(RunnerLinkStore.NAME.matches(name)) { "runner name '$name' must be 1-32 of a-z, 0-9 and '-' (starting with a letter or digit)" }
        val t = transport() ?: throw IllegalArgumentException(NO_TRANSPORT)
        val store = RunnerLinkStore.open(stateDir)
        store.orchestrator()?.let {
            throw IllegalArgumentException(
                "this runner is already paired with orchestrator ${it.name}; a one-time code cannot move it. Paste this runner's bearer " +
                    "(`infantry runner bearer` prints it) in the other app instead: it moves the runner there. Or `infantry runner detach` first.",
            )
        }
        // A new `runner pair` replaces one still open: its code dies with its listener.
        closePairing()
        // RUNNER-LINK-PORT-1: `runner detach` on this machine unpairs the store from the CLI process, so the paired listener still
        // holds the port until the next tick ("Address already in use" on an immediate re-pair). It serves nobody now: free the port.
        if (serving != null) {
            closeServing()
            log("[infantry] runner link: detached; the link listener is stopped")
        }
        // The grant is the owner's flag or console answer; null = untouched (the settings keep their values).
        fun ids(csv: String?) = csv?.split(',')?.map { it.trim() }?.filter { it.isNotEmpty() }
        // RUNNER-GRANT-AT-PAIR-1: `--grant-harnesses-max` is the ceiling of the one grant this code carries (empty = installed here).
        val ceiling = ids(harnessCeiling).orEmpty().filter { it != RunnerLinkSettings.ANY }
        if (grantOnPair) {
            // A grant at pairing is ONE project, chosen on the orchestrator: names it here would grant everything blindly.
            require(allowProjects == null) {
                "--grant-on-pair is the alternative to --allow-projects: the project is granted once, from the orchestrator, at pairing. Use one or the other"
            }
            require(ceiling.all { RunnerLinkSettings.isId(it) }) { "--grant-harnesses-max takes harness ids (comma separated)" }
        }
        ids(allowProjects)?.let { grant(RunnerLinkSettings.PROJECTS, it) }
        ids(allowHarnesses)?.let { grant(RunnerLinkSettings.HARNESSES, it) }
        val values = settings()
        val plain = values.allowPlainTailnet
        val tls = if (plain) null else tls(store)
        val fingerprint = tls?.let(t::fingerprint)
        val codes = PairCodes(
            File(dir, PairCodes.ATTEMPTS_FILE),
            expiryMs = { limit(LimitRegistry.RUNNERS_PAIR_CODE_MIN) * MS_PER_MINUTE },
            attemptsPerHour = { limit(LimitRegistry.RUNNERS_PAIR_ATTEMPTS_PER_HOUR) },
        )
        // The pairing server does not reach the local runner (`runner = { null }`): it only needs what is installed here and the
        // add-to-setting write a granted code makes.
        val server = RunnerLinkServer(
            store, RunnerAudit(File(dir, RunnerAudit.FILE)), codes, settings = { values }, runner = { null }, clock = clock,
            limit = limit, installedHarnesses = ::installedHarnesses,
            grantAdd = { key, add ->
                val live = settings()
                val current = if (key == RunnerLinkSettings.PROJECTS) live.projects else live.harnesses
                grant(key, (current + add).distinct())
            },
        )
        val pending = Pairing(codes, name)
        pairing = pending
        val s = try {
            t.serve(pairingHandler(server, pending), host, linkPort(), tls, callTimeoutMs())
        } catch (e: Exception) {
            // RUNNER-LINK-PORT-1: a pairing that never listened is no pairing; [tick] must not keep it (it blocks serving).
            pairing = null
            throw IllegalArgumentException("cannot serve the runner link on port ${linkPort()} (${e.message}); is the daemon already serving it, or set limits.runners.linkPort")
        }
        val code = codes.issue(name, clock(), grant = grantOnPair, harnessCeiling = ceiling)
        pending.serving = s
        // RUNNER-LINK-1: the one link; `code`, `fingerprint` and `port` stay for older CLIs.
        val candidates = RunnerPairLink.candidates(listOfNotNull(hosts), values.advertiseHosts, limit(LimitRegistry.RUNNERS_ADVERTISE_HOSTS_MAX).toInt())
        val link = candidates.takeIf { it.isNotEmpty() }?.let { RunnerPairLink(name, it, advertised ?: s.port, code, fingerprint, plain, grantOnPair).toUri() }
        return ok(
            "code" to code, "link" to link, "fingerprint" to fingerprint, "port" to s.port.toString(), "plain" to plain.toString(),
            "expiryMin" to limit(LimitRegistry.RUNNERS_PAIR_CODE_MIN).toString(), "grant" to grantOnPair.toString(),
        ).let {
            JsonObject(
                it + mapOf(
                    "projects" to JsonArray(values.projects.map(::JsonPrimitive)),
                    "harnesses" to JsonArray(values.harnesses.map(::JsonPrimitive)),
                    "harnessCeiling" to JsonArray(ceiling.map(::JsonPrimitive)),
                    "installedHarnesses" to JsonArray(installedHarnesses().map(::JsonPrimitive)),
                ),
            )
        }
    }

    /**
     * RUNNER-PAIR-1 (step 1 of the owner's 2 steps): this runner's long-lived bearer, made now when there is none ([rotate] makes a
     * new one; every earlier bearer is refused from then on, a paired orchestrator keeps its link credential), and the endpoint to
     * paste beside it. The link is served at once (paired or not), so the bearer works the moment it is printed.
     *
     * Grants: the owner's flags when given; otherwise an EMPTY `runner.projects` / `runner.harnesses` becomes `*` (a runner is "just
     * another space for any project and any harness", owner requirement); a list the owner narrowed is kept as is.
     */
    private fun bearer(name: String?, rotate: Boolean, hosts: String?, advertisePort: String?, allowProjects: String?, allowHarnesses: String?): JsonObject {
        val advertised = advertisedPort(advertisePort)
        if (transport() == null) throw IllegalArgumentException(NO_TRANSPORT)
        val store = RunnerLinkStore.open(stateDir)
        val before = bearer.read()
        val value = bearer.ensure(name, rotate)
        fun ids(csv: String?) = csv?.split(',')?.map { it.trim() }?.filter { it.isNotEmpty() }
        val current = settings()
        (ids(allowProjects) ?: listOf(RunnerLinkSettings.ANY).takeIf { current.projects.isEmpty() })?.let { grant(RunnerLinkSettings.PROJECTS, it) }
        (ids(allowHarnesses) ?: listOf(RunnerLinkSettings.ANY).takeIf { current.harnesses.isEmpty() })?.let { grant(RunnerLinkSettings.HARNESSES, it) }
        val values = settings()
        // The served link reads the bearer file on every PAIR, so a rotate is live at once; only an unserved link is opened here.
        if (pairing == null) settle()
        val view = bearerView(store, value, hosts, advertised)
        // RUNNER-BEARER-STALE-1: a new secret (rotate, rename) makes every bearer printed before it wrong, so print the live one again.
        if (before != null && before != value) announceBearer("rotated", hosts, advertised)
        return JsonObject(
            ok(
                "name" to value.name, "endpoint" to view.endpoint, "bearer" to view.bearer,
                "hostGuessed" to view.hostGuessed.toString(),
                "serving" to (serving != null).toString(), "rotated" to rotate.toString(),
                "pairedWith" to store.orchestrator()?.name,
            ) + mapOf(
                "projects" to JsonArray(values.projects.map(::JsonPrimitive)),
                "harnesses" to JsonArray(values.harnesses.map(::JsonPrimitive)),
            ),
        )
    }

    private fun advertisedPort(text: String?): Int? = text?.takeIf { it.isNotBlank() }?.let { p ->
        p.toIntOrNull()?.takeIf { it in 1..LAST_PORT } ?: throw IllegalArgumentException("--port must be a port number (1-65535), the one the orchestrator reaches this runner on")
    }

    /** What step 1 prints: the endpoint the PC dials, the bearer text, and whether the host is only this machine's own guess. */
    private data class BearerView(val endpoint: String, val bearer: String, val hostGuessed: Boolean)

    /**
     * RUNNER-ENDPOINT-1: the endpoint comes from what the owner gave, in order: the flags, the `docker run` env
     * (`INFANTRY_RUNNER_HOST`, `INFANTRY_RUNNER_PUBLIC_PORT`), `runners.advertiseHosts`, and only then this machine's own addresses
     * (inside a container that is the bridge address, which the PC cannot reach). The CLI exec, the start banner and the
     * rotation banner all read it here, so they never disagree.
     */
    private fun bearerView(store: RunnerLinkStore, value: RunnerBearer.Value, hosts: String?, advertised: Int?): BearerView {
        val values = settings()
        val plain = values.allowPlainTailnet
        val fingerprint = if (plain) null else transport()?.fingerprint(tls(store))
        val given = hosts?.takeIf { it.isNotBlank() } ?: env(ENV_HOST)?.takeIf { it.isNotBlank() }
        val candidates = RunnerPairLink.candidates(listOfNotNull(given), values.advertiseHosts, limit(LimitRegistry.RUNNERS_ADVERTISE_HOSTS_MAX).toInt())
        val endpointHost = candidates.firstOrNull() ?: UNKNOWN_HOST
        val port = advertised ?: runCatching { advertisedPort(env(ENV_PUBLIC_PORT)) }.getOrNull() ?: serving?.port ?: linkPort()
        return BearerView(
            "${if (plain) "ws" else "wss"}://$endpointHost:$port",
            RunnerBearer.Token(value.name, fingerprint, value.secret).text(),
            given == null && values.advertiseHosts.isEmpty(),
        )
    }

    /**
     * RUNNER-BEARER-STALE-1: prints the endpoint, the LIVE bearer and the current 'last paired with' to the runner's console, the
     * same block the image prints at start, so the newest block in `docker logs` is always the one to paste. Never throws.
     */
    private fun announceBearer(why: String, hosts: String? = null, advertised: Int? = null) {
        runCatching {
            val value = bearer.read() ?: return
            val store = RunnerLinkStore.open(stateDir)
            val view = bearerView(store, value, hosts, advertised)
            val lines = buildList {
                add("==== INFANTRY RUNNER ($why): paste these two lines into the app (Settings > Runners > Add runner); earlier blocks are stale ====")
                add("endpoint: ${view.endpoint}")
                add("bearer:   ${view.bearer}")
                store.orchestrator()?.name?.let { add("last paired with orchestrator $it; pasting this bearer in any app pairs it there and replaces that link") }
                add("==== END INFANTRY RUNNER ====")
            }
            lines.forEach(announce)
        }.onFailure { log("[infantry] runner link: could not print the runner bearer: ${it.message}") }
    }

    /**
     * RUNNER-PAIR-1 (step 2 of the owner's 2 steps, orchestrator side): pairs with the runner at [endpointText] using the [bearerText]
     * it printed. The bearer carries the runner's name and certificate pin, so the TLS pin is checked before its secret is sent, the
     * same as a pairing link ([RunnerPeers.addLink]). [name] overrides the runner's own name (optional; the app does not ask).
     */
    private fun addByBearer(bearerText: String, endpointText: String, name: String?, orchestratorName: String): JsonObject {
        val token = when (val p = RunnerBearer.Token.parse(bearerText)) {
            is RunnerBearer.Token.Parsed.Ok -> p.token
            is RunnerBearer.Token.Parsed.Bad -> throw IllegalArgumentException(p.reason)
        }
        val endpoint = RunnerBearer.Endpoint.parse(endpointText, linkPort())
        val host = endpoint.host ?: throw IllegalArgumentException(endpoint.reason)
        val pairLink = RunnerPairLink(token.name, listOf(host), endpoint.port, token.secret, token.fingerprint, token.plain)
        val store = RunnerLinkStore.open(stateDir)
        val chosen = name?.takeIf { it.isNotBlank() } ?: token.name
        val hint = ". Check: the runner is running (a stopped container shows in `docker ps -a`: `docker start infantry-runner`; run it with `--restart unless-stopped` so a reboot does not stop it), its link port is published (`-p ${endpoint.port}:${linkPort()}` on `docker run`), " +
            "and $host:${endpoint.port} is reachable from this machine (a firewall, a cloud security group or a tailnet rule). " +
            "A container on THIS machine is reached as localhost:<published port>; host.docker.internal resolves only inside a container."
        return added(peers(store).addLink(pairLink, chosen, orchestratorName, settings().allowPlainTailnet, unreachableHint = hint, replaceSameRunner = true))
    }

    /**
     * `paired` (with the orchestrator), `waiting` (the code is live, or its PAIR is being answered right now) or `expired`; a
     * finished pairing's listener is closed. RUNNER-GRANT-AT-PAIR-1: an in-flight PAIR reads as `waiting`, never as `expired`,
     * because the code is spent before the grants are written and the answer is built; the console polls this every 500 ms.
     */
    private fun pairStatus(): JsonObject {
        val paired = if (RunnerLinkStore.exists(stateDir)) RunnerLinkStore.open(stateDir).orchestrator() else null
        val state = pairing
        val live = state?.codes?.liveName(clock()) != null
        val answering = state?.answering == true
        if (!answering && (paired != null || !live)) {
            closePairing()
            // RUNNER-LINK-PORT-1: paired: the paired listener takes the port over now, not on the next tick.
            if (paired != null && !closed) settle()
        }
        return when {
            // RUNNER-PAIR-1: while the PAIR is still being answered the store already says paired, but the paired listener is not
            // settled yet: "paired" now made `runner pair` exit and nothing listened until the next tick (up to linkCheckSeconds).
            paired != null && !answering -> ok("state" to "paired", "orchestratorName" to paired.name, "orchestratorId" to paired.id)
            live || answering -> ok("state" to "waiting")
            else -> ok("state" to "expired")
        }
    }

    /** RUNNER-POOL-7: how long one forward pull waits on the runner: `limits.runners.forwardWaitSec`, kept below the link call timeout. */
    fun forwardWaitMs(): Long =
        minOf(limit(LimitRegistry.RUNNERS_FORWARD_WAIT_SEC), limit(LimitRegistry.RUNNERS_LINK_CALL_SECONDS) / 2).coerceAtLeast(1) * MS_PER_SECOND

    /** RUNNER-UNIFY-3: how long one frame pull is held on this runner: `limits.runners.pushWaitSec`, kept below the link call timeout. */
    fun pushWaitMs(): Long =
        minOf(limit(LimitRegistry.RUNNERS_PUSH_WAIT_SEC), limit(LimitRegistry.RUNNERS_LINK_CALL_SECONDS) / 2).coerceAtLeast(1) * MS_PER_SECOND

    private fun tls(store: RunnerLinkStore) = LinkTlsMaterial(dir.also { it.mkdirs() }, store.tlsPassword())
    private fun linkPort() = limit(LimitRegistry.RUNNERS_LINK_PORT).toInt()
    private fun callTimeoutMs() = (limit(LimitRegistry.RUNNERS_LINK_CALL_SECONDS) * MS_PER_SECOND).toInt()

    private fun closePairing() {
        pairing?.let { p -> p.serving?.let { runCatching { it.close() } } }
        pairing = null
    }

    /**
     * RUNNER-GRANT-AT-PAIR-1: [handler] with the pairing's "answering" flag around a PAIR, so `pair_status` / [tick] never close
     * the listener under an answer that is still being built (a grant is written to the runner's settings before the answer).
     */
    private fun pairingHandler(server: RunnerLinkServer, p: Pairing): LinkHandler {
        val inner = handler(server)
        return object : LinkHandler {
            override fun handle(type: String, data: String, orchestratorId: String?, credential: String?, from: String?): LinkAnswer {
                if (type != F.PAIR) {
                    // RUNNER-CHECK-STALE-1: the pairing listener keeps the port until the next tick; once paired, a frame (a check
                    // right after `runner add`) goes to the paired server (live settings, the local runner), never to this one's
                    // `runner = { null }` and its settings snapshot.
                    val store = RunnerLinkStore.open(stateDir)
                    if (store.orchestrator() != null) return handler(pairedServer(store)).handle(type, data, orchestratorId, credential, from)
                    return inner.handle(type, data, orchestratorId, credential, from)
                }
                p.answering = true
                try {
                    return inner.handle(type, data, orchestratorId, credential, from)
                } finally {
                    p.answering = false
                    // RUNNER-LINK-PORT-2: hand the port to the paired listener now, not when the CLI polls or the next tick fires.
                    kotlin.concurrent.thread(name = "infantry-runner-link-handover", isDaemon = true) { handover() }
                }
            }

            override fun malformed(): LinkAnswer = inner.malformed()
        }
    }

    /** RUNNER-LINK-PORT-2: after a PAIR is answered, close the finished pairing and open the paired listener at once. */
    @Synchronized
    private fun handover() {
        if (closed) return
        val p = pairing ?: return
        if (p.answering) return
        if (!RunnerLinkStore.exists(stateDir) || RunnerLinkStore.open(stateDir).orchestrator() == null) return
        closePairing()
        settle()
    }

    private fun closeServing() {
        serving?.let { runCatching { it.close() } }
        serving = null
    }

    @Synchronized
    override fun close() {
        closed = true
        pump?.close()
        closePairing()
        closeServing()
    }

    companion object {
        const val ANY_HOST = "0.0.0.0"
        private const val SERVE_ATTEMPTS = 5
        /** RUNNER-PAIR-1: the endpoint host printed when no address of this runner is known (set INFANTRY_RUNNER_HOST / --host). */
        const val UNKNOWN_HOST = "<this-server-address>"
        /** RUNNER-ENDPOINT-1: the address and port the PC dials this runner on, given on `docker run -e` (see docker/entrypoint.sh). */
        const val ENV_HOST = "INFANTRY_RUNNER_HOST"
        const val ENV_PUBLIC_PORT = "INFANTRY_RUNNER_PUBLIC_PORT"
        private const val LAST_PORT = 65535
        /** RUNNER-UP-1: the default [mode] when the daemon does not pass one (a bare `both` daemon pairs fine). */
        const val BOTH_MODE = "both"
        /** RUNNER-POOL-6a: the owner frame `infantry runner pair|add|rotate|detach <name>` send ([FrameGate.OWNER_ONLY]). */
        const val ADMIN = com.superiorsoftllc.infantry.policy.ActionCatalog.RUNNER_ADMIN
        /**
         * RUNNER-CARD-STALE-1: the push frame the daemon sends every client when the runner list may read differently: a heartbeat
         * changed a runner's state (`up` / `degraded` / `down`), or an [ADMIN] op added, removed, paused or resumed one. The data is
         * `{}` (no runner names: a guest connection receives it too); a client re-lists with an [ADMIN] `list` of its own.
         */
        const val STATE_FRAME = "runners_changed"
        /** RUNNER-CARD-STALE-1: the [ADMIN] ops whose success changes what `list` answers, so a [STATE_FRAME] follows them. */
        val LIST_CHANGING_OPS = setOf("add", "connect", "detach", "pause", "resume")
        const val NO_TRANSPORT = "the runner link needs the Infantry_RemoteRunner plugin (no runner link transport is loaded)"
        private val NEEDS_TRANSPORT = setOf("pair", "add", "connect", "rotate", "detach", "test", "bearer")
        private const val MS_PER_SECOND = 1000L
        private const val MS_PER_MINUTE = 60_000L
        private const val SHOWN_OP_SIZE = 32

        /**
         * RUNNER-TEST-1: the one-line turn a test sends. A harness that answers anything proves it ran; the word makes the expected
         * answer obvious in the reply the owner reads.
         */
        const val TEST_PROMPT = "Reply with the single word: ready"

        /** RUNNER-TEST-1: the harness a test picks first when the runner lists it: it spends nothing and answers at once. */
        private const val TEST_HARNESS = "echo"

        /** RUNNER-TEST-1: why a test session was stopped, so the runner's session history says who ended it if the removal is late. */
        private const val TEST_STOP_REASON = "runner test finished"

        /** RUNNER-TEST-1: what the answer says when the test session was stopped but not removed on the runner. */
        const val LEFT_BEHIND = "the test session was stopped but not removed on the runner (it may still show there until it ends)"
        private const val TURN_LINE = "[turn]"
        private const val ERROR_LINE = "error:"
        private const val FAILED_TURN_LINE = "[infantry] turn failed"
        /** RUNNER-CLAUDE-PROOF-1: the session's own `[infantry] * session started (...)` note is bookkeeping, not an answer. */
        private const val SESSION_NOTE_LINE = "[infantry] *"
        private const val SYSTEM_EVENT_LINE = "{\"type\":\"system\""

        /** [LinkCall] over the loaded transport with the link call timeout and the plain-ws switch read at each call. */
        fun clientCall(limit: (LimitDef) -> Long, settings: () -> RunnerLinkSettings.Values, transport: () -> RunnerLinkTransport?) = LinkCall { url, fp, id, cred, type, data, timeoutSeconds ->
            val t = transport() ?: throw LinkFailure(NO_TRANSPORT)
            t.call(url, fp, settings().allowPlainTailnet, id, cred, type, data, timeoutSeconds)
                .let { RunnerLinkServer.Answer(it.type, it.data) }
        }

        /** [server] as the transport's handler. */
        fun handler(server: RunnerLinkServer): LinkHandler = object : LinkHandler {
            override fun handle(type: String, data: String, orchestratorId: String?, credential: String?, from: String?): LinkAnswer =
                server.handle(type, data, orchestratorId, credential, from).let { LinkAnswer(it.type, it.data) }

            override fun malformed(): LinkAnswer = LinkAnswer(F.ERROR, "malformed frame")
        }

        private fun ok(vararg fields: Pair<String, String?>): JsonObject =
            JsonObject(mapOf("ok" to JsonPrimitive(true)) + fields.associate { (k, v) -> k to (v?.let(::JsonPrimitive) ?: JsonNull) })

        private fun failed(message: String?, presented: String?): JsonObject = JsonObject(
            mapOf("ok" to JsonPrimitive(false), "error" to JsonPrimitive(message ?: "failed"), "presentedFingerprint" to (presented?.let(::JsonPrimitive) ?: JsonNull)),
        )

        /** A string field of an admin answer, or null. */
        fun field(answer: JsonObject, key: String): String? = (answer[key] as? JsonPrimitive)?.takeUnless { it is JsonNull }?.contentOrNull
    }
}
