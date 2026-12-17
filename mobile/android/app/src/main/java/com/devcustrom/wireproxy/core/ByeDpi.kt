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

    @Volatile
    var startedAt: Long = 0L
        private set

    val running: Boolean
        get() = process?.isAlive == true

    val runningMode: String?
        get() = activeMode

    /** Starts ByeDPI (or reuses it) and takes one reference. */
    @Synchronized
    fun start(context: Context, mode: String = "strategy-yt-new-fix"): Boolean {
        DpiStrategyStore.init(context)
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
        return startProcess(context, mode, Ports.pickFree(PORT), held + 1)
    }

    /**
     * Switches the running ciadpi to another strategy while keeping the same
     * loopback port, so hev/Xray/Telegram keep working without a tunnel
     * restart. Returns false only if both the old port and a fresh port failed
     * to start; callers compare [activePort] to detect a port change.
     */
    @Synchronized
    fun switchStrategy(context: Context, mode: String): Boolean {
        DpiStrategyStore.init(context)
        val held = refs.coerceAtLeast(1)
        if (running && activeMode == mode) {
            refs = held
            return true
        }
        val oldPort = activePort
        if (running) stopProcess()
        if (startProcess(context, mode, oldPort, held)) return true
        Log.w(TAG, "switch on port $oldPort failed: $lastError")
        return startProcess(context, mode, Ports.pickFree(PORT), held)
    }

    private fun startProcess(
        context: Context,
        mode: String,
        port: Int,
        refsAfterSuccess: Int,
    ): Boolean {
        val binary = File(context.applicationInfo.nativeLibraryDir, "libciadpi.so")
        if (!binary.isFile) {
            lastError = "ByeDPI-бинарник не найден"
            return false
        }
        // Match Zaprett's ciadpi invocation: don't pass -I (binding to an IPv4
        // address disables IPv6 in ciadpi) or -U (it isn't needed for TCP).
        val args = mutableListOf(
            binary.absolutePath,
            "--ip", "127.0.0.1",
            "--port", port.toString(),
            "-x", "0",
        )
        args += DpiStrategyStore.argsFor(mode)
        return try {
            process = ProcessBuilder(args)
                .redirectErrorStream(true)
                .redirectOutput(File(context.cacheDir, "byedpi.log"))
                .start()
            if (waitUntilReady(port)) {
                activePort = port
                activeMode = mode
                lastError = null
                refs = refsAfterSuccess
                startedAt = System.currentTimeMillis()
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
}
