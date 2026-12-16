package com.devcustrom.wireproxy.core

import android.content.Context
import java.net.URLDecoder
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.NetworkType
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import org.json.JSONArray
import org.json.JSONObject

data class SubscriptionRefresh(
    val added: Int = 0,
    val error: String? = null,
)

object SubscriptionManager {
    private const val SYNC_NAME = "wireproxy-subscription-sync"
    private const val SYNC_NOW_NAME = "wireproxy-subscription-sync-now"
    private const val MAX_LINKS = 500
    private const val IGARECK_PER_SOURCE = 40
    private val supported = listOf("vless://", "vmess://", "trojan://", "ss://")
    private val IGARECK_BLACK = listOf(
        "BLACK_VLESS_RUS.txt",
        "BLACK_SS+All_RUS.txt",
        "BLACK_VLESS_RUS_mobile.txt",
        "BLACK_SS_WEAK_DPI_RUS.txt",
    )
    private val IGARECK_WHITE = listOf(
        "Vless-Reality-White-Lists-Rus-Mobile.txt",
        "WHITE-CIDR-RU-all.txt",
        "WHITE-CIDR-RU-checked.txt",
        "WHITE-SNI-RU-all.txt",
    )

    suspend fun add(context: Context, url: String): SubscriptionRefresh {
        SubscriptionStore.init(context)
        val normalized = url.trim()
        require(normalized.startsWith("https://") || normalized.startsWith("http://")) {
            "Подписка должна быть http(s)-ссылкой"
        }
        val subscription = SubscriptionStore.add(normalized, nameFor(normalized))
        schedule(context)
        return refresh(context, subscription.id)
    }

    /**
     * Adds the public igareck/vpn-configs-for-russia lists (same BLACK and
     * WHITE groups as the desktop panel). Existing URLs are refreshed instead
     * of duplicated.
     */
    suspend fun importPreset(context: Context, group: String): SubscriptionRefresh {
        SubscriptionStore.init(context)
        val files = when (group.lowercase()) {
            "black" -> IGARECK_BLACK
            "white" -> IGARECK_WHITE
            else -> return SubscriptionRefresh(error = "Неизвестный набор: $group")
        }
        var added = 0
        var firstError: String? = null
        for (file in files) {
            val url = "https://raw.githack.com/igareck/vpn-configs-for-russia/main/$file"
            val subscription = SubscriptionStore.items.firstOrNull { it.url == url }
                ?: SubscriptionStore.add(url, "igareck · $file")
            val result = refresh(context, subscription.id, IGARECK_PER_SOURCE)
            if (result.error != null) {
                if (firstError == null) firstError = "${file}: ${result.error}"
            } else {
                added += result.added
            }
        }
        schedule(context)
        return SubscriptionRefresh(added = added, error = firstError)
    }

    suspend fun refresh(
        context: Context,
        id: Long,
        maxLinks: Int = MAX_LINKS,
    ): SubscriptionRefresh {
        SubscriptionStore.init(context)
        val subscription = SubscriptionStore.items.firstOrNull { it.id == id }
            ?: return SubscriptionRefresh(error = "Подписка не найдена")
        return try {
            val text = SubscriptionFetcher.fetch(subscription.url)
            val links = SubscriptionFetcher.links(text)
                .filter { link -> supported.any { link.lowercase().startsWith(it) } }
                .distinct()
                .take(maxLinks)
            if (links.isEmpty()) {
                SubscriptionStore.update(id, System.currentTimeMillis(), "В подписке нет ссылок")
                return SubscriptionRefresh(error = "В подписке не найдено поддерживаемых ссылок")
            }
            val parsed = withContext(Dispatchers.IO) {
                links.mapNotNull { link ->
                    val result = XrayBridge.convertShareLinks(link)
                    val outbounds = result.data?.optJSONArray("outbounds")
                        ?: result.data?.optJSONArray("data")
                    if (!result.success || outbounds == null || outbounds.length() == 0) {
                        null
                    } else {
                        profileName(link) to outbounds.toString()
                    }
                }
            }
            if (parsed.isEmpty()) {
                SubscriptionStore.update(id, System.currentTimeMillis(), "Не удалось разобрать профили")
                return SubscriptionRefresh(error = "Не удалось разобрать профили подписки")
            }
            ProfileStore.replaceSource(id, parsed)
            SubscriptionStore.update(id, System.currentTimeMillis(), null)
            SubscriptionRefresh(added = parsed.size)
        } catch (error: kotlinx.coroutines.CancellationException) {
            throw error
        } catch (error: Throwable) {
            val message = error.message ?: "Ошибка загрузки подписки"
            SubscriptionStore.update(id, System.currentTimeMillis(), message)
            SubscriptionRefresh(error = message)
        }
    }

