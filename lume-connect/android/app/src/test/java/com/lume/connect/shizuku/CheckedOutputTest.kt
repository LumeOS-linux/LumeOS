package com.lume.connect.shizuku

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class CheckedOutputTest {
    private fun fails(out: String) = assertThrows(IllegalStateException::class.java) { ShizukuManager.checkedOutput(out) }

    @Test fun `an error the service says in the text is a failure`() {
        for (out in listOf("EXIT=1", "EXIT=1\n", "EXIT=127\nsh: foo: not found", "ERROR: broken pipe")) fails(out)
    }

    @Test fun `any other output is handed on as it is`() {
        for (out in listOf("", "1", "EXIT=", "EXIT=1x", "x\nEXIT=1", "no ERROR: here")) {
            assertEquals(out, ShizukuManager.checkedOutput(out))
        }
    }
}
