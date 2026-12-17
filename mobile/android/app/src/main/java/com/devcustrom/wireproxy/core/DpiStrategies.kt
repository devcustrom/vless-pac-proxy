package com.devcustrom.wireproxy.core

import android.content.Context
import android.content.SharedPreferences
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Proxy
import java.net.Socket
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import okhttp3.Dns
import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONArray
import org.json.JSONObject

data class DpiStrategy(
    val id: String,
    val name: String,
    val args: String,
    val source: String = "builtin",
    val latencyMs: Long? = null,
    val available: Boolean? = null,
    val lastError: String? = null,
    val checkedAt: Long = 0L,
)

object ByeDpiArgs {
    const val YT_NEW_FIX =
        "-d1 -s1+s -d3+s -s6+s -d9+s -s12+s -d15+s -d20+s -d25+s -d30+s -d35+s -a1"

    /**
     * Splits a strategy line into ciadpi argv tokens (quotes are stripped) and
     * drops Zaprett hostlist/ipset placeholders that require downloaded lists.
     */
    fun parse(raw: String): List<String> {
        val tokens = mutableListOf<String>()
        val current = StringBuilder()
        var quote: Char? = null
        var hasToken = false
        for (ch in raw) {
            when {
                quote != null -> {
                    if (ch == quote) quote = null else current.append(ch)
                    hasToken = true
                }
                ch == '"' || ch == '\'' -> {
                    quote = ch
                    hasToken = true
                }
                ch.isWhitespace() -> {
                    if (hasToken) {
                        tokens.add(current.toString())
                        current.clear()
                        hasToken = false
                    }
                }
                else -> {
                    current.append(ch)
                    hasToken = true
                }
            }
        }
        if (hasToken) tokens.add(current.toString())
        return tokens.filter { token ->
            token.isNotBlank() &&
                token != "\$hostlist" &&
                token != "\$ipset" &&
                !token.startsWith("#")
        }
    }
}

/**
 * Persists downloaded ByeDPI strategies (Zaprett repository) and the latest
 * probe result for each one.
 */
object DpiStrategyStore {
    private const val PREFS = "wireproxy_dpi_strategies"
    private const val KEY_ITEMS = "items"
    private const val KEY_UPDATED = "updated_at"
    private const val INDEX_URL =
        "https://raw.githubusercontent.com/CherretGit/zaprett-repo/refs/heads/main/index.json"
    private const val STRATEGY_URL =
        "https://raw.githubusercontent.com/CherretGit/zaprett-repo/refs/heads/main/files/strategies/byedpi/"
    private const val STALE_MS = 24 * 60 * 60 * 1000L

    private var prefs: SharedPreferences? = null
    val items = mutableStateListOf<DpiStrategy>()
    var updatedAt by mutableStateOf(0L)
        private set

    private val builtinStrategies = listOf(
        DpiStrategy(
            id = "strategy-yt-new-fix",
            name = "strategy-yt-new-fix",
            args = ByeDpiArgs.YT_NEW_FIX,
            source = "builtin",
        ),
        DpiStrategy(
            id = "light",
            name = "Лёгкая (disorder 1)",
            args = "--disorder 1",
            source = "builtin",
        ),
        DpiStrategy(
            id = "aggressive",
            name = "Агрессивная",
            args = "--split 1+s --disorder 3+s --auto=torst",
            source = "builtin",
        ),
    )

