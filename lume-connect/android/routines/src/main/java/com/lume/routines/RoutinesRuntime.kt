package com.lume.routines

import android.content.Context
import com.lume.routines.automation.Holder
import com.lume.routines.automation.RoutinesBoard
import com.lume.routines.automation.RoutinesEngine
import com.lume.routines.automation.RoutinesMoment
import com.lume.routines.automation.RoutinesStore
import com.lume.routines.automation.SystemController
import com.lume.routines.migration.Handover
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/** A shell at uid 2000, lent by the app that hosts the routines. */
interface PrivilegedShell {
    /** The command's output; a failure when it did not run or ended with an error. */
    suspend fun exec(command: String): Result<String>
    suspend fun isReady(): Boolean
}

/** Everything the routines, their widgets, tile and panel share. One per process. */
class RoutinesRuntime(
    context: Context,
    val shell: PrivilegedShell,
    /** Who uses this device over the network, as the app that hosts the routines knows it. */
    val holders: StateFlow<Set<Holder>> = MutableStateFlow(emptySet()),
) {
    private val app = context.applicationContext
    val store = RoutinesStore(app)
    val controller = SystemController(app, shell, store)
    /** The routines of the old app (com.lume.widgets): nothing runs here until they are ours. */
    val handover = Handover(app, store)
    val moment = RoutinesMoment()
    val board = RoutinesBoard(store, moment) { handover.state.value }
    val engine = RoutinesEngine(app, this)
}

/** The Application that hosts the routines. */
interface RoutinesHost {
    val routines: RoutinesRuntime
}

val Context.routines: RoutinesRuntime
    get() = (applicationContext as RoutinesHost).routines