    suspend fun remove(context: Context, id: Long) {
        SubscriptionStore.init(context)
        SubscriptionStore.remove(id)
        ProfileStore.removeSource(id)
        schedule(context)
    }

    suspend fun refreshAll(context: Context, force: Boolean = false): Int {
        SubscriptionStore.init(context)
        var updated = 0
        val now = System.currentTimeMillis()
        for (subscription in SubscriptionStore.items.toList()) {
            val stale = now - subscription.updatedAt > STALE_MS
            if (!force && !stale) continue
            val result = refresh(context, subscription.id)
            if (result.added > 0) updated += result.added
        }
        return updated
    }

    fun schedule(context: Context) {
        runCatching {
            SubscriptionStore.init(context)
            if (SubscriptionStore.items.isEmpty()) {
                WorkManager.getInstance(context).cancelUniqueWork(SYNC_NAME)
                return
            }
            val constraints = Constraints.Builder()
                .setRequiredNetworkType(NetworkType.CONNECTED)
                .build()
            val request = PeriodicWorkRequestBuilder<SubscriptionWorker>(12, TimeUnit.HOURS)
                .setConstraints(constraints)
                .build()
            WorkManager.getInstance(context).enqueueUniquePeriodicWork(
                SYNC_NAME,
                ExistingPeriodicWorkPolicy.KEEP,
                request,
            )
        }
    }

    fun syncNow(context: Context) {
        runCatching {
            SubscriptionStore.init(context)
            if (SubscriptionStore.items.isEmpty()) return
            val request = androidx.work.OneTimeWorkRequestBuilder<SubscriptionWorker>()
                .setConstraints(
                    Constraints.Builder()
                        .setRequiredNetworkType(NetworkType.CONNECTED)
                        .build(),
                )
                .build()
            WorkManager.getInstance(context).enqueueUniqueWork(
                SYNC_NOW_NAME,
                androidx.work.ExistingWorkPolicy.KEEP,
                request,
            )
        }
    }

    private fun nameFor(url: String): String {
        val host = runCatching { java.net.URI(url).host }.getOrNull()
        return host?.takeIf { it.isNotBlank() } ?: "Подписка"
    }

    private fun profileName(link: String): String {
        val encoded = link.substringAfter('#', "")
        val decoded = runCatching {
            URLDecoder.decode(encoded, "UTF-8")
        }.getOrDefault(encoded)
        return decoded.take(60).ifBlank { "Профиль ${ProfileStore.items.size + 1}" }
    }

    private const val STALE_MS = 6 * 60 * 60 * 1000L
}

class SubscriptionWorker(
    context: Context,
    params: WorkerParameters,
) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        return runCatching {
            ProfileStore.init(applicationContext)
            val updated = SubscriptionManager.refreshAll(applicationContext)
            val profiles = ProfileStore.items.toList()
            val needsCheck = updated > 0 ||
                profiles.none { it.checkedAt != null || it.latencyMs != null } ||
                ProfileStore.active?.let { it.checkedAt != null && it.latencyMs == null } == true
            if (needsCheck &&
                profiles.isNotEmpty() &&
                !TunnelState.status.value.running
            ) {
                autoTestProfiles(profiles)
            }
            Result.success()
        }.getOrElse {
            Result.retry()
        }
    }

    private suspend fun autoTestProfiles(profiles: List<Profile>) {
        val configs = profiles.map { profile ->
            JSONObject()
                .put("outbounds", JSONArray(profile.outboundsJson))
                .toString()
        }
        val results = withContext(Dispatchers.IO) {
            XrayBridge.pingBatch(configs)
        }
        withContext(Dispatchers.Main) {
            var bestId: Long? = null
            var bestMs = Long.MAX_VALUE
            profiles.forEachIndexed { index, profile ->
                val result = results.getOrNull(index)
                val ms = result?.takeIf { it.success }?.delayMs
                val error = if (ms == null) {
                    result?.error?.takeIf { it.isNotBlank() } ?: "нет ответа"
                } else {
                    null
                }
                ProfileStore.setCheckResult(profile.id, ms, error)
                if (ms != null && ms < bestMs) {
                    bestMs = ms
                    bestId = profile.id
                }
            }
            bestId?.let { ProfileStore.select(it) }
        }
    }
}
