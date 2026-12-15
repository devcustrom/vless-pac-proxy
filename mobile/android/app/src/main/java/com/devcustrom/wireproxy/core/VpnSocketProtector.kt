package com.devcustrom.wireproxy.core

import android.net.VpnService
import java.net.Socket

/**
 * Lets local proxies created by other services (Telegram proxy, ByeDPI
 * clients) bypass the app's own VpnService TUN. Without this, sockets created
 * by this package are captured by its own TUN and routed through Xray.
 */
object VpnSocketProtector {
    @Volatile
    private var service: VpnService? = null

    val isActive: Boolean
        get() = service != null

    fun attach(vpn: VpnService) {
        service = vpn
    }

    fun detach(vpn: VpnService) {
        if (service === vpn) service = null
    }

    fun protect(socket: Socket): Boolean {
        val current = service ?: return false
        return runCatching { current.protect(socket) }.getOrDefault(false)
    }
}
