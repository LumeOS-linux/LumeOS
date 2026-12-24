package com.lume.connect.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RadioTurnTest {
    private var now = 0L
    private val turn = RadioTurn { now }

    @Test
    fun aComputerThatIsNotNearIsCalledEverMoreSeldom() {
        assertTrue(turn.mayDial())
        for (wait in listOf(30_000L, 120_000L, 600_000L, 1_800_000L, 1_800_000L)) {
            turn.failed()
            now += wait - 1
            assertFalse("$wait", turn.mayDial())
            now++
            assertTrue("$wait", turn.mayDial())
        }
        turn.failed()
        turn.reset()
        assertTrue(turn.mayDial())
    }

    @Test
    fun theLinkOurOwnCallMadeIsNoNews() {
        turn.failed()
        now += 2_000
        assertFalse(turn.near())
        assertFalse(turn.mayDial())
        now += 40_000
        turn.failed()
        now += 60_000
        assertTrue(turn.near())
        assertTrue(turn.mayDial())
    }

    @Test
    fun onlyWholeBluetoothAddressesAreTaken() {
        val h = UniversalHosts.parse(
            """{"host_ips":[],"port":4786,"protocol":2,"bluetooth":["74:97:79:0a:1b:2c","evil","74:97:79:0A:1B","74:97:79:0A:1B:2C"]}""",
        )!!
        assertEquals(listOf("74:97:79:0A:1B:2C"), h.radio)
        assertTrue(UniversalHosts.parse("""{"host_ips":[],"port":4786,"protocol":2}""")!!.radio.isEmpty())
    }
}
