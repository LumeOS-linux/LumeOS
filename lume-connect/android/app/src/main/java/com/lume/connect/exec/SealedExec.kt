package com.lume.connect.exec

import android.os.ParcelFileDescriptor
import android.os.SystemClock
import com.lume.connect.shizuku.ILumeShellService
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import java.io.InputStream

/** Runs what [SealedRequests] opened. [service]: Shizuku's, woken if it sleeps; null without it. */
class SealedExec internal constructor(
    /** Milliseconds that go on while the device sleeps, as the computer's do. */
    private val clock: () -> Long,
    private val service: suspend () -> ((String, Long) -> InputStream?)?,
) {
    /** Two long commands at once may be more than Binder carries. */
    private val long = Mutex()

    suspend fun run(asked: JSONObject): JSONObject = when (asked.optString("type")) {
        "exec" -> exec(asked)
        else -> failed("unknown_type")
    }

    private suspend fun exec(asked: JSONObject): JSONObject {
        val command = asked.optString("command")
        val ms = asked.optLong("timeout_ms").coerceIn(1, MAX_MS)
        if (command.toByteArray(Charsets.UTF_8).size > SealedRequests.MAX_TEXT) return failed("too_big")
        val t0 = clock()
        // The computer counts on this: later than that, the command no longer begins.
        val until = t0 + WAKE_MS
        val pipe = runCatching {
            if (command.length > LONG) {
                withTimeoutOrNull(WAKE_MS) { long.lock() } ?: return failed("shell_unavailable")
                try { begin(command, ms, until) } finally { long.unlock() }
            } else begin(command, ms, until)
        }
        // Null: there was no shell to ask. One that failed once asked may have begun.
        val end = if (pipe.isSuccess && pipe.getOrNull() == null) null else withContext(Dispatchers.IO) {
            runCatching { pipe.getOrThrow()!!.use(ShellPipe::read) }.getOrDefault(ShellPipe.End.Lost)
        }
        val said = when (end) {
            null -> failed("shell_unavailable")
            is ShellPipe.End.Exited -> JSONObject().put("ok", end.code == 0).put("exit_code", end.code)
                // As the service always said it: with its code at the start when it went wrong.
                .put("stdout", end.output.trim().let { if (end.code == 0) it else "EXIT=${end.code}\n$it" })
            ShellPipe.End.TimedOut -> failed("timed_out")
            ShellPipe.End.TooBig -> failed("too_big")
            ShellPipe.End.Lost -> failed("shell_lost")
        }
        return said.put("ms", clock() - t0)
    }

    private suspend fun begin(command: String, ms: Long, until: Long): InputStream? = withContext(Dispatchers.IO) {
        val run = withTimeoutOrNull((until - clock()).coerceAtLeast(1)) { service() } ?: return@withContext null
        if (clock() >= until) null else run(command, ms)
    }

    companion object {
        private const val MAX_MS = 600_000L
        internal const val WAKE_MS = 8_000L
        private const val LONG = 32 * 1024

        private fun failed(why: String) =
            JSONObject().put("ok", false).put("exit_code", -1).put("stdout", "ERROR: $why").put("error", why)

        internal fun of(bound: suspend () -> Result<ILumeShellService>) = SealedExec(SystemClock::elapsedRealtime) {
            bound().getOrNull()?.let { s -> { command, ms -> s.execPiped(command, ms)?.let(ParcelFileDescriptor::AutoCloseInputStream) } }
        }
    }
}
