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
    private fun now() = System.nanoTime() / 1_000_000

    /** The system's own, as on the device: Java's looks at which thread wrote last. */
    private fun pipe(command: String, ms: Long): InputStream {
        val p = Pipe.open()
        ShellPipe.start(command, ms, Channels.newOutputStream(p.sink()), ::now)
        return Channels.newInputStream(p.source())
    }

    private fun exec(command: String, ms: Long = 20_000, service: (String, Long) -> InputStream? = ::pipe) = runBlocking {
        SealedExec(::now) { service }.run(JSONObject().put("type", "exec").put("command", command).put("timeout_ms", ms))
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
        assertEquals("timed_out", exec("exec >&- 2>&-; sleep 30", 400).getString("error"))
        // What is left behind is not waited for. Java may close its output with the shell's end, or not.
        val left = exec("sleep 30 & echo x", 400)
        assertTrue("$left", left.getString("stdout") in listOf("x", "ERROR: timed_out"))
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
    fun aDeviceThatSleptOverItsTimeDoesNotBegin() = runBlocking {
        val asked = JSONObject().put("type", "exec").put("command", "id").put("timeout_ms", 1000)
        var slept = 0L
        var began = 0
        // The clock of the threads stood still meanwhile.
        fun x(sleeps: Long) = SealedExec({ now() + slept }) {
            slept += sleeps;
            { c, ms -> began++; pipe(c, ms) }
        }
        assertEquals("shell_unavailable", x(SealedExec.WAKE_MS).run(asked).getString("error"))
        assertEquals(0, began)
        assertTrue(x(100).run(asked).getBoolean("ok"))
        val t0 = now()
        val p = Pipe.open()
        ShellPipe.start("sleep 30", 20_000, Channels.newOutputStream(p.sink())) { if (now() - t0 > 300) now() + 60_000 else now() }
        assertEquals(ShellPipe.End.TimedOut, ShellPipe.read(Channels.newInputStream(p.source())))
        assertTrue(now() - t0 < 5_000)
    }

    @Test
    fun aShellThatFailsOnceAskedMayHaveBegun() {
        assertEquals("shell_lost", exec("id") { _, _ -> throw IllegalStateException("dead") }.getString("error"))
        assertEquals("shell_unavailable", exec("id") { _, _ -> null }.getString("error"))
        // Cut short, whatever its last bytes look like.
        val cut = byteArrayOf(65, 66, 67, 1, 0, 0, 0, 0)
        assertEquals("shell_lost", exec("id") { _, _ -> cut.inputStream() }.getString("error"))
    }

    @Test
    fun whoStopsReadingDoesNotHoldTheEnd() {
        val out = object : java.io.OutputStream() {
            val closed = java.util.concurrent.CountDownLatch(1)
            override fun write(b: Int) = closed.await()
            override fun close() = closed.countDown()
        }
        ShellPipe.start("echo x; sleep 30", 300, out, ::now)
        assertTrue(out.closed.await(5, java.util.concurrent.TimeUnit.SECONDS))
    }

    @Test
    fun eightLongAnswersAtOnce() = runBlocking {
        val x = SealedExec(::now) { ::pipe }
        val asked = JSONObject().put("type", "exec").put("command", "head -c 262144 /dev/zero | tr '\\0' b").put("timeout_ms", 20_000)
        for (r in List(8) { async { x.run(asked) } }.awaitAll()) assertEquals(262144, r.getString("stdout").length)
    }

    @Test
    fun withoutTheShellOrAfterItsTimeNothingBegins() = runBlocking {
        val asked = JSONObject().put("type", "exec").put("command", "id").put("timeout_ms", 1000)
        assertEquals("shell_unavailable", SealedExec(::now) { null }.run(asked).getString("error"))
        var began = false
        val slow = SealedExec(::now) {
            Thread.sleep(SealedExec.WAKE_MS + 200);
            { _, _ -> began = true; null }
        }
        assertEquals("shell_unavailable", slow.run(asked).getString("error"))
        assertFalse(began)
        assertEquals("shell_lost", exec("id") { _, _ -> "".byteInputStream() }.getString("error"))
        assertEquals("unknown_type", SealedExec(::now) { ::pipe }.run(JSONObject().put("type", "forget")).getString("error"))
    }
}
