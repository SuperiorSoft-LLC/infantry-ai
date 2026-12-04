// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
package com.superiorsoftllc.infantry.keystore

import com.superiorsoftllc.infantry.session.InfantryEnv

import com.superiorsoftllc.infantry.protocol.Envelope
import kotlinx.serialization.SerializationException
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

/** A secret the app knows how to use. [envAlias] is the older environment variable that still overrides it. */
class KnownSecret(
    val name: String, val label: String, val envAlias: String? = null, val help: String = "",
    /** CLAUDE-AUTH-CHOICE-1: the sign-in ways the owning harness offers, and the chosen one now ("" = none chosen). */
    val authModes: List<String> = emptyList(), val authMode: () -> String = { "" },
    /** CLAUDE-AUTH-CHOICE-2: what the owner runs in a terminal to sign in; the last probe ("true"/"false"/"unknown") and its time. */
    val loginCommand: String = "", val signedIn: () -> String = { "unknown" }, val lastProbe: () -> Long = { 0L },
    /** SECRET-REF-1: the shared secret this harness key reads from ("" = none). A name, never a value. */
    val usesSecret: () -> String = { "" },
    /** RUNNER-CRED-1: the auth mode this credential serves ("" = an API key; subscription-login = a token for runners). */
    val forMode: String = "",
    /** ONBOARD-1: the harness declares an in-app sign-in; and that sign-in's state now. */
    val canLogin: Boolean = false, val login: () -> com.superiorsoftllc.infantry.harness.credential.HarnessLoginState = { com.superiorsoftllc.infantry.harness.credential.HarnessLoginState.NONE },
)

@Serializable
class SecretSet(val name: String, val value: String) {
    // A secret must never reach a log line through a data-class dump.
    override fun toString(): String = "SecretSet(name=$name)"
}

/** [project] (SECRETS-2b, 1.152.0): the scope of a user-secret frame; null = the app scope. Ignored by the built-in frames. */
@Serializable
class SecretName(val name: String, val project: String? = null)

/** SECRETS-2 (1.135.0) `secret_field_set`: one field of a user secret. The value goes in once and never comes back. */
@Serializable
class SecretFieldSet(val name: String, val field: String, val value: String, val project: String? = null) {
    override fun toString(): String = "SecretFieldSet(name=$name, field=$field, project=$project)"
}

@Serializable
class SecretFieldName(val name: String, val field: String, val project: String? = null)

/** SECRETS-2b (1.152.0) `secret_move`: secret [name] from scope [from] to scope [to] (null = the app scope). No value travels. */
@Serializable
class SecretMove(val name: String, val from: String? = null, val to: String? = null)

/** PLUGIN-ENDPOINTS-2 (1.138.0) `plugin_secret_get`: one field of the secret `plugin.<module>`. */
@Serializable
class PluginSecretGet(val module: String, val field: String)

/** The direct answer to [PluginSecretGet]; [value] null = not set. Never pushed, never logged. */
@Serializable
class PluginSecret(val module: String, val field: String, val value: String?) {
    override fun toString(): String = "PluginSecret(module=$module, field=$field)"
}

@Serializable
class SecretRow(
    val name: String, val label: String, val set: Boolean, val tail: String, val importable: Boolean, val overriddenByEnv: Boolean, val help: String = "",
    /** CLAUDE-AUTH-CHOICE-1: the harness's sign-in ways (api-key, subscription-login) and the chosen one; empty = no choice. */
    val authModes: List<String> = emptyList(), val authMode: String = "",
    /** CLAUDE-AUTH-CHOICE-2: terminal command that signs in, and the last probe: signedIn is true, false or unknown; lastProbe epoch millis (0 = never). */
    val loginCommand: String = "", val signedIn: String = "unknown", val lastProbe: Long = 0L,
    /** SECRET-REF-1: the shared secret name this harness key reads from; "" = it holds its own value. */
    val usesSecret: String = "",
    /** RUNNER-CRED-1 / ONBOARD-1: the auth mode this credential serves; "" = an API key. A first-run screen lists only "". */
    val forMode: String = "",
    /** ONBOARD-1: an in-app sign-in exists (`secret_login`), its state (""/running/done/failed), the sign-in page and a plain line. */
    val canLogin: Boolean = false, val loginState: String = "", val loginUrl: String = "", val loginMessage: String = "",
)

