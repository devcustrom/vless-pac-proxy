package com.devcustrom.wireproxy.core

import android.content.Context
import android.util.Log
import java.io.File
import java.net.InetSocketAddress
import java.net.Socket

/**
 * Runs the bundled ByeDPI (ciadpi) SOCKS5 proxy for no-root DPI bypass.
 *
 * The executable is packaged as `libciadpi.so` so Android extracts it into the
 * app's native library directory, where executing it is permitted. It listens
 * on loopback only.
 */
object ByeDpi {
    const val PORT = 1081
    private const val TAG = "ByeDpi"
    private var process: Process? = null
    private var refs = 0
    private var activeMode: String? = null

    @Volatile
    var lastError: String? = null
        private set

    @Volatile
    var activePort: Int = PORT
        private set

    val running: Boolean
        get() = process?.isAlive == true

    /** Starts ByeDPI (or reuses it) and takes one reference. */
    @Synchronized
    fun start(context: Context, mode: String = "medium"): Boolean {
        if (running && activeMode == mode) {
            refs += 1
            return true
        }
        var held = 0
        if (running) {
            // Strategy changed while another component (e.g. Telegram proxy)
            // still holds a reference: restart ciadpi with the new args and
            // preserve the existing references.
            held = refs
            stopProcess()
        }
        val binary = File(context.applicationInfo.nativeLibraryDir, "libciadpi.so")
        if (!binary.isFile) {
            lastError = "ByeDPI-бинарник не найден"
            return false
        }
        val port = Ports.pickFree(PORT)
        // Match Zaprett's ciadpi invocation: don't pass -I (binding to an IPv4
        // address disables IPv6 in ciadpi) or -U (it isn't needed for TCP).
        val args = mutableListOf(
            binary.absolutePath,
            "--ip", "127.0.0.1",
            "--port", port.toString(),
            "-x", "0",
        )
        args += strategy(mode)
        return try {
            process = ProcessBuilder(args)
                .redirectErrorStream(true)
                .redirectOutput(File(context.cacheDir, "byedpi.log"))
                .start()
            if (waitUntilReady(port)) {
                activePort = port
                activeMode = mode
                lastError = null
                refs = held + 1
                true
            } else {
                stopProcess()
                false
            }
        } catch (error: Throwable) {
            lastError = error.message ?: "Не удалось запустить ByeDPI"
            Log.e(TAG, "start failed", error)
            stopProcess()
            false
        }
    }

    /** Releases one reference; the process stops after the last user. */
    @Synchronized
    fun stop() {
        if (refs > 0) refs -= 1
        if (refs == 0) stopProcess()
    }

    @Synchronized
    private fun stopProcess() {
        refs = 0
        activeMode = null
        val current = process ?: return
        process = null
        runCatching { current.destroy() }
        runCatching {
            if (!current.waitFor(2, java.util.concurrent.TimeUnit.SECONDS)) {
                current.destroyForcibly()
            }
        }
    }

    private fun waitUntilReady(port: Int): Boolean {
        val deadline = System.currentTimeMillis() + 2500
        while (System.currentTimeMillis() < deadline) {
            if (process?.isAlive != true) {
                lastError = "ByeDPI завершился при запуске"
                return false
            }
            runCatching {
                Socket().use { socket ->
                    socket.connect(InetSocketAddress("127.0.0.1", port), 150)
                    return true
                }
            }
            Thread.sleep(100)
        }
        lastError = "ByeDPI не открыл порт"
        return false
    }

    private fun strategy(mode: String): List<String> = when (mode) {
        "light" -> listOf("--disorder", "1")
        "aggressive" -> listOf(
            "--split", "1+s",
            "--disorder", "3+s",
            "--auto=torst",
        )
        // Zaprett's strategy-yt-new-fix (CiDPI short args): confirmed to
        // bypass YouTube throttling on Android when run outside the VPN.
        else -> listOf(
            "-d1", "-s1+s", "-d3+s", "-s6+s", "-d9+s", "-s12+s",
            "-d15+s", "-s20+s", "-d25+s", "-s30+s", "-d35+s", "-a1",
        )
    }
}
