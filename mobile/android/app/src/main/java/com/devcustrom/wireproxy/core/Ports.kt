package com.devcustrom.wireproxy.core

import java.net.InetSocketAddress
import java.net.ServerSocket

/** Small helper for local loopback ports that may be occupied by stale processes. */
object Ports {
    fun pickFree(preferred: Int, attempts: Int = 16): Int {
        for (offset in 0 until attempts.coerceAtLeast(1)) {
            val port = preferred + offset
            if (port !in 1..65535) break
            val free = runCatching {
                ServerSocket().use { socket ->
                    socket.reuseAddress = true
                    socket.bind(InetSocketAddress("127.0.0.1", port))
                }
                true
            }.getOrDefault(false)
            if (free) return port
        }
        return preferred
    }
}
