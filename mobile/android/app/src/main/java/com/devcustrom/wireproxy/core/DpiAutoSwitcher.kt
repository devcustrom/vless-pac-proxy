package com.devcustrom.wireproxy.core

import android.content.Context
import android.util.Log
import com.devcustrom.wireproxy.telegram.TelegramProxyService
import com.devcustrom.wireproxy.telegram.TelegramState
import com.devcustrom.wireproxy.vpn.WireproxyVpnService
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray

/**
 * Watches the strategy currently serving DPI traffic. When its own health
 * probe stops answering (these strategies live for minutes and then die),
 * tests the cached Zaprett strategies and switches the running ciadpi to the
 * fastest working one without tearing down the TUN/Xray/Telegram tunnel.
 */
object DpiAutoSwitcher {
    private const val TAG = "DpiAutoSwitch"
    private const val START_DELAY_MS = 12_000L
    private const val INTERVAL_MS = 30_000L
    private const val RESTART_COOLDOWN_MS = 10_000L

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var job: Job? = null

    @Synchronized
    fun ensureStarted(context: Context) {
        val app = context.applicationContext
        if (job?.isActive == true) return
        job = scope.launch { loop(app) }
    }

    private suspend fun loop(app: Context) {
        delay(START_DELAY_MS)
        while (true) {
            try {
                tick(app)
            } catch (error: CancellationException) {
                throw error
            } catch (error: Throwable) {
                Log.w(TAG, "tick failed", error)
            }
            delay(INTERVAL_MS)
        }
    }

    private suspend fun tick(context: Context) {
        val snapshot = withContext(Dispatchers.Main) {
            AppSettings.init(context)
            DpiStrategyStore.init(context)
            val tunnel = TunnelState.status.value
            val telegram = TelegramState.status.value
            val dpiUsed =
                (tunnel.running && tunnel.mode == "dpi") ||
                    (AppSettings.dpiEnabled && (tunnel.running || telegram.running))
            TickSnapshot(
                active = AppSettings.autoStrategy && dpiUsed,
                mode = AppSettings.dpiMode,
            )
        }
        if (!snapshot.active) return
        if (!ByeDpi.running) return
        if (System.currentTimeMillis() - ByeDpi.startedAt < RESTART_COOLDOWN_MS) return
        if (ByeDpi.runningMode != null && ByeDpi.runningMode != snapshot.mode) return

        var health = ByeDpiStrategyTester.probeActive(context, snapshot.mode)
        if (health.latencyMs == null) {
            delay(1200)
            if (!ByeDpi.running) return
            health = ByeDpiStrategyTester.probeActive(context, snapshot.mode)
        }
        if (health.latencyMs != null) return

        val stillEnabled = withContext(Dispatchers.Main) {
            AppSettings.autoStrategy && AppSettings.dpiMode == snapshot.mode
        }
        if (!stillEnabled) return

        Log.i(TAG, "strategy ${snapshot.mode} failed, testing alternatives")
        val best = ByeDpiStrategyTester.testAll(context)
        if (best == null) {
            Log.i(TAG, "no working strategy found right now")
            return
        }
        if (best == snapshot.mode) return

        withContext(Dispatchers.Main) { AppSettings.updateDpiMode(best) }
        val oldPort = ByeDpi.activePort
        val ok = withContext(Dispatchers.IO) { ByeDpi.switchStrategy(context, best) }
        val newPort = ByeDpi.activePort
        Log.i(TAG, "switch ${snapshot.mode}($oldPort) -> $best($newPort) ok=$ok")

        if (!ok || newPort != oldPort) {
            restartConsumers(context)
        } else {
            updateDpiOnlyMessage(best)
        }
    }

    private suspend fun updateDpiOnlyMessage(strategyId: String) {
        withContext(Dispatchers.Main) {
            val status = TunnelState.status.value
            if (status.running && status.mode == "dpi") {
                TunnelState.running(
                    "DPI-обход включён · ${DpiStrategyStore.nameFor(strategyId)}",
                    mode = "dpi",
                )
            }
        }
    }

    private suspend fun restartConsumers(context: Context) {
        val state = withContext(Dispatchers.Main) {
            val tunnel = TunnelState.status.value
            val vpnConfig = if (tunnel.running && tunnel.mode != "dpi") {
                ProfileStore.active?.let { profile ->
                    VpnConfigBuilder.build(
                        outbounds = JSONArray(profile.outboundsJson),
                        dpi = AppSettings.dpiEnabled,
                        directDomains = AppSettings.directDomainList(),
                        autoRoutes = AutoRouteStore.routeMap(),
                    )
                }.orEmpty()
            } else {
                ""
            }
            RestartState(
                tunnelRunning = tunnel.running,
                tunnelMode = tunnel.mode,
                vpnConfig = vpnConfig,
                telegramRunning = TelegramState.status.value.running,
            )
        }
        if (state.tunnelRunning) {
            withContext(Dispatchers.Main) {
                if (state.tunnelMode == "dpi") {
                    WireproxyVpnService.restart(context, "", dpiOnly = true)
                } else if (state.vpnConfig.isNotBlank()) {
                    WireproxyVpnService.restart(context, state.vpnConfig)
                }
            }
        }
        if (state.telegramRunning) {
            withContext(Dispatchers.Main) { TelegramProxyService.stop(context) }
            delay(800)
            withContext(Dispatchers.Main) {
                runCatching { TelegramProxyService.start(context, AppSettings.dpiEnabled) }
            }
        }
    }

    private data class TickSnapshot(
        val active: Boolean,
        val mode: String,
    )

    private data class RestartState(
        val tunnelRunning: Boolean,
        val tunnelMode: String,
        val vpnConfig: String,
        val telegramRunning: Boolean,
    )
}