/** ONBOARD-1 `secret_login`: [action] start | input | cancel the in-app sign-in of the harness whose key is [name]. [text] is never logged. */
@Serializable
class SecretLogin(val name: String, val action: String, val text: String = "") {
    override fun toString(): String = "SecretLogin(name=$name, action=$action)"
}

/** SECRETS-2: one field of a user secret: its name and a masked tail. */
@Serializable
class SecretFieldRow(val name: String, val tail: String)

/** SECRETS-2: one user secret (a name that is not a [KnownSecret]) and its fields. SECRETS-2b: [project] its scope (null = the app's). */
@OptIn(kotlinx.serialization.ExperimentalSerializationApi::class)
@Serializable
class SecretEntryRow(
    val name: String,
    val fields: List<SecretFieldRow>,
    /** SECRETS-2b: the owning project; null (the app scope) is left off the wire, so an app entry reads as before. */
    @kotlinx.serialization.EncodeDefault(kotlinx.serialization.EncodeDefault.Mode.NEVER) val project: String? = null,
)

/**
 * [secrets]: the built-in single-value secrets. 1.135.0 (SECRETS-2): [entries] the user's key/value secrets, and [locked]
 * (a restricted policy is active: nothing can be changed and no run gets a secret).
 */
@Serializable
class SecretState(
    val protection: String,
    val secrets: List<SecretRow>,
    val entries: List<SecretEntryRow> = emptyList(),
    val locked: Boolean = false,
)

/**
 * SECRETS-1 (contract 1.102.0): `secret_set` / `secret_clear` / `secret_import` / `secret_status`, each answered by one
 * `secret_state` and pushed to every client after a change. No frame carries a value back. A refusal never echoes the frame's data.
 * SECRETS-2 (1.135.0): `secret_field_set` / `secret_field_delete` / `secret_delete` edit the user's key/value secrets (any
 * valid name but a built-in's). Under a restricted policy every change is refused.
 */
