package com.lume.connect.remote

/**
 * What only this device and its desktop know, agreed over the cable. The pairing token is no
 * such thing: the relay has it too. Nothing makes the key yet, so there is none, and what needs
 * it stays off.
 */
object PairKey {
    fun load(): String? = null
}
