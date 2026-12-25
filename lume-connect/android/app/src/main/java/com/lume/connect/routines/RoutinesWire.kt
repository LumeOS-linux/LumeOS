package com.lume.connect.routines

import com.lume.routines.automation.Routine
import com.lume.routines.automation.RoutinesBoard
import com.lume.routines.automation.Unavailable
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import org.json.JSONArray
import org.json.JSONObject

/**
 * The routines as the computer sees them (the contract's version [V]): told on the open bus, which
 * only shows them, and read or changed only by what came sealed ([answer]).
 */
class RoutinesWire(
    private val board: RoutinesBoard,
    /** When this process began: what it says is newer than what another one said. */
    private val epoch: Long,
    /** Whether this device has the pair's key: without it nothing sealed comes, and the computer is told why. */
    private val hasKey: () -> Boolean,
    /** Asks the shell whether it answers, for the board to know. */
    private val refresh: suspend () -> Unit,
) {
    private var seq = 0L

    /** How they are now. Numbered as it is read: of two, the later number has the later state. */
    @Synchronized
    fun body(): JSONObject {
        val now = board.now()
        val keyed = hasKey()
        val why = if (keyed) now.why?.id else NO_KEY
        val routines = JSONArray()
        for (r in now.routines) {
            routines.put(
                JSONObject().put("id", r.routine.id).put("enabled", r.enabled).put("active", keyed && r.active)
                    .put("waiting", JSONArray(if (keyed) r.waiting.map { it.id }.sorted() else emptyList<String>()))
            )
        }
        return JSONObject().put("v", V).put("epoch", epoch).put("seq", ++seq)
            .put("available", why == null).put("why", why ?: JSONObject.NULL)
            .put("routines", routines)
    }

    /** To what the paired computer [asked]; null: it is not about the routines. */
    suspend fun answer(asked: JSONObject): JSONObject? {
        val type = asked.optString("type")
        if (type != READ && type != SET) return null
        if (asked.opt("v") != V) return failed("unknown_type")
        refresh()
        if (type == SET) {
            val routine = Routine.of(asked.optString("id")) ?: return failed("unknown_routine")
            val on = asked.opt("on") as? Boolean ?: return failed("unknown_type")
            // Nothing is kept of what is answered with an error.
            when (board.now().why ?: board.set(routine, on)) {
                null -> Unit
                Unavailable.NOT_OURS -> return failed("not_ours")
                Unavailable.NO_SHIZUKU -> return failed("unavailable")
            }
        }
        return body().put("ok", true)
    }

    /** Says [body] to each of [computers], when one comes and at each of [changes]. */
    suspend fun publish(changes: Flow<*>, computers: Flow<Set<String>>, send: (to: String, JSONObject) -> Unit) {
        combine(changes, computers.distinctUntilChanged()) { _, to -> to }.collect { to ->
            if (to.isEmpty()) return@collect
            val body = body()
            to.forEach { send(it, body) }
        }
    }

    companion object {
        const val V = 1
        const val TOPIC = "routines"
        private const val NO_KEY = "no_pair_key"
        private const val READ = "routines"
        private const val SET = "routine_set"

        private fun failed(why: String) = JSONObject().put("ok", false).put("error", why)
    }
}
