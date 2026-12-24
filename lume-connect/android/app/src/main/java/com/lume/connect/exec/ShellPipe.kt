package com.lume.connect.exec

import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.nio.ByteBuffer
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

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

    /** Told apart from output cut short; made up of no text. */
    private val MARK = byteArrayOf(0, -1, 0x4c, 0x4d, 0x45, 0x58, -1, 0)
    private const val TAIL = 13
    private const val EXITED = 1
    private const val TIMED_OUT = 2
    private const val TOO_BIG = 3

    /** Linux takes 128 KiB in one argument, and no more. */
    private const val ARGUMENT = 100 * 1024

    /**
     * Starts [command] and returns at once; [to] gets everything and is closed. What it left
     * running behind goes on after it, as it always did, and so does the step it was in when the
     * time ended, however long: no other begins. [clock]: milliseconds, also of a sleep.
     */
    fun start(command: String, ms: Long, to: OutputStream, clock: () -> Long) {
        val bytes = command.toByteArray(Charsets.UTF_8)
        val byInput = bytes.size > ARGUMENT
        val by = clock() + ms
        val process = ProcessBuilder("sh", "-c", if (byInput) "eval \"\$(cat)\"" else command)
            .redirectErrorStream(true).start()
        val over = CountDownLatch(1)
        val gone = CountDownLatch(1)
        // Held to write to [to]; for as long as it is full.
        val writing = ReentrantLock()
        var written = 0
        var tooBig = false
        var ended = false
        fun daemon(name: String, body: () -> Unit) = Thread(body, name).apply { isDaemon = true }.start()
        if (byInput) daemon("lume-exec-in") { runCatching { process.outputStream.use { it.write(bytes) } } }
        daemon("lume-exec-out") {
            runCatching {
                val buf = ByteArray(16 * 1024)
                while (!tooBig) {
                    val n = process.inputStream.read(buf)
                    if (n < 0) break
                    writing.withLock {
                        if (ended) return@runCatching
                        tooBig = written + n > SealedRequests.MAX_TEXT
                        if (!tooBig) {
                            to.write(buf, 0, n)
                            written += n
                        }
                    }
                }
            }.onFailure { process.destroy() }
            over.countDown()
            // Here, with no end to it: with one, Android looks only every 100 ms.
            process.waitFor()
            gone.countDown()
        }
        daemon("lume-exec-end") {
            val said = until(by, clock) { over.await(it, TimeUnit.MILLISECONDS) }
            val exited = said && !tooBig && until(by, clock) { gone.await(it, TimeUnit.MILLISECONDS) }
            if (!exited) process.destroyForcibly()
            // Whoever stopped reading does not hold its end: without a tail it is lost.
            val mine = writing.tryLock(1, TimeUnit.SECONDS)
            ended = true
            runCatching {
                if (mine) DataOutputStream(to).run {
                    write(MARK)
                    writeByte(if (exited) EXITED else if (said && tooBig) TOO_BIG else TIMED_OUT)
                    writeInt(if (exited) process.exitValue() else 0)
                }
            }
            runCatching { to.close() }
            if (mine) writing.unlock()
            // Who reads it may be held by what was left behind.
            runCatching { process.inputStream.close() }
        }
    }

    /** Whether [wait] saw it before [by]. In turns: what waits here stands still in a sleep. */
    private fun until(by: Long, clock: () -> Long, wait: (Long) -> Boolean): Boolean {
        while (true) {
            val left = by - clock()
            if (wait(left.coerceIn(0, 500))) return true
            if (left <= 0) return false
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
        val at = b.size - TAIL
        if (at < 0 || !b.copyOfRange(at, at + MARK.size).contentEquals(MARK)) return End.Lost
        val end = ByteBuffer.wrap(b, at + MARK.size, TAIL - MARK.size)
        val how = end.get().toInt()
        val code = end.int
        return when (how) {
            EXITED -> End.Exited(code, String(b, 0, at, Charsets.UTF_8))
            TIMED_OUT -> End.TimedOut
            TOO_BIG -> End.TooBig
            else -> End.Lost
        }
    }
}
