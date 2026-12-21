package com.lume.connect.sidecar

import org.junit.Assert.assertEquals
import org.junit.Test

/** The Android keyboard straight to the PC (F25f): what the input method does becomes text and backspaces. */
class ImeToPcTest {
    @Test
    fun text_composing_and_deletes_reach_the_pc() {
        val got = mutableListOf<String>()
        val ic = ImeText({ got += "text:$it" }, { got += "bs:$it" })
        ic.commit("ã")
        ic.compose("vo")
        ic.compose("você")
        ic.finish()
        ic.delete(2)
        ic.commit("")
        assertEquals(listOf("text:ã", "text:você", "bs:2"), got)
    }
}