    fun init(context: Context) {
        if (prefs != null) return
        prefs = context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val store = prefs ?: return
        updatedAt = store.getLong(KEY_UPDATED, 0L)
        val raw = store.getString(KEY_ITEMS, null)
        if (!raw.isNullOrBlank()) {
            runCatching {
                val array = JSONArray(raw)
                for (index in 0 until array.length()) {
                    val item = array.getJSONObject(index)
                    items.add(
                        DpiStrategy(
                            id = item.optString("id"),
                            name = item.optString("name"),
                            args = item.optString("args"),
                            source = item.optString("source", "builtin"),
                            latencyMs = if (item.has("latency") && !item.isNull("latency")) {
                                item.getLong("latency")
                            } else {
                                null
                            },
                            available = if (item.has("available") && !item.isNull("available")) {
                                item.getBoolean("available")
                            } else {
                                null
                            },
                            lastError = if (item.has("error") && !item.isNull("error")) {
                                item.optString("error")
                            } else {
                                null
                            },
                            checkedAt = item.optLong("checkedAt", 0L),
                        ),
                    )
                }
            }
        }
        // Keep built-in fallbacks available even after loading downloaded list.
        builtinStrategies.forEach { builtin ->
            if (items.none { it.id == builtin.id }) {
                items.add(builtin)
            }
        }
        if (items.isEmpty()) items.addAll(builtinStrategies)
        persist()
    }

    fun nameFor(id: String): String =
        items.firstOrNull { it.id == id }?.name ?: when (id) {
            "medium" -> "strategy-yt-new-fix"
            else -> id
        }

    fun argsFor(id: String): List<String> {
        if (id == "light") return ByeDpiArgs.parse("--disorder 1")
        if (id == "aggressive") {
            return ByeDpiArgs.parse("--split 1+s --disorder 3+s --auto=torst")
        }
        if (id == "medium") return ByeDpiArgs.parse(ByeDpiArgs.YT_NEW_FIX)
        val strategy = items.firstOrNull { it.id == id }
        val parsed = strategy?.let { ByeDpiArgs.parse(it.args) }.orEmpty()
        if (parsed.isNotEmpty()) return parsed
        val fallback = items.firstOrNull { it.id == "strategy-yt-new-fix" }
        return ByeDpiArgs.parse(fallback?.args ?: ByeDpiArgs.YT_NEW_FIX)
    }

    fun recordResult(id: String, latencyMs: Long?, error: String?) {
        val index = items.indexOfFirst { it.id == id }
        if (index < 0) return
        val current = items[index]
        items[index] = current.copy(
            latencyMs = latencyMs,
            available = latencyMs != null,
            lastError = if (latencyMs == null) error?.take(200) else null,
            checkedAt = System.currentTimeMillis(),
        )
        persist()
    }

    suspend fun refreshIfStale(context: Context, maxAgeMs: Long = STALE_MS): Int {
        init(context)
        if (System.currentTimeMillis() - updatedAt < maxAgeMs) return 0
        return refresh(context)
    }

    suspend fun refresh(context: Context): Int {
        init(context)
        return withContext(Dispatchers.IO) {
            val client = OkHttpClient.Builder()
                .connectTimeout(8, TimeUnit.SECONDS)
                .readTimeout(10, TimeUnit.SECONDS)
                .build()
            val indexText = client.newCall(
                Request.Builder().url(INDEX_URL).get().build(),
            ).execute().use { response ->
                check(response.isSuccessful) { "HTTP ${response.code} (index)" }
                response.body?.string().orEmpty()
            }
            val entries = JSONObject(indexText).optJSONArray("items") ?: JSONArray()
            val ids = mutableListOf<String>()
            for (i in 0 until entries.length()) {
                val item = entries.optJSONObject(i) ?: continue
                if (item.optString("type") != "byedpi") continue
                val id = item.optString("id").trim()
                if (id.isNotEmpty() && id !in ids) ids.add(id)
            }
            val fetched = mutableListOf<DpiStrategy>()
            for (id in ids) {
                val args = runCatching {
                    client.newCall(
                        Request.Builder().url(STRATEGY_URL + id + ".txt").get().build(),
                    ).execute().use { response ->
                        if (!response.isSuccessful) return@use ""
                        response.body?.string().orEmpty().trim()
                    }
                }.getOrDefault("")
                if (args.isBlank()) continue
                if (ByeDpiArgs.parse(args).isEmpty()) continue
                fetched.add(
                    DpiStrategy(
                        id = id,
                        name = id,
                        args = args,
                        source = "zaprett",
                    ),
                )
            }
            if (fetched.isEmpty()) error("В репозитории не найдены стратегии")
            withContext(Dispatchers.Main) {
                val existing = items.toList()
                val merged = mutableListOf<DpiStrategy>()
                // Built-ins first (light/aggressive), then remote repository order.
                existing.filter { it.source == "builtin" && it.id != "strategy-yt-new-fix" }
                    .forEach { merged.add(it) }
                fetched.forEach { remote ->
                    val old = existing.firstOrNull { it.id == remote.id }
                    merged.add(
                        if (old != null && old.args == remote.args) {
                            remote.copy(
                                latencyMs = old.latencyMs,
                                available = old.available,
                                lastError = old.lastError,
                                checkedAt = old.checkedAt,
                            )
                        } else {
                            remote
                        },
                    )
                }
                items.clear()
                items.addAll(merged)
                updatedAt = System.currentTimeMillis()
                persist()
            }
            fetched.size
        }
    }

