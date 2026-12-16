package com.devcustrom.wireproxy.core

import android.content.Context
import java.net.InetSocketAddress
import java.net.Proxy
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONArray
import org.json.JSONObject

/**
 * Probes each auto-route domain through the direct (ByeDPI when enabled) path
 * and through the active VPN profile, then stores the fastest working route.
 */
object AutoRouteChecker {
    private const val PROBE_TIMEOUT_SECONDS = 6L
    private val mutex = Mutex()

    suspend fun checkAll(
        context: Context,
        profile: Profile,
        onProgress: (done: Int, total: Int) -> Unit = { _, _ -> },
    ): Int = mutex.withLock {
        AutoRouteStore.init(context)
        val domains = AutoRouteStore.domains()
        if (domains.isEmpty()) return@withLock 0
        var checked = 0
        domains.forEachIndexed { index, domain ->
            val (direct, vpn) = withContext(Dispatchers.IO) {
                coroutineScope {
                    val directDeferred = async { probeDirect(context, domain) }
                    val vpnDeferred = async { probeVpn(profile, domain) }
                    directDeferred.await() to vpnDeferred.await()
                }
            }
            withContext(Dispatchers.Main) {
                val previous = AutoRouteStore.decisions[domain]
                val decision = AutoRouteLogic.choose(
                    previous = previous,
                    domain = domain,
                    direct = direct,
                    vpn = vpn,
                    checkedAt = System.currentTimeMillis(),
                )
                AutoRouteStore.setDecision(decision)
                onProgress(index + 1, domains.size)
                checked += 1
            }
        }
        checked
    }

    private fun probeDirect(context: Context, domain: String): RouteProbe {
        val started = System.nanoTime()
        var temporaryByeDpi = false
        var proxyPort: Int? = null
        if (AppSettings.dpiEnabled) {
            if (ByeDpi.running) {
                proxyPort = ByeDpi.activePort
            } else if (ByeDpi.start(context, AppSettings.dpiMode)) {
                temporaryByeDpi = true
                proxyPort = ByeDpi.activePort
            }
        }
        return try {
            httpProbe(domain, proxyPort, started)
        } finally {
            if (temporaryByeDpi) ByeDpi.stop()
        }
    }

    private fun probeVpn(profile: Profile, domain: String): RouteProbe {
        val started = System.nanoTime()
        val probePort = VpnRuntime.probePort
        if (TunnelState.status.value.running && probePort > 0) {
            return httpProbe(domain, probePort, started)
        }
        val config = JSONObject()
            .put("outbounds", JSONArray(profile.outboundsJson))
            .toString()
        val result = XrayBridge.pingBatch(
            configs = listOf(config),
            url = "https://$domain/",
            timeoutSeconds = PROBE_TIMEOUT_SECONDS.toInt(),
        ).firstOrNull()
        val elapsed = elapsedMs(started)
        return if (result?.success == true) {
            RouteProbe("200", result.delayMs.coerceAtLeast(1))
        } else {
            RouteProbe("000", elapsed)
        }
    }

    private fun httpProbe(domain: String, proxyPort: Int?, started: Long): RouteProbe {
        val builder = OkHttpClient.Builder()
            .connectTimeout(PROBE_TIMEOUT_SECONDS, TimeUnit.SECONDS)
            .readTimeout(PROBE_TIMEOUT_SECONDS, TimeUnit.SECONDS)
            .callTimeout(PROBE_TIMEOUT_SECONDS + 2, TimeUnit.SECONDS)
            .followRedirects(true)
            .followSslRedirects(true)
            .retryOnConnectionFailure(false)
        if (proxyPort != null) {
            builder.proxy(
                Proxy(Proxy.Type.SOCKS, InetSocketAddress("127.0.0.1", proxyPort)),
            )
        }
        val request = Request.Builder()
            .url("https://$domain/")
            .header("User-Agent", "wireproxy-route-probe/1")
            .get()
            .build()
        return try {
            builder.build().newCall(request).execute().use { response ->
                RouteProbe(response.code.toString(), elapsedMs(started).coerceAtLeast(1))
            }
        } catch (_: Throwable) {
            RouteProbe("000", elapsedMs(started))
        }
    }

    private fun elapsedMs(started: Long): Long =
        ((System.nanoTime() - started) / 1_000_000L).coerceAtLeast(0)
}