class KeystoreHandler(
    private val keystore: Keystore,
    knownBase: List<KnownSecret> = DEFAULT,
    /** FIRST-RUN-KEYS-1: secrets that appear and vanish at run time (the harness API keys), read per call. */
    private val extraKnown: () -> List<KnownSecret> = { emptyList() },
    private val env: (String) -> String? = InfantryEnv::get,
    private val push: (Envelope) -> Unit = {},
    private val json: Json = Json { ignoreUnknownKeys = false; encodeDefaults = true },
    private val restricted: () -> Boolean = { false },
    /** CLAUDE-AUTH-CHOICE-2: re-probes the sign-in of the harness whose key secret is named. */
    private val authCheck: (String) -> Unit = {},
    /** ONBOARD-1: start / input / cancel the in-app sign-in of the harness whose key secret is named (secret name, action, text). */
    private val login: (String, String, String) -> Unit = { _, _, _ -> throw IllegalArgumentException("no in-app sign-in here") },
    /** VAULT-REVEAL-1: reveal / copy / backup behind the OS user check; the daemon answers its frames off the request loop. */
    val vault: SecretVault? = null,
) {
    private val base = knownBase
    private val known: List<KnownSecret> get() = base + extraKnown()

    fun answer(envelope: Envelope): Envelope? {
        val reply = when (envelope.type) {
            // CLAUDE-AUTH-CHOICE-2: a status request that names a harness key (SecretName data) re-probes that harness first (the Check button).
            Envelope.SECRET_STATUS -> request(envelope.type) { if (envelope.data.isNotBlank() && envelope.data != "{}") authCheck(known(name(envelope)).name) }
            Envelope.SECRET_SET -> change(envelope.type) {
                val req = json.decodeFromString(SecretSet.serializer(), envelope.data)
                keystore.set(known(req.name).name, req.value)
            }
            Envelope.SECRET_CLEAR -> change(envelope.type) { keystore.clear(known(name(envelope)).name) }
            Envelope.SECRET_IMPORT -> change(envelope.type) {
                val secret = known(name(envelope))
                val value = secret.envAlias?.let(env)?.takeIf { it.isNotBlank() }
                    ?: throw IllegalArgumentException("nothing to import for '${secret.name}'")
                keystore.set(secret.name, value)
            }
            Envelope.SECRET_FIELD_SET -> change(envelope.type) {
                val req = json.decodeFromString(SecretFieldSet.serializer(), envelope.data)
                keystore.setField(user(req.name), req.field, req.value, scope(req.project))
            }
            Envelope.SECRET_FIELD_DELETE -> change(envelope.type) {
                val req = json.decodeFromString(SecretFieldName.serializer(), envelope.data)
                if (!keystore.deleteField(user(req.name), req.field, scope(req.project))) throw IllegalArgumentException("no such field")
            }
            Envelope.SECRET_DELETE -> change(envelope.type) {
                val req = json.decodeFromString(SecretName.serializer(), envelope.data)
                if (!keystore.clear(user(req.name), scope(req.project))) throw IllegalArgumentException("no such secret")
            }
            Envelope.SECRET_MOVE -> change(envelope.type) {
                val req = json.decodeFromString(SecretMove.serializer(), envelope.data)
                keystore.move(user(req.name), scope(req.from), scope(req.to))
            }
            Envelope.SECRET_LOGIN -> change(envelope.type) {
                val req = json.decodeFromString(SecretLogin.serializer(), envelope.data)
                val secret = known(req.name)
                require(secret.canLogin) { "${secret.label} has no in-app sign-in" }
                require(req.action in LOGIN_ACTIONS) { "action must be one of ${LOGIN_ACTIONS.joinToString()}" }
                login(secret.name, req.action, req.text)
            }
            Envelope.PLUGIN_SECRET_GET -> return pluginSecret(envelope)
            else -> return null
        }
        if (reply.type == Envelope.SECRET_STATE && envelope.type != Envelope.SECRET_STATUS) push(reply)
        return reply
    }

    /** ONBOARD-1: pushes the current rows to every client (a state change no frame asked for: an in-app sign-in moved on). */
    fun pushState() {
        runCatching { push(Envelope(Envelope.SECRET_STATE, json.encodeToString(SecretState.serializer(), state()))) }
    }

    fun state(): SecretState {
        val infos = keystore.status(known.map { it.name }).associateBy { it.name }
        val builtIn = known.map { it.name }.toSet()
        return SecretState(
            keystore.protection().wire,
            known.map { k ->
                val info = infos.getValue(k.name)
                val aliasSet = k.envAlias?.let(env)?.isNotBlank() == true
                SecretRow(k.name, k.label, info.set, info.tail, importable = aliasSet && !info.set, overriddenByEnv = aliasSet && info.set, help = k.help, authModes = k.authModes, authMode = k.authMode(), loginCommand = k.loginCommand, signedIn = k.signedIn(), lastProbe = k.lastProbe(), usesSecret = k.usesSecret(), forMode = k.forMode, canLogin = k.canLogin,
                    loginState = k.login().state, loginUrl = k.login().url, loginMessage = k.login().message)
            },
            keystore.names().filter { it !in builtIn }.map { name ->
                SecretEntryRow(name, keystore.describe(name).map { SecretFieldRow(it.name, it.tail) })
            } + keystore.projects().flatMap { project ->
                // SECRETS-2b: each project's own secrets, after the app's; a client shows them in that project's configuration.
                keystore.names(project).map { name ->
                    SecretEntryRow(name, keystore.describe(name, project).map { SecretFieldRow(it.name, it.tail) }, project)
                }
            },
            locked = restricted(),
        )
    }

    /**
     * PLUGIN-ENDPOINTS-2 (D3): the value of one field of `plugin.<module>`, for the desktop host's EndpointAccess of that module.
     * FrameGate already holds it to the owner connection and refuses it under a restricted policy; refused here too under the lock.
     */
    private fun pluginSecret(envelope: Envelope): Envelope {
        val frame = envelope.type
        if (restricted()) return Envelope(Envelope.ERROR, "$frame refused: secrets are locked under a restricted policy")
        return try {
            val req = json.decodeFromString(PluginSecretGet.serializer(), envelope.data)
            Keystore.checkField(req.field)
            require(!req.field.uppercase().startsWith("INFANTRY_")) { "INFANTRY_* fields are never handed to a plugin" }
            val name = pluginSecretName(req.module)
            Keystore.checkName(name)
            val value = keystore.field(name, req.field)
            Envelope(Envelope.PLUGIN_SECRET, json.encodeToString(PluginSecret.serializer(), PluginSecret(req.module, req.field, value)))
        } catch (e: SerializationException) {
            Envelope(Envelope.ERROR, "$frame refused: malformed request")
        } catch (e: IllegalArgumentException) {
            Envelope(Envelope.ERROR, "$frame refused: ${e.message ?: "invalid request"}")
        } catch (e: Exception) {
            Envelope(Envelope.ERROR, "$frame failed: ${e::class.simpleName}")
        }
    }

    private fun name(envelope: Envelope) = json.decodeFromString(SecretName.serializer(), envelope.data).name

    /** A frame's scope: null / blank = the app scope, else a valid project id. */
    private fun scope(project: String?): String? = project?.trim()?.takeIf { it.isNotEmpty() }?.also(Keystore::checkProject)

    private fun known(name: String): KnownSecret = known.firstOrNull { it.name == name } ?: throw IllegalArgumentException("unknown secret '${name.take(64)}'")

    /** A user secret's name: valid, and not a built-in's (those keep their single value and their own frames). */
    private fun user(name: String): String {
        Keystore.checkName(name)
        if (known.any { it.name == name }) throw IllegalArgumentException("'$name' is a built-in secret")
        return name
    }

    private inline fun change(frame: String, block: () -> Unit): Envelope =
        if (restricted()) Envelope(Envelope.ERROR, "$frame refused: secrets are locked under a restricted policy") else request(frame, block)

    private inline fun request(frame: String, block: () -> Unit): Envelope = try {
        block()
        Envelope(Envelope.SECRET_STATE, json.encodeToString(SecretState.serializer(), state()))
    } catch (e: SerializationException) {
        // A decode message quotes the input (and so the value): say only that the frame is malformed.
        Envelope(Envelope.ERROR, "$frame refused: malformed request")
    } catch (e: IllegalArgumentException) {
        Envelope(Envelope.ERROR, "$frame refused: ${e.message ?: "invalid request"}")
    } catch (e: Exception) {
        Envelope(Envelope.ERROR, "$frame failed: ${e::class.simpleName}")
    }

    companion object {
        /** PLUGIN-ENDPOINTS-2: the keystore name holding a module's endpoint credentials (names are lowercase). */
        fun pluginSecretName(module: String): String = "plugin." + module.lowercase()

        val DEFAULT = listOf(KnownSecret(Keystore.UPDATE_TOKEN, "Update token", "INFANTRY_UPDATE_TOKEN"))

        /** ONBOARD-1: the `secret_login` actions. */
        val LOGIN_ACTIONS = listOf("start", "input", "cancel")

        /**
         * COLD-AGENT-1: whether a run or a render may use secret [name]: never a built-in ([known]) nor a harness key. The one rule
         * the name listing (`infantry_run_secrets`) and the resolvers below share, so a listed name always renders.
         */
        fun isRunSecret(name: String, known: List<KnownSecret> = DEFAULT): Boolean = known.none { it.name == name } && !name.startsWith("harness.")

        /**
         * SEC-FIX-1 H1(b): the secrets a saved command may hand its run: the user's key/value secrets through [fields], never a
         * built-in ([known]: the update token, the daemon's own credentials). A built-in name is refused with a reason.
         */
        fun runSecrets(fields: (String) -> Map<String, String>?, known: List<KnownSecret> = DEFAULT): (String) -> Map<String, String>? = { name ->
            require(isRunSecret(name, known)) { "secret '$name' is built in (a harness key or the update token) and never goes to a run or a render" }
            fields(name)
        }

        /**
         * SECRETS-2b: [runSecrets] for a run of a project: the project's own secret first, then the app's ([Keystore.resolve]).
         * A built-in is refused whatever the scope.
         */
        fun projectRunSecrets(keystore: Keystore, known: List<KnownSecret> = DEFAULT): (String, String?) -> Map<String, String>? = { name, project ->
            require(isRunSecret(name, known)) { "secret '$name' is built in (a harness key or the update token) and never goes to a run or a render" }
            keystore.resolve(name, project)
        }
    }
}
