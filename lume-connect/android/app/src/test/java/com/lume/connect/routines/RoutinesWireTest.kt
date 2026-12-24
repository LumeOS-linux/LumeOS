package com.lume.connect.routines

import android.content.SharedPreferences
import com.lume.routines.automation.Holder
import com.lume.routines.automation.RoutinesBoard
import com.lume.routines.automation.RoutinesMoment
import com.lume.routines.automation.RoutinesStore
import com.lume.routines.migration.HandoverState
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.lang.reflect.Proxy

/** Booleans in memory; what else is asked for is as if never written. */
private fun prefs(): SharedPreferences {
    val map = HashMap<String, Any?>()
    lateinit var editor: SharedPreferences.Editor
    editor = Proxy.newProxyInstance(SharedPreferences::class.java.classLoader, arrayOf(SharedPreferences.Editor::class.java)) { _, m, a ->
        when (m.name) {
            "commit" -> true
            "apply" -> null
            else -> editor.also { map[a[0] as String] = a[1] }
        }
    } as SharedPreferences.Editor
    return Proxy.newProxyInstance(SharedPreferences::class.java.classLoader, arrayOf(SharedPreferences::class.java)) { _, m, a ->
        when (m.name) {
            "edit" -> editor
            "contains" -> a[0] in map
            else -> map[a[0] as String] ?: a[1]
        }
    } as SharedPreferences
}

class RoutinesWireTest {
    private val store = RoutinesStore(prefs())
    private val moment = RoutinesMoment()
    private var handover = HandoverState.entries.first { it != HandoverState.WAITING }
    private var shell = true
    private var keyed = true
    private val wire = RoutinesWire(RoutinesBoard(store, moment) { handover }, 1798140000000, { keyed }) { moment.shell.value = shell }

    private fun ask(json: String) = runBlocking { wire.answer(JSONObject(json)) }
    private fun set(id: String, on: String = "true") = ask("""{"type":"routine_set","v":1,"id":"$id","on":$on}""")!!
    private fun JSONObject.routine(id: String) =
        getJSONArray("routines").let { all -> (0 until all.length()).map(all::getJSONObject).first { it.getString("id") == id } }

    @Test
    fun itSaysWhatTheContractDoes() {
        store.setAirplaneOnScreenOff(true)
        moment.screenOn.value = false
        moment.held.value = setOf(Holder.MIRROR)
        val said = ask("""{"type":"routines","v":1}""")!!
        assertEquals(setOf("v", "epoch", "seq", "available", "why", "routines", "ok"), said.keys().asSequence().toSet())
        assertTrue(said.getBoolean("ok") && said.getBoolean("available") && said.isNull("why"))
        assertEquals(1798140000000, said.getLong("epoch"))
        val airplane = said.routine("screen_off_airplane")
        assertEquals("[\"mirror\"]", airplane.getJSONArray("waiting").toString())
        assertTrue(airplane.getBoolean("enabled") && !airplane.getBoolean("active"))
        val ids = said.getJSONArray("routines").let { r -> (0 until r.length()).map { r.getJSONObject(it).getString("id") } }
        assertEquals(listOf("screen_off_airplane", "screen_off_power_save", "apps_faster", "theme_wallpaper"), ids)
        assertTrue(wire.body().getLong("seq") > said.getLong("seq"))
    }

    @Test
    fun aChangeIsAnsweredWithHowItIsAfterIt() {
        repeat(2) { assertTrue(set("apps_faster").routine("apps_faster").getBoolean("enabled")) }
        assertTrue(store.state.value.autoAnimationsInApp)
        assertFalse(set("apps_faster", "false").routine("apps_faster").getBoolean("enabled"))
    }

    @Test
    fun anErrorChangesNothing() {
        assertEquals("unknown_routine", set("r-00000000").getString("error"))
        assertEquals("unknown_type", set("apps_faster", "\"true\"").getString("error"))
        assertEquals("unknown_type", ask("""{"type":"routine_set","v":2,"id":"apps_faster","on":true}""")!!.getString("error"))
        shell = false
        assertEquals("unavailable", set("apps_faster").getString("error"))
        assertEquals("no_shizuku", ask("""{"type":"routines","v":1}""")!!.getString("why"))
        shell = true
        handover = HandoverState.WAITING
        val refused = set("apps_faster")
        assertEquals("not_ours", refused.getString("error"))
        assertFalse(refused.getBoolean("ok"))
        assertFalse(store.state.value.autoAnimationsInApp)
        assertNull("a command is for the shell", ask("""{"type":"exec","command":"id"}"""))
    }

    @Test
    fun withoutItsKeyItSaysThatBeforeAllElse() {
        store.setAirplaneOnScreenOff(true)
        moment.screenOn.value = false
        moment.held.value = setOf(Holder.MIRROR)
        moment.shell.value = false
        keyed = false
        val said = wire.body()
        assertEquals("no_pair_key", said.getString("why"))
        assertFalse(said.getBoolean("available"))
        val airplane = said.routine("screen_off_airplane")
        assertTrue(airplane.getBoolean("enabled") && airplane.getJSONArray("waiting").length() == 0)
    }

    @Test
    fun itIsToldWhenAComputerComesAndAtEachChange() = runBlocking {
        val computers = MutableStateFlow(emptySet<String>())
        val changes = MutableStateFlow(0)
        val told = ArrayList<Pair<String, Long>>()
        val job = launch(Dispatchers.Unconfined, CoroutineStart.UNDISPATCHED) {
            wire.publish(changes, computers) { to, body -> told += to to body.getLong("seq") }
        }
        changes.value = 1
        assertTrue("nobody to tell", told.isEmpty())
        computers.value = setOf("gr08")
        changes.value = 2
        computers.value = emptySet()
        computers.value = setOf("gr08")
        assertEquals(listOf("gr08" to 1L, "gr08" to 2L, "gr08" to 3L), told)
        job.cancel()
    }
}
