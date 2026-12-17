package com.devcustrom.wireproxy.vpn

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.VpnService
import android.os.ParcelFileDescriptor
import android.util.Log
import androidx.core.content.ContextCompat
import com.devcustrom.wireproxy.MainActivity
import com.devcustrom.wireproxy.core.AppSettings
import com.devcustrom.wireproxy.core.ByeDpi
import com.devcustrom.wireproxy.core.DpiAutoSwitcher
import com.devcustrom.wireproxy.core.DpiStrategyStore
import com.devcustrom.wireproxy.core.Ports
import com.devcustrom.wireproxy.core.TunnelState
import com.devcustrom.wireproxy.core.VpnRuntime
import com.devcustrom.wireproxy.core.VpnSocketProtector
import com.devcustrom.wireproxy.core.XrayBridge
import hev.htproxy.TProxyService
import java.io.File
import java.util.concurrent.Executors
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import org.json.JSONObject

class WireproxyVpnService : VpnService() {
    private var tun: ParcelFileDescriptor? = null
    private val executor = Executors.newSingleThreadExecutor()
    private val worker = CoroutineScope(SupervisorJob() + executor.asCoroutineDispatcher())

    @Volatile
    private var byedpiHeld = false

    override fun onCreate() {
        super.onCreate()
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(
                CHANNEL,
                "VPN-подключение",
                NotificationManager.IMPORTANCE_LOW,
            ),
        )
        DpiAutoSwitcher.ensureStarted(applicationContext)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                worker.launch { stopTunnel("VPN выключен") }
                return START_NOT_STICKY
            }
            ACTION_START, ACTION_RESTART -> {
                val restart = intent.action == ACTION_RESTART
                val config = intent.getStringExtra(EXTRA_CONFIG)
                val dpiOnly = intent.getBooleanExtra(EXTRA_DPI_ONLY, false)
                if (config.isNullOrBlank() && !dpiOnly) {
                    TunnelState.error("Нет конфигурации VPN")
                    stopSelf()
                    return START_NOT_STICKY
                }
                startForeground(
                    NOTIFICATION_ID,
                    notification(
                        when {
                            dpiOnly && restart -> "Перезапускаю DPI-обход…"
                            dpiOnly -> "Включаю DPI-обход…"
                            restart -> "Перезапускаю VPN…"
                            else -> "Подключаю VPN…"
                        },
                    ),
                )
                // Xray/TProxy startup is blocking; the single-thread worker
                // serializes start/stop/restart so a previous instance always
                // releases its TUN and SOCKS port before the new one starts.
                worker.launch {
                    startTunnel(config.orEmpty(), dpiOnly)
                }
            }
        }
        return START_NOT_STICKY
    }

    private fun startTunnel(config: String, dpiOnly: Boolean = false) {
        stopCore()
        closeTun()
        AppSettings.init(this)
        if (dpiOnly) {
            startDpiOnlyTunnel()
            return
        }

        val useByeDpi = AppSettings.dpiEnabled && ByeDpi.start(this, AppSettings.dpiMode)
        if (useByeDpi) {
            byedpiHeld = true
        } else if (AppSettings.dpiEnabled) {
            Log.w(TAG, "ByeDPI not started: ${ByeDpi.lastError}")
        }

        val json = runCatching { JSONObject(config) }.getOrElse {
            TunnelState.error("Некорректный конфиг VPN: ${it.message}")
            cleanupAfterFailure()
            return
        }
        val inboundPort = Ports.pickFree(SOCKS_PORT)
        val probeInbound = findInbound(json, "vpn-probe")
        val activeProbePort = if (probeInbound != null) {
            var probePort = Ports.pickFree(SOCKS_PORT + 1)
            if (probePort == inboundPort) {
                probePort = Ports.pickFree(inboundPort + 1)
            }
            probeInbound.put("port", probePort)
            probePort
        } else {
            0
        }
        val inbounds = json.optJSONArray("inbounds")
        (findInbound(json, "tun-in") ?: inbounds?.optJSONObject(0))
            ?.put("port", inboundPort)
        val byedpiOutbound = findOutbound(json, "byedpi")
        if (byedpiOutbound != null) {
            if (useByeDpi) {
                byedpiOutbound
                    .optJSONObject("settings")
                    ?.optJSONArray("servers")
                    ?.optJSONObject(0)
                    ?.put("port", ByeDpi.activePort)
            } else {
                // DPI was requested but ByeDPI failed to start: keep direct
                // domains working without desync instead of sending them into
                // a dead local SOCKS port. Reuse the direct outbound so the
                // TLS-fragment finalmask (if built) is preserved.
                val direct = findOutbound(json, "direct")
                if (direct != null) {
                    byedpiOutbound.put("protocol", direct.optString("protocol", "freedom"))
                    byedpiOutbound.put(
                        "settings",
                        direct.optJSONObject("settings") ?: JSONObject(),
                    )
                    val stream = direct.optJSONObject("streamSettings")
                    if (stream != null) {
                        byedpiOutbound.put("streamSettings", stream)
                    } else {
                        byedpiOutbound.remove("streamSettings")
                    }
                } else {
                    byedpiOutbound.put("protocol", "freedom")
                    byedpiOutbound.put("settings", JSONObject().put("domainStrategy", "UseIP"))
                    byedpiOutbound.remove("streamSettings")
                }
            }
        }
        val finalConfig = json.toString()

        val builder = newVpnBuilder()

        val descriptor = runCatching { builder.establish() }.getOrElse {
            TunnelState.error("Не удалось создать TUN: ${it.message}")
            cleanupAfterFailure()
            return
        }
        if (descriptor == null) {
            TunnelState.error("Android не выдал TUN (нет разрешения VPN?)")
            cleanupAfterFailure()
            return
        }
        tun = descriptor
        VpnSocketProtector.attach(this)
        XrayBridge.attachVpn(this)
        val tested = XrayBridge.test(finalConfig)
        if (!tested.success) {
            TunnelState.error(tested.error.ifBlank { "Xray-конфиг не прошёл проверку" })
            cleanupAfterFailure()
            return
        }
        val result = XrayBridge.run(finalConfig)
        if (!result.success) {
            TunnelState.error(result.error.ifBlank { "Xray не запустился" })
            cleanupAfterFailure()
            return
        }
        val hevConfig = hevConfigFile(inboundPort)
        if (!TProxyService.TProxyStartService(hevConfig.absolutePath, descriptor.fd)) {
            TunnelState.error("hev-socks5-tunnel не запустился")
            cleanupAfterFailure()
            return
        }
        VpnRuntime.set(activeProbePort)
        val note = when {
            AppSettings.dpiEnabled && useByeDpi -> " + ByeDPI"
            AppSettings.dpiEnabled -> " (ByeDPI не запустился)"
            else -> ""
        }
        TunnelState.running("VPN включён$note", mode = "vpn")
        val manager = getSystemService(NotificationManager::class.java)
        manager.notify(NOTIFICATION_ID, notification("VPN включён$note"))
    }

    /**
     * DPI-only tunnel follows Zaprett's model: hev-socks5-tunnel talks
     * directly to ciadpi, so the exact same direct SOCKS path used by the
     * strategy tester is what the device traffic gets. No Xray/VPN profile hop
     * or DoH dependency is involved.
     */
    private fun startDpiOnlyTunnel() {
        if (!ByeDpi.start(this, AppSettings.dpiMode)) {
            val error = ByeDpi.lastError ?: "неизвестно"
            TunnelState.error("ByeDPI не запустился: $error")
            cleanupAfterFailure()
            return
        }
        byedpiHeld = true
        val builder = newVpnBuilder()
        val descriptor = runCatching { builder.establish() }.getOrElse {
            TunnelState.error("Не удалось создать TUN: ${it.message}")
            cleanupAfterFailure()
            return
        }
        if (descriptor == null) {
            TunnelState.error("Android не выдал TUN (нет разрешения VPN?)")
            cleanupAfterFailure()
            return
        }
        tun = descriptor
        VpnSocketProtector.attach(this)
        val hevConfig = hevConfigFile(ByeDpi.activePort)
        if (!TProxyService.TProxyStartService(hevConfig.absolutePath, descriptor.fd)) {
            TunnelState.error("hev-socks5-tunnel не запустился")
            cleanupAfterFailure()
            return
        }
        VpnRuntime.clear()
        val strategyName = DpiStrategyStore.nameFor(AppSettings.dpiMode)
        val message = "DPI-обход включён · $strategyName"
        TunnelState.running(message, mode = "dpi")
        val manager = getSystemService(NotificationManager::class.java)
        manager.notify(NOTIFICATION_ID, notification(message))
    }

    private fun newVpnBuilder(): Builder {
        val builder = Builder()
            .setSession("Wireproxy")
            .setMtu(MTU)
            .addAddress("10.111.222.1", 32)
            .addRoute("0.0.0.0", 0)
            .addDnsServer("1.1.1.1")
            .addDnsServer("8.8.8.8")
            .setBlocking(true)
        // Exclude our own package so Xray/ByeDPI/Telegram-proxy sockets are
        // not dragged back into our TUN. This is also what lets a child
        // ciadpi process bypass the VPN and do real direct DPI evasion.
        runCatching { builder.addDisallowedApplication(packageName) }
        AppSettings.excludedPackages
            .filter { it != packageName }
            .forEach { excluded ->
                runCatching { builder.addDisallowedApplication(excluded) }
            }
        return builder
    }

    private fun hevConfigFile(socksPort: Int): File =
        File(cacheDir, "hev-tunnel.yml").apply {
            writeText(
                """
                tunnel:
                  name: tun0
                  mtu: $MTU
                  ipv4: 10.111.222.1
                socks5:
                  address: 127.0.0.1
                  port: $socksPort
                  udp: 'udp'
                misc:
                  log-level: warn
                  log-file: ${File(cacheDir, "hev.log").absolutePath}
                """.trimIndent() + "\n",
            )
        }

    private fun findOutbound(config: JSONObject, tag: String): JSONObject? {
        val outbounds = config.optJSONArray("outbounds") ?: return null
        for (index in 0 until outbounds.length()) {
            val outbound = outbounds.optJSONObject(index) ?: continue
            if (outbound.optString("tag") == tag) return outbound
        }
        return null
    }

    private fun findInbound(config: JSONObject, tag: String): JSONObject? {
        val inbounds = config.optJSONArray("inbounds") ?: return null
        for (index in 0 until inbounds.length()) {
            val inbound = inbounds.optJSONObject(index) ?: continue
            if (inbound.optString("tag") == tag) return inbound
        }
        return null
    }

    private fun cleanupAfterFailure() {
        closeTun()
        stopCore()
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private fun stopTunnel(message: String) {
        stopCore()
        closeTun()
        TunnelState.stopped(message)
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private fun stopCore() {
        VpnRuntime.clear()
        runCatching { TProxyService.TProxyStopService() }
        XrayBridge.stop()
        XrayBridge.resetDns()
        if (byedpiHeld) {
            byedpiHeld = false
            ByeDpi.stop()
        }
    }

    private fun closeTun() {
        VpnSocketProtector.detach(this)
        runCatching { tun?.close() }
        tun = null
    }

    override fun onRevoke() {
        worker.launch { stopTunnel("VPN отключён системой") }
        super.onRevoke()
    }

    override fun onDestroy() {
        VpnRuntime.clear()
        runCatching { TProxyService.TProxyStopService() }
        runCatching { XrayBridge.stop() }
        XrayBridge.resetDns()
        if (byedpiHeld) {
            byedpiHeld = false
            ByeDpi.stop()
        }
        closeTun()
        worker.cancel()
        executor.shutdownNow()
        super.onDestroy()
    }

    private fun notification(text: String): Notification {
        val intent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(android.R.drawable.stat_notify_sync)
            .setContentTitle("Wireproxy")
            .setContentText(text)
            .setContentIntent(intent)
            .setOngoing(true)
            .build()
    }

    companion object {
        private const val TAG = "WireproxyVpn"
        private const val CHANNEL = "wireproxy_vpn"
        private const val NOTIFICATION_ID = 1080
        private const val MTU = 1500
        private const val SOCKS_PORT = 25346
        private const val ACTION_START = "com.devcustrom.wireproxy.START_VPN"
        private const val ACTION_STOP = "com.devcustrom.wireproxy.STOP_VPN"
        private const val ACTION_RESTART = "com.devcustrom.wireproxy.RESTART_VPN"
        private const val EXTRA_CONFIG = "config"
        private const val EXTRA_DPI_ONLY = "dpi_only"

        fun start(context: Context, config: String, dpiOnly: Boolean = false) {
            val intent = Intent(context, WireproxyVpnService::class.java)
                .setAction(ACTION_START)
                .putExtra(EXTRA_CONFIG, config)
                .putExtra(EXTRA_DPI_ONLY, dpiOnly)
            ContextCompat.startForegroundService(context, intent)
        }

        fun restart(context: Context, config: String, dpiOnly: Boolean = false) {
            val intent = Intent(context, WireproxyVpnService::class.java)
                .setAction(ACTION_RESTART)
                .putExtra(EXTRA_CONFIG, config)
                .putExtra(EXTRA_DPI_ONLY, dpiOnly)
            ContextCompat.startForegroundService(context, intent)
        }

        fun stop(context: Context) {
            context.startService(
                Intent(context, WireproxyVpnService::class.java).setAction(ACTION_STOP),
            )
        }
    }
}
