package com.lume.connect.sidecar

import com.lume.connect.connection.HomeAddress
import java.net.URI

/**
 * Where the Sidecar may connect, and with which token (R-F25e 2nd round).
 *
 * The paired token goes only to the paired desktop: USB (`adb reverse`, [USB_HOST]), the addresses
 * the desktop announced on the paired channel ([SidecarHosts], F49) or the host of the paired URL,
 * on the announced port (else [SidecarProtocol.DEFAULT_PORT]). Asking for any other host with it
 * is refused outright, not narrowed down. A caller that brings its own token (a desktop offer) picks hosts
 * and port. Either way the token itself never goes on the wire: the server has to prove it knows
 * it too (protocol 2, [SidecarAuth]), so a name that resolves somewhere else gets nothing.
 */
object SidecarTargets {
    const val USB_HOST = "127.0.0.1"

    private val UNSPECIFIED = setOf("0.0.0.0", "::", "0:0:0:0:0:0:0:0")

    sealed interface Plan {
        data class Go(val hosts: List<String>, val port: Int, val token: String) : Plan
        data class Refuse(val reason: String) : Plan
    }

    /**
     * The host of a `ws://` / `wss://` URL (any case), without brackets for IPv6 and without
     * `user:pass@`; null for anything else, or for an unspecified address.
     */
    fun hostOfUrl(wsUrl: String): String? {
        val uri = runCatching { URI(wsUrl.trim()) }.getOrNull() ?: return null
        val scheme = uri.scheme?.lowercase() ?: return null
        if (scheme != "ws" && scheme != "wss") return null
        val host = uri.host?.removePrefix("[")?.removeSuffix("]")?.lowercase() ?: return null
        if (host.isBlank() || host in UNSPECIFIED) return null
        return host
    }

    /** The hosts the paired token may go to: USB, then the announced ones (LAN, Tailscale), then the paired URL's. */
    fun known(pairedUrl: String, announced: SidecarHosts.Announced? = null): List<String> =
        (listOf(USB_HOST) + announced?.hosts.orEmpty() + listOfNotNull(hostOfUrl(pairedUrl))).distinct()

    fun plan(
        givenToken: String?,
        storedToken: String,
        askedHosts: List<String>?,
        askedPort: Int?,
        pairedUrl: String,
        announced: SidecarHosts.Announced? = null
    ): Plan {
        val known = known(pairedUrl, announced)
        val asked = askedHosts.orEmpty().map { it.trim() }.filter { it.isNotEmpty() }
        val given = givenToken?.trim().orEmpty()
        if (given.isNotEmpty()) {
            // Its own token proves nothing of who asks: never out of the home network.
            val out = asked.filter { it != USB_HOST && HomeAddress.of(it, tailnet = true) == null }
            if (out.isNotEmpty()) return Plan.Refuse("Endereço fora da rede de casa recusado: ${out.joinToString()}")
            return Plan.Go(asked.ifEmpty { known }, askedPort ?: SidecarProtocol.DEFAULT_PORT, given)
        }
        val token = storedToken.trim()
        if (token.isEmpty()) {
            return Plan.Refuse("Lume sem pareamento: pareie com o desktop primeiro")
        }
        val strangers = asked.filter { it !in known }
        if (strangers.isNotEmpty()) {
            return Plan.Refuse("Host fora do pareamento recusado: ${strangers.joinToString()}")
        }
        // The port of a caller is not taken with the paired token; the desktop's own is.
        return Plan.Go(asked.ifEmpty { known }, announced?.port ?: SidecarProtocol.DEFAULT_PORT, token)
    }
}
