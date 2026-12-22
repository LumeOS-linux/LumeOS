package com.lume.routines.migration

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.net.Uri
import android.util.Log
import androidx.core.content.ContextCompat
import com.lume.routines.automation.OldRoutines
import com.lume.routines.automation.RoutinesStore
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

enum class HandoverState {
    /** The old app is not on the device: the routines are this app's. */
    NOT_NEEDED,

    /** The old app is on the device and still owns the routines: none runs here. */
    WAITING,

    /** The old app's routines are here; it can be uninstalled ([Handover.oldAppInstalled]). */
    DONE,
}

/**
 * Takes the routines over from the old app, com.lume.widgets, whose last version hands them out
 * (HandoverProvider) and runs nothing itself. The two can be installed in either order.
 */
class Handover(private val context: Context, private val store: RoutinesStore) {
    private val _state = MutableStateFlow(decide(store.migrated, installed(), hands()))
    val state: StateFlow<HandoverState> = _state.asStateFlow()

    private val _oldAppInstalled = MutableStateFlow(installed())
    val oldAppInstalled: StateFlow<Boolean> = _oldAppInstalled.asStateFlow()

    private val mutex = Mutex()
    private var receiver: BroadcastReceiver? = null

    /** Tries now, and again whenever the old app is installed, updated or removed. */
    fun start(scope: CoroutineScope) {
        if (receiver == null) {
            val r = object : BroadcastReceiver() {
                override fun onReceive(c: Context, i: Intent) {
                    if (i.data?.schemeSpecificPart != OLD_PACKAGE) return
                    // An update is a removal and an arrival: only the arrival counts.
                    if (i.action == Intent.ACTION_PACKAGE_REMOVED && i.getBooleanExtra(Intent.EXTRA_REPLACING, false)) return
                    scope.launch { check() }
                }
            }
            val filter = IntentFilter().apply {
                addAction(Intent.ACTION_PACKAGE_ADDED)
                addAction(Intent.ACTION_PACKAGE_REPLACED)
                addAction(Intent.ACTION_PACKAGE_REMOVED)
                addDataScheme("package")
            }
            ContextCompat.registerReceiver(context, r, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
            receiver = r
        }
        scope.launch { check() }
    }

    fun stop() {
        receiver?.let { runCatching { context.unregisterReceiver(it) } }
        receiver = null
    }

    suspend fun check(): HandoverState = mutex.withLock {
        withContext(Dispatchers.IO) {
            for (wait in RETRY_MS) {
                delay(wait)
                val installed = installed()
                val hands = hands()
                if (installed && hands && !store.migrated) {
                    read()?.let { if (!store.import(it)) Log.w(TAG, "the old app's routines did not hold in the store") }
                }
                _oldAppInstalled.value = installed
                _state.value = decide(store.migrated, installed, hands)
                // Only a hand-over that failed is worth another try; the old version never answers.
                if (_state.value != HandoverState.WAITING || !hands) break
            }
            _state.value
        }
    }

    private fun read(): OldRoutines? = try {
        val b = context.contentResolver.call(Uri.parse("content://$AUTHORITY"), "read", null, null)
        b?.let { bundle ->
            @Suppress("DEPRECATION")
            OldRoutines.parse(bundle.keySet().associateWith { bundle.get(it) })
        }.also { if (it == null) Log.w(TAG, "the old app's answer is incomplete") }
    } catch (e: Exception) {
        Log.w(TAG, "the old app did not hand over: ${e.message}")
        null
    }

    private fun installed(): Boolean = try {
        context.packageManager.getPackageInfo(OLD_PACKAGE, 0)
        true
    } catch (_: PackageManager.NameNotFoundException) {
        false
    }

    /** The old app on the device is the version that hands over, signed as this one. */
    private fun hands(): Boolean {
        val pm = context.packageManager
        return pm.resolveContentProvider(AUTHORITY, 0)?.packageName == OLD_PACKAGE &&
            pm.checkSignatures(context.packageName, OLD_PACKAGE) == PackageManager.SIGNATURE_MATCH
    }

    companion object {
        const val OLD_PACKAGE = "com.lume.widgets"
        const val AUTHORITY = "com.lume.widgets.handover"
        private const val TAG = "LumeHandover"
        private val RETRY_MS = longArrayOf(0, 3_000, 15_000, 60_000)

        /**
         * [hands]: the old app on the device is the one that runs nothing. A full old app holds the
         * routines even after a migration (someone went back to it), or both would run them.
         */
        internal fun decide(migrated: Boolean, installed: Boolean, hands: Boolean): HandoverState = when {
            installed && !hands -> HandoverState.WAITING
            migrated -> HandoverState.DONE
            installed -> HandoverState.WAITING
            else -> HandoverState.NOT_NEEDED
        }
    }
}
