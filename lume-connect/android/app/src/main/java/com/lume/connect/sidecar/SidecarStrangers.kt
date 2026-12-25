package com.lume.connect.sidecar

/**
 * What answered at the desktop's addresses and was not let in as the desktop. Away from home
 * something else may be there, and without this it would keep the relay from its turn. The cable
 * is never left out: what is at its end is the computer it is plugged into.
 */
internal class SidecarStrangers(private val now: () -> Long = System::nanoTime) {
    private class Refusal(val until: Long, val why: String?)

    private val refusals = HashMap<String, Refusal>()
    private val failures = HashMap<String, Int>()

    /** It spoke the protocol, and it was not the desktop or would not have us. */
    @Synchronized
    fun refused(host: String, why: String?) {
        if (host != SidecarTargets.USB_HOST) refusals[host] = Refusal(now() + REFUSED_FOR_MS * 1_000_000L, why)
    }

    /** The connection broke before it was known who that was: the desktop may just be starting. */
    @Synchronized
    fun failed(host: String) {
        if (host != SidecarTargets.USB_HOST) failures.merge(host, 1, Int::plus)
    }

    /** It is the desktop, or nothing is there anymore: this is another network. */
    @Synchronized
    fun forget(host: String) {
        refusals.remove(host)
        failures.remove(host)
    }

    /** Of [hosts], the ones that may be the desktop. */
    @Synchronized
    fun without(hosts: List<String>): List<String> {
        refusals.values.removeAll { now() - it.until >= 0 }
        return hosts.filter { it !in refusals }
    }

    /**
     * Of [hosts], the ones for the next try. One that failed [FAILURES] times in a row is left out
     * of one try, which so goes over the relay; from there it is looked at again soon.
     */
    @Synchronized
    fun forTry(hosts: List<String>): List<String> = without(hosts).filter { host ->
        val rests = (failures[host] ?: 0) >= FAILURES
        if (rests) failures[host] = FAILURES - 1
        !rests
    }

    /** Why the last of them that still counts would not have us. */
    @Synchronized
    fun why(): String? = refusals.values.filter { now() - it.until < 0 }.maxByOrNull { it.until }?.why

    companion object {
        const val REFUSED_FOR_MS = 5 * 60_000L
        const val FAILURES = 2
    }
}
