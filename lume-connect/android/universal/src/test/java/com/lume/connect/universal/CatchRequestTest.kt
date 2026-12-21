package com.lume.connect.universal

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class CatchRequestTest {
    private val token = "0123456789abcdef0123456789abcdef"

    @Test
    fun whatTheDaemonSendsIsTaken() {
        assertEquals(CatchRequest(38123, token, "top"), CatchRequest.parse(38123, token, "top"))
        assertEquals("bottom", CatchRequest.parse(1, token, "bottom")!!.edge)
        // No edge, or one it never sends: the left one, as before.
        assertEquals("left", CatchRequest.parse(9, token, null)!!.edge)
        assertEquals("left", CatchRequest.parse(9, token, "middle")!!.edge)
    }

    @Test
    fun anythingElseGetsNoCatcherAndNoAnswer() {
        assertNull(CatchRequest.parse(0, token, "top"))
        assertNull(CatchRequest.parse(70000, token, "top"))
        assertNull(CatchRequest.parse(38123, null, "top"))
        assertNull(CatchRequest.parse(38123, "", "top"))
        assertNull(CatchRequest.parse(38123, "t1", "top"))
        assertNull(CatchRequest.parse(38123, token.uppercase(), "top"))
        assertNull(CatchRequest.parse(38123, "$token'", "top"))
    }
}
