package com.lume.connect.exec

import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.nio.ByteBuffer
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * One command and what it says, from the shell's process to the app through a pipe: Binder's one
 * megabyte is for the whole process. After the output, how it ended, in [TAIL] bytes.
 */
object ShellPipe {
    sealed interface End {
        class Exited(val code: Int, val output: String) : End

        /** It was made to stop. */
        data object TimedOut : End

        /** Over [SealedRequests.MAX_TEXT]: nothing is cut in silence. */
        data object TooBig : End

        /** The shell's process went away: it may have run. */
        data object Lost : End
    }

    private const val TAIL = 5
    private const val EXITED = 1
    private const val TIMED_OUT = 2
    private const val TOO_BIG = 3

    /** Linux takes 128 KiB in one argument, and no more. */
    private const val ARGUMENT = 100 * 1024

    /**
     * Starts [command] and returns at once; [to] gets everything and is closed. What it left
     * running behind goes on after it, as it always did, and so may the step it was in when the
     * time ended: no other begins.
     */
    fun start(command: String, ms: Long, to: OutputStream, shell: String = "sh") {
        val bytes = command.toByteArray(Charsets.UTF_8)
        val byInput = bytes.size > ARGUMENT
        val process = ProcessBuilder(shell, "-c", if (byInput) "eval \"\$(cat)\"" else command)
            .redirectErrorStream(true).start()
        val over = CountDownLatch(1)
        var written = 0
        var tooBig = false
        var ended = false
        fun daemon(name: String, body: () -> Unit) = Thread(body, name).apply { isDaemon = true }.start()
        if (byInput) daemon("lume-exec-in") { runCatching { process.outputStream.use { it.write(bytes) } } }
        daemon("lume-exec-out") {
            runCatching {
                val buf = ByteArray(16 * 1024)
                while (true) {
                    val n = process.inputStream.read(buf)
                    if (n < 0) break
                    synchronized(over) {
                        if (ended) return@runCatching
                        tooBig = written + n > SealedRequests.MAX_TEXT
                        if (!tooBig) {
                            to.write(buf, 0, n)
                            written += n
                        }
                    }
                    if (tooBig) break
                }
            }.onFailure { process.destroy() }
            over.countDown()
        }
        daemon("lume-exec-end") {
            val by = System.nanoTime() + ms * 1_000_000
            val left = { (by - System.nanoTime()).coerceAtLeast(0) }
            val inTime = over.await(ms, TimeUnit.MILLISECONDS)
            synchronized(over) {
                ended = true
                val how = when {
                    tooBig -> TOO_BIG
                    inTime && process.waitFor(left(), TimeUnit.NANOSECONDS) -> EXITED
                    else -> TIMED_OUT
                }
                runCatching {
                    DataOutputStream(to).use {
                        it.writeByte(how)
                        it.writeInt(if (how == EXITED) process.exitValue() else 0)
                    }
                }
                if (how != EXITED) process.destroyForcibly()
            }
            // Who reads it may be held by what was left behind.
            runCatching { process.inputStream.close() }
        }
    }

    /** Until the end of [from]. */
    fun read(from: InputStream): End {
        val all = ByteArrayOutputStream()
        val buf = ByteArray(16 * 1024)
        while (true) {
            val n = from.read(buf)
            if (n < 0) break
            all.write(buf, 0, n)
            if (all.size() > SealedRequests.MAX_TEXT + TAIL) return End.TooBig
        }
        val b = all.toByteArray()
        if (b.size < TAIL) return End.Lost
        val code = ByteBuffer.wrap(b, b.size - TAIL + 1, 4).int
        return when (b[b.size - TAIL].toInt()) {
            EXITED -> End.Exited(code, String(b, 0, b.size - TAIL, Charsets.UTF_8))
            TIMED_OUT -> End.TimedOut
            TOO_BIG -> End.TooBig
            else -> End.Lost
        }
    }
}
