package com.devcustrom.wireproxy.core

/**
 * Loopback ports of the currently running VPN core, used by background
 * probes without having to start a second Xray instance.
 */
object VpnRuntime {
    @Volatile
    var probePort: Int = 0
        private set

    fun set(probePort: Int) {
        this.probePort = probePort
    }

    fun clear() {
        probePort = 0
    }
}
