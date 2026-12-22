package com.lume.connect.shizuku

import android.os.ParcelFileDescriptor
import android.os.Process
import java.io.BufferedReader
import java.io.InputStreamReader
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlin.system.exitProcess

/**
 * Debug builds only: drives [LumeShellService] outside Shizuku, as the uid it is started with
 * (`su 0` on the emulator: the root service of a Magisk device), from stdin lines:
 * `start`, `stop`, `set <text>`, `secret <text>`, `open <uri>`, `wait <ms>`, `quit`.
 * Every answer and every clip the service hands to its callback is printed.
 */
object ShellServiceProbe {
    @JvmStatic
    fun main(args: Array<String>) {
        val svc = LumeShellService()
        val events = LinkedBlockingQueue<String>()
        val cb = object : ILumeClipboardCallback.Stub() {
            override fun onLocalTextClip(text: String, hash: String, secret: Boolean) {
                events.add("text '$text' secret=$secret")
            }

            override fun onLocalSecretClip() {
                events.add("secret")
            }

            override fun onLocalImageClip(uri: String, mime: String) {
                events.add("image $uri $mime")
            }
        }
        println("probe uid=${Process.myUid()}")
        val input = BufferedReader(InputStreamReader(System.`in`))
        while (true) {
            val line = input.readLine() ?: break
            val (cmd, arg) = line.trim().split(" ", limit = 2).let { it[0] to it.getOrElse(1) { "" } }
            val t0 = System.currentTimeMillis()
            when (cmd) {
                "start" -> println("start -> ${svc.startClipboardMonitor(cb)} (${System.currentTimeMillis() - t0} ms)")
                "stop" -> { svc.stopClipboardMonitor(); println("stop") }
                "set" -> println("set -> ${svc.setClipboardText(arg, false)} (${System.currentTimeMillis() - t0} ms)")
                "secret" -> println("secret -> ${svc.setClipboardText(arg, true)}")
                "open" -> {
                    val pfd = svc.openContentUri(arg)
                    if (pfd == null) println("open -> null") else {
                        val bytes = ParcelFileDescriptor.AutoCloseInputStream(pfd).use {
                            ClipLimits.readCapped(it, ClipLimits.MAX_IMAGE_BYTES)
                        }
                        println("open -> ${bytes?.size ?: "over the limit"} bytes sha=${bytes?.let { ClipLimits.shaHex(it) }}")
                    }
                }
                "wait" -> {
                    val until = t0 + (arg.toLongOrNull() ?: 1000)
                    while (true) {
                        val left = until - System.currentTimeMillis()
                        if (left <= 0) break
                        val e = events.poll(left, TimeUnit.MILLISECONDS) ?: break
                        println("event: $e (+${System.currentTimeMillis() - t0} ms)")
                    }
                }
                "quit" -> break
            }
            System.out.flush()
        }
        svc.destroy()
        exitProcess(0)
    }
}