    private fun persist() {
        val store = prefs ?: return
        val array = JSONArray()
        items.forEach { strategy ->
            array.put(
                JSONObject()
                    .put("id", strategy.id)
                    .put("name", strategy.name)
                    .put("args", strategy.args)
                    .put("source", strategy.source)
                    .put("latency", strategy.latencyMs ?: JSONObject.NULL)
                    .put("available", strategy.available ?: JSONObject.NULL)
                    .put("error", strategy.lastError ?: JSONObject.NULL)
                    .put("checkedAt", strategy.checkedAt),
            )
        }
        runCatching {
            store.edit()
                .putString(KEY_ITEMS, array.toString())
                .putLong(KEY_UPDATED, updatedAt)
                .apply()
        }
    }
}

data class StrategyProbeResult(
    val latencyMs: Long?,
    val error: String?,
)

/**
 * Starts each candidate ciadpi process on its own loopback port, probes
 * configured problem domains (or a generic fallback) through it and records
 * the fastest working strategy.
 */
object ByeDpiStrategyTester {
    private fun testUrls(): List<String> {
        val configured = (AppSettings.directDomainList() + AutoRouteStore.domains())
            .mapNotNull { AutoRouteLogic.normalizeDomain(it) }
            .distinct()
            .take(4)
            .map { "https://$it/" }
        return configured.ifEmpty {
            listOf("https://example.com/", "https://www.cloudflare.com/generate_204")
        }
    }
    private const val MAX_PARALLEL = 3
    private val testMutex = Mutex()

    suspend fun testAll(
        context: Context,
        onProgress: (done: Int, total: Int, currentId: String) -> Unit = { _, _, _ -> },
    ): String? = testMutex.withLock {
        DpiStrategyStore.init(context)
        val strategies = DpiStrategyStore.items.toList()
        if (strategies.isEmpty()) return@withLock null
        val semaphore = Semaphore(MAX_PARALLEL)
        val results = ConcurrentHashMap<String, StrategyProbeResult>()
        var done = 0
        val total = strategies.size
        withContext(Dispatchers.IO) {
            coroutineScope {
                strategies.mapIndexed { index, strategy ->
                    async {
                        val result = semaphore.withPermit {
                            testOne(context, strategy, 1400 + (index % 20) * 20)
                        }
                        results[strategy.id] = result
                        withContext(Dispatchers.Main) {
                            DpiStrategyStore.recordResult(
                                strategy.id,
                                result.latencyMs,
                                result.error,
                            )
                            done += 1
                            onProgress(done, total, strategy.id)
                        }
                    }
                }.awaitAll()
            }
        }
        return@withLock results.entries
            .filter { it.value.latencyMs != null }
            .minByOrNull { it.value.latencyMs ?: Long.MAX_VALUE }
            ?.key
    }

