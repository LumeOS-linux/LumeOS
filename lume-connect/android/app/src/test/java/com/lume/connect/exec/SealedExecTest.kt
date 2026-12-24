package com.lume.connect.exec

import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.io.InputStream
import java.nio.channels.Channels
import java.nio.channels.Pipe

class SealedExecTest {
    /** The system's own, as on the device: Java's looks at which thread wrote last. */
    private fun pipe(command: String, ms: Long): InputStream {
        val p = Pipe.open()
        ShellPipe.start(command, ms, Channels.newOutputStream(p.sink()))
        return Channels.newInputStream(p.source())
    }

    private fun exec(command: String, ms: Long = 20_000, service: (String, Long) -> InputStream? = ::pipe) = runBlocking {
        SealedExec { service }.run(JSONObject().put("type", "exec").put("command", command).put("timeout_ms", ms))
    }

    @Test
    fun itSaysWhatTheCommandSaidAndHowItEnded() {
        val ok = exec("echo one; echo two >&2")
        assertEquals("one\ntwo", ok.getString("stdout"))
        assertTrue(ok.getBoolean("ok") && ok.getInt("exit_code") == 0)
        val bad = exec("echo no; exit 3")
        assertEquals("EXIT=3\nno", bad.getString("stdout"))
        assertTrue(!bad.getBoolean("ok") && bad.getInt("exit_code") == 3)
        assertEquals("", exec("true").getString("stdout"))
        assertEquals("ação €", exec("printf 'a\\303\\247\\303\\243o \\342\\202\\254'").getString("stdout"))
    }

    @Test
    fun theSameEveryTime() = repeat(200) {
        assertEquals("EXIT=3\nno", exec("echo no; exit 3").getString("stdout"))
    }

    @Test
    fun itsTimeEndsIt() {
        val t0 = System.nanoTime()
        val mark = File.createTempFile("lume", "mark").also { it.delete() }
        val r = exec("echo begun; sleep 3; touch ${mark.path}", 400)
        assertEquals("timed_out", r.getString("error"))
        // What is left behind holds the output, and is not waited for.
        assertEquals("timed_out", exec("sleep 30 & echo x", 400).getString("error"))
        assertTrue((System.nanoTime() - t0) / 1_000_000 < 3_000)
        Thread.sleep(3_200)
        assertFalse("no other step begins", mark.exists())
    }

    @Test
    fun aLongCommandGoesWholeAndALongAnswerIsNotCutInSilence() {
        val most = SealedRequests.MAX_TEXT
        val long = "x='" + "a".repeat(most - 20) + "'; echo \${#x}"
        assertTrue(long.toByteArray().size <= most)
        assertEquals("${most - 20}", exec(long).getString("stdout"))
        assertEquals("too_big", exec("$long      ").getString("error"))
        assertEquals(most, exec("head -c $most /dev/zero | tr '\\0' b").getString("stdout").length)
        assertEquals("too_big", exec("head -c ${most + 1} /dev/zero | tr '\\0' b").getString("error"))
        assertEquals("too_big", exec("yes").getString("error"))
    }

    @Test
    fun eightLongAnswersAtOnce() = runBlocking {
        val x = SealedExec { ::pipe }
        val asked = JSONObject().put("type", "exec").put("command", "head -c 262144 /dev/zero | tr '\\0' b").put("timeout_ms", 20_000)
        for (r in List(8) { async { x.run(asked) } }.awaitAll()) assertEquals(262144, r.getString("stdout").length)
    }

    @Test
    fun withoutTheShellOrAfterItsTimeNothingBegins() = runBlocking {
        val asked = JSONObject().put("type", "exec").put("command", "id").put("timeout_ms", 1000)
        assertEquals("shell_unavailable", SealedExec { null }.run(asked).getString("error"))
        var began = false
        val slow = SealedExec {
            Thread.sleep(SealedExec.WAKE_MS + 200);
            { _, _ -> began = true; null }
        }
        assertEquals("shell_unavailable", slow.run(asked).getString("error"))
        assertFalse(began)
        assertEquals("shell_lost", exec("id") { _, _ -> "".byteInputStream() }.getString("error"))
        assertEquals("unknown_type", SealedExec { ::pipe }.run(JSONObject().put("type", "forget")).getString("error"))
    }
}
