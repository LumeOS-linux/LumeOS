package com.lume.connect.remote

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothManager
import android.content.Context
import android.content.pm.PackageManager
import android.os.SystemClock
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.io.FilterInputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.util.UUID

/** What the sealed channel goes by. */
enum class By { WIFI, BLUETOOTH }

/** One way to the desktop, dialled once. */
internal interface Way {
    val by: By
    val name: String
    val input: InputStream
    val output: OutputStream

    /** Reading waits this long, in ms, and then fails. */
    var silence: Int

    fun connect()
    fun close()
}

internal class LanWay(val host: InetAddress, private val port: Int) : Way {
    val sock = Socket()
    override val by = By.WIFI
    override val name: String = host.hostAddress ?: "?"
    override val input: InputStream get() = sock.getInputStream()
    override val output: OutputStream get() = sock.getOutputStream()
    override var silence: Int
        get() = sock.soTimeout
        set(v) {
            sock.soTimeout = v
        }

    override fun connect() {
        sock.tcpNoDelay = true
        // Expedited forwarding: Wi-Fi sends it ahead of bulk traffic.
        sock.trafficClass = 0xb8
        sock.connect(InetSocketAddress(host, port), CONNECT_MS)
    }

    override fun close() = sock.close()

    private companion object {
        const val CONNECT_MS = 2_000
    }
}

/** By Bluetooth, to a computer this device is already paired with: it pairs with nobody. */
@SuppressLint("MissingPermission")
internal class RadioWay(device: BluetoothDevice, private val scope: CoroutineScope) : Way {
    private val sock = device.createRfcommSocketToServiceRecord(SERVICE)
    private var dog: Job? = null

    @Volatile
    private var heard = 0L
    override val by = By.BLUETOOTH
    override val name = "Bluetooth"
    override val input: InputStream = object : FilterInputStream(sock.inputStream) {
        override fun read(): Int = super.read().also { heard = SystemClock.elapsedRealtime() }
        override fun read(b: ByteArray, off: Int, len: Int): Int =
            super.read(b, off, len).also { heard = SystemClock.elapsedRealtime() }
    }
    override val output: OutputStream get() = sock.outputStream

    /** Its reads know no time: whoever waited too long finds it closed. */
    override var silence = 0
        set(v) {
            field = v
            heard = SystemClock.elapsedRealtime()
            dog?.cancel()
            dog = scope.launch {
                while (true) {
                    val left = heard + v - SystemClock.elapsedRealtime()
                    if (left <= 0) break
                    delay(left)
                }
                close()
            }
        }

    override fun connect() {
        silence = CONNECT_MS
        sock.connect()
    }

    override fun close() {
        dog?.cancel()
        sock.close()
    }

    companion object {
        /** `rfcomm::UUID` of `lume-universal`. */
        private val SERVICE: UUID = UUID.fromString("6c756d65-0f86-4b2b-9a53-756e69766572")
        private const val CONNECT_MS = 12_000

        fun allowed(ctx: Context) =
            ctx.checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT) == PackageManager.PERMISSION_GRANTED

        /** Those of [addresses] that this device is paired with, while its Bluetooth is on. */
        fun to(ctx: Context, addresses: List<String>): List<BluetoothDevice> {
            if (addresses.isEmpty() || !allowed(ctx)) return emptyList()
            return runCatching {
                val radio = ctx.getSystemService(BluetoothManager::class.java)?.adapter
                radio?.takeIf { it.isEnabled }?.bondedDevices.orEmpty().filter { it.address in addresses }
            }.getOrDefault(emptyList())
        }
    }
}

/**
 * When the radio may be tried: calling a computer that is not near holds up what the headphones
 * play, so seldom, and ever more seldom, until something changes.
 */
internal class RadioTurn(private val clock: () -> Long) {
    private var tries = 0
    private var next = Long.MIN_VALUE
    private var last = Long.MIN_VALUE / 2

    @Synchronized
    fun mayDial(): Boolean = clock() >= next

    @Synchronized
    fun failed() {
        last = clock()
        next = last + WAIT_MS[minOf(tries, WAIT_MS.size - 1)]
        tries++
    }

    @Synchronized
    fun reset() {
        tries = 0
        next = Long.MIN_VALUE
    }

    /** The two joined by Bluetooth. Not news soon after a try: that is what joined them. */
    @Synchronized
    fun near(): Boolean {
        if (clock() - last < WAIT_MS[0]) return false
        reset()
        return true
    }

    private companion object {
        val WAIT_MS = longArrayOf(30_000, 120_000, 600_000, 1_800_000)
    }
}