    /**
     * Probes the currently running ciadpi through its real loopback SOCKS
     * port, so auto-switching checks the exact process serving device traffic.
     */
    suspend fun probeActive(
        context: Context,
        strategyId: String,
    ): StrategyProbeResult {
        DpiStrategyStore.init(context)
        if (!ByeDpi.running) {
            val result = StrategyProbeResult(null, "ByeDPI не запущен")
            withContext(Dispatchers.Main) {
                DpiStrategyStore.recordResult(strategyId, null, result.error)
            }
            return result
        }
        val port = ByeDpi.activePort
        val result = withContext(Dispatchers.IO) { probeThroughSocks(port) }
        withContext(Dispatchers.Main) {
            DpiStrategyStore.recordResult(strategyId, result.latencyMs, result.error)
        }
        return result
    }

    private fun testOne(
        context: Context,
        strategy: DpiStrategy,
        portBase: Int,
    ): StrategyProbeResult {
        val tokens = ByeDpiArgs.parse(strategy.args)
        if (tokens.isEmpty()) return StrategyProbeResult(null, "пустые аргументы")
        val binary = File(context.applicationInfo.nativeLibraryDir, "libciadpi.so")
        if (!binary.isFile) return StrategyProbeResult(null, "libciadpi.so не найден")
        val port = Ports.pickFree(portBase)
        val args = mutableListOf(
            binary.absolutePath,
            "--ip", "127.0.0.1",
            "--port", port.toString(),
            "-x", "0",
        )
        args += tokens
        var process: Process? = null
        return try {
            val log = File(
                context.cacheDir,
                "strategy-${strategy.id.filter { it.isLetterOrDigit() || it == '-' }.take(32)}.log",
            )
            process = ProcessBuilder(args)
                .redirectErrorStream(true)
                .redirectOutput(log)
                .start()
            if (!waitReady(process, port, 2500)) {
                return StrategyProbeResult(null, "ciadpi не открыл порт")
            }
            return probeThroughSocks(port)
        } catch (error: Throwable) {
            StrategyProbeResult(null, error.message ?: error.javaClass.simpleName)
        } finally {
            process?.let { proc ->
                runCatching { proc.destroy() }
                runCatching {
                    if (!proc.waitFor(1500, TimeUnit.MILLISECONDS)) proc.destroyForcibly()
                }
            }
        }
    }

    private fun probeThroughSocks(port: Int): StrategyProbeResult {
        val started = System.nanoTime()
        val client = OkHttpClient.Builder()
            .proxy(Proxy(Proxy.Type.SOCKS, InetSocketAddress("127.0.0.1", port)))
            .dns(object : Dns {
                override fun lookup(hostname: String): List<InetAddress> {
                    val resolved = InetAddress.getAllByName(hostname)
                    return resolved.filterIsInstance<Inet4Address>().ifEmpty { resolved.toList() }
                }
            })
            .connectTimeout(3, TimeUnit.SECONDS)
            .readTimeout(4, TimeUnit.SECONDS)
            .callTimeout(5, TimeUnit.SECONDS)
            .followRedirects(true)
            .followSslRedirects(true)
            .retryOnConnectionFailure(false)
            .build()
        return try {
            for (url in testUrls()) {
                val request = Request.Builder()
                    .url(url)
                    .header("User-Agent", "wireproxy-strategy-probe/1")
                    .get()
                    .build()
                client.newCall(request).execute().use { response ->
                    val code = response.code.toString()
                    if (!AutoRouteLogic.usable(code)) {
                        return StrategyProbeResult(null, "$url HTTP $code")
                    }
                }
            }
            val ms = ((System.nanoTime() - started) / 1_000_000L).coerceAtLeast(1)
            StrategyProbeResult(ms, null)
        } catch (error: Throwable) {
            StrategyProbeResult(null, error.message ?: error.javaClass.simpleName)
        }
    }

    private fun waitReady(process: Process, port: Int, timeoutMs: Long): Boolean {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (System.currentTimeMillis() < deadline) {
            if (!process.isAlive) return false
            runCatching {
                Socket().use { socket ->
                    socket.connect(InetSocketAddress("127.0.0.1", port), 150)
                    return true
                }
            }
            Thread.sleep(100)
        }
        return false
    }
}
