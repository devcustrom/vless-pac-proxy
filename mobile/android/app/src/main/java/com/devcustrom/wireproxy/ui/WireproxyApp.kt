package com.devcustrom.wireproxy.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Bolt
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.ExpandLess
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.automirrored.filled.List
import androidx.compose.material.icons.filled.PowerSettingsNew
import androidx.compose.material.icons.filled.Security
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.SwapHoriz
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.devcustrom.wireproxy.BuildConfig
import com.devcustrom.wireproxy.core.AppSettings
import com.devcustrom.wireproxy.core.AutoRouteChecker
import com.devcustrom.wireproxy.core.AutoRouteStore
import com.devcustrom.wireproxy.core.ByeDpiStrategyTester
import com.devcustrom.wireproxy.core.DpiStrategyStore
import com.devcustrom.wireproxy.core.ImportBus
import com.devcustrom.wireproxy.core.Profile
import com.devcustrom.wireproxy.core.ProfileStore
import com.devcustrom.wireproxy.core.SubscriptionManager
import com.devcustrom.wireproxy.core.SubscriptionStore
import com.devcustrom.wireproxy.core.TunnelState
import com.devcustrom.wireproxy.core.TunnelStatus
import com.devcustrom.wireproxy.core.InstallResult
import com.devcustrom.wireproxy.core.UpdateManager
import com.devcustrom.wireproxy.core.VpnConfigBuilder
import com.devcustrom.wireproxy.core.WireGuardParser
import com.devcustrom.wireproxy.core.XrayBridge
import com.devcustrom.wireproxy.telegram.TelegramProxyService
import com.devcustrom.wireproxy.telegram.TelegramState
import com.devcustrom.wireproxy.telegram.TelegramStatus
import com.devcustrom.wireproxy.vpn.WireproxyVpnService
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONArray
import org.json.JSONObject
import android.content.Intent
import android.net.Uri
import android.provider.Settings

private enum class Tab(val label: String, val icon: ImageVector) {
    Home("Подключение", Icons.Default.Security),
    Profiles("Профили", Icons.AutoMirrored.Filled.List),
    Settings("Настройки", Icons.Default.Settings),
}

private fun probeCodeText(code: String): String =
    if (code == "000") "нет ответа" else code

private fun profileStatusText(profile: Profile): String = when {
    profile.latencyMs != null -> "${profile.latencyMs} мс · работает"
    profile.checkedAt != null -> "не работает"
    else -> "не проверен"
}

private data class ProfileCheckStats(
    val total: Int,
    val checked: Int,
    val working: Int,
    val rejected: Int,
    val bestMs: Long?,
)

private fun profileCheckStats(profiles: List<Profile>): ProfileCheckStats {
    val checked = profiles.count { it.latencyMs != null || it.checkedAt != null }
    val working = profiles.count { it.latencyMs != null }
    val rejected = profiles.count { it.checkedAt != null && it.latencyMs == null }
    val bestMs = profiles.mapNotNull { it.latencyMs }.minOrNull()
    return ProfileCheckStats(profiles.size, checked, working, rejected, bestMs)
}

private fun profileCheckStatsText(stats: ProfileCheckStats): String {
    if (stats.checked == 0) return "не проверялись (${stats.total} шт.)"
    val unchecked = (stats.total - stats.checked).coerceAtLeast(0)
    val best = stats.bestMs?.let { " · лучший $it мс" } ?: ""
    return "работает ${stats.working} · не работает ${stats.rejected} · " +
        "не проверено $unchecked$best"
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun WireproxyApp(
    vpnPermissionGranted: Boolean,
    onRequestVpnPermission: () -> Unit,
    openUpdates: Boolean = false,
    onUpdatesOpened: () -> Unit = {},
) {
    var tab by rememberSaveable { mutableStateOf(Tab.Home) }
    var checking by remember { mutableStateOf(false) }
    var checkTarget by remember { mutableStateOf<String?>(null) }
    var checkDone by remember { mutableStateOf(0) }
    var checkTotal by remember { mutableStateOf(0) }
    var importingPreset by remember { mutableStateOf(false) }
    var autoChecking by remember { mutableStateOf(false) }
    var autoDone by remember { mutableStateOf(0) }
    var autoTotal by remember { mutableStateOf(0) }
    var refreshingSubscriptions by remember { mutableStateOf(false) }
    val snackbar = remember { SnackbarHostState() }
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val clipboard = LocalClipboardManager.current
    val tunnel by TunnelState.status.collectAsState()
    val telegram by TelegramState.status.collectAsState()

    LaunchedEffect(openUpdates) {
        if (openUpdates) {
            tab = Tab.Settings
            onUpdatesOpened()
            // Notification taps start a fresh process, so the in-memory
            // update state is empty; refresh it instead of showing a blank card.
            scope.launch { UpdateManager.check(context) }
        }
    }

    fun toast(text: String) {
        scope.launch { snackbar.showSnackbar(text) }
    }

    fun importProfile(raw: String) {
        val value = raw.trim()
        if (value.isEmpty()) {
            toast("Вставьте ссылку профиля")
            return
        }
        if (value.length > 1_000_000) {
            toast("Слишком большой профиль")
            return
        }
        scope.launch {
            val isWireGuard = withContext(Dispatchers.IO) { WireGuardParser.isWireGuard(value) }
            val outbounds = if (isWireGuard) {
                runCatching {
                    JSONArray().put(
                        withContext(Dispatchers.IO) { WireGuardParser.buildOutbound(value) },
                    )
                }.getOrElse {
                    toast(it.message ?: "Не удалось разобрать WireGuard")
                    return@launch
                }
            } else {
                val result = withContext(Dispatchers.IO) { XrayBridge.convertShareLinks(value) }
                if (!result.success) {
                    toast(result.error.ifBlank { "Не удалось разобрать профиль" })
                    return@launch
                }
                result.data?.optJSONArray("outbounds")
                    ?: result.data?.optJSONArray("data")
            }
            if (outbounds == null || outbounds.length() == 0) {
                toast("В профиле не найден поддерживаемый outbound")
                return@launch
            }
            val name = if (isWireGuard) {
                "WireGuard ${ProfileStore.items.size + 1}"
            } else {
                android.net.Uri.decode(value.substringAfter('#', ""))
                    .take(60)
                    .ifBlank { "Профиль ${ProfileStore.items.size + 1}" }
            }
            ProfileStore.add(name, outbounds.toString())
            toast("Профиль добавлен: $name")
        }
    }

    fun importSubscription(url: String) {
        if (url.isBlank()) {
            toast("Вставьте URL подписки")
            return
        }
        scope.launch {
            try {
                val result = SubscriptionManager.add(context, url.trim())
                if (result.error != null) {
                    toast("Подписка сохранена, но не обновилась: ${result.error}")
                } else {
                    toast("Из подписки добавлено профилей: ${result.added}")
                }
            } catch (error: Throwable) {
                toast(error.message ?: "Не удалось загрузить подписку")
            }
        }
    }

    fun importPreset(group: String) {
        if (importingPreset) return
        importingPreset = true
        val label = if (group == "black") "BLACK" else "WHITE"
        scope.launch {
            try {
                val result = SubscriptionManager.importPreset(context, group)
                when {
                    result.error != null && result.added > 0 ->
                        toast("$label: добавлено ${result.added}, ошибка: ${result.error}")
                    result.error != null -> toast("$label: ${result.error}")
                    else -> toast("$label: добавлено профилей ${result.added}")
                }
            } catch (error: Throwable) {
                toast(error.message ?: "Не удалось загрузить набор $label")
            } finally {
                importingPreset = false
            }
        }
    }

    fun refreshSubscription(id: Long) {
        scope.launch {
            val result = SubscriptionManager.refresh(context, id)
            if (result.error != null) {
                toast("Не удалось обновить: ${result.error}")
            } else {
                toast("Профилей в подписке: ${result.added}")
            }
        }
    }

    fun removeSubscription(id: Long) {
        scope.launch {
            SubscriptionManager.remove(context, id)
            toast("Подписка удалена")
        }
    }

    fun buildVpnConfig(profile: Profile): String = VpnConfigBuilder.build(
        outbounds = JSONArray(profile.outboundsJson),
        dpi = AppSettings.dpiEnabled,
        directDomains = AppSettings.directDomainList(),
        autoRoutes = AutoRouteStore.routeMap(),
    )

    fun testProfiles(
        profiles: List<Profile> = ProfileStore.items.toList(),
        target: String = "all",
    ) {
        if (autoChecking) {
            toast("Дождитесь окончания проверки авто-маршрутов")
            return
        }
        if (checking) {
            toast("Проверка уже идёт")
            return
        }
        val snapshot = profiles.toList()
        if (snapshot.isEmpty()) {
            toast("Нет профилей для проверки")
            return
        }
        val wasRunning = tunnel.running
        val wasMode = tunnel.mode
        checkDone = 0
        checkTotal = snapshot.size
        checkTarget = target
        checking = true
        scope.launch {
            var paused = false
            try {
                if (wasRunning) {
                    toast("Проверяю профили, VPN временно отключаю…")
                    WireproxyVpnService.stop(context)
                    withTimeoutOrNull(8000) {
                        while (TunnelState.status.value.running) delay(100)
                    }
                    paused = !TunnelState.status.value.running
                    if (!paused) {
                        toast("Не удалось приостановить VPN для проверки")
                        return@launch
                    }
                }
                val configs = snapshot.map { profile ->
                    JSONObject()
                        .put("outbounds", JSONArray(profile.outboundsJson))
                        .toString()
                }
                val results = withContext(Dispatchers.IO) {
                    XrayBridge.pingBatch(configs) { done, total ->
                        android.os.Handler(android.os.Looper.getMainLooper()).post {
                            checkDone = done
                            checkTotal = total
                        }
                    }
                }
                var bestId: Long? = null
                var bestMs = Long.MAX_VALUE
                snapshot.forEachIndexed { index, profile ->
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
                val working = results.count { it.success }
                val rejected = snapshot.size - working
                if (bestId == null) {
                    val firstError = results.firstOrNull { !it.success }?.error.orEmpty()
                    toast(
                        "Рабочих: 0, отбраковано: $rejected" +
                            if (firstError.isNotBlank()) " · $firstError" else "",
                    )
                } else {
                    toast(
                        "Лучший профиль выбран: $working из ${snapshot.size}, $bestMs мс " +
                            "(отбраковано: $rejected)",
                    )
                }
            } catch (error: Throwable) {
                toast(error.message ?: "Не удалось проверить профили")
            } finally {
                checking = false
                checkTarget = null
                checkDone = 0
                checkTotal = 0
                if (paused) {
                    if (wasMode == "dpi") {
                        runCatching {
                            WireproxyVpnService.start(
                                context,
                                VpnConfigBuilder.buildDpiOnly(),
                                dpiOnly = true,
                            )
                        }
                    } else {
                        val profile = ProfileStore.active
                        if (profile != null) {
                            runCatching {
                                WireproxyVpnService.start(context, buildVpnConfig(profile))
                            }
                        }
                    }
                }
            }
        }
    }

    fun refreshAllSubscriptions(auto: Boolean = false) {
        if (refreshingSubscriptions || checking) return
        if (SubscriptionStore.items.isEmpty()) {
            if (!auto) toast("Нет подписок для обновления")
            return
        }
        refreshingSubscriptions = true
        scope.launch {
            try {
                if (!auto) toast("Обновляю все подписки…")
                val updated = SubscriptionManager.refreshAll(context, force = !auto)
                if (updated > 0) {
                    toast(
                        if (auto) "Подписки обновлены автоматически: $updated"
                        else "Подписки обновлены: $updated",
                    )
                } else if (!auto) {
                    toast("Подписки уже актуальны")
                }
                val profiles = ProfileStore.items
                val needsCheck = !auto ||
                    updated > 0 ||
                    profiles.none { it.checkedAt != null || it.latencyMs != null } ||
                    ProfileStore.active?.let { it.checkedAt != null && it.latencyMs == null } == true
                if (needsCheck && profiles.isNotEmpty()) {
                    testProfiles(target = "all")
                }
            } catch (error: Throwable) {
                toast(error.message ?: "Не удалось обновить подписки")
            } finally {
                refreshingSubscriptions = false
            }
        }
    }

    fun toggleTelegram() {
        if (telegram.running) {
            TelegramProxyService.stop(context)
            toast("Останавливаю Telegram-прокси…")
        } else {
            runCatching { TelegramProxyService.start(context, AppSettings.dpiEnabled) }
                .onSuccess {
                    toast(
                        if (AppSettings.dpiEnabled) {
                            "Запускаю прокси с обходом DPI…"
                        } else {
                            "Запускаю Telegram-прокси…"
                        },
                    )
                }
                .onFailure { toast(it.message ?: "Не удалось запустить прокси") }
        }
    }

    fun toggleVpn() {
        if (tunnel.running && tunnel.mode == "vpn") {
            WireproxyVpnService.stop(context)
            return
        }
        if (autoChecking) {
            toast("Проверяю авто-маршруты, подождите…")
            return
        }
        if (checking) {
            toast("Проверяю профили, подождите…")
            return
        }
        val profile = ProfileStore.active
        if (profile == null) {
            toast("Сначала импортируйте VPN-профиль")
            tab = Tab.Profiles
            return
        }
        if (!vpnPermissionGranted) {
            onRequestVpnPermission()
            toast("Подтвердите разрешение VPN и нажмите ещё раз")
            return
        }
        val switching = tunnel.running && tunnel.mode == "dpi"
        runCatching {
            WireproxyVpnService.start(context, buildVpnConfig(profile))
        }.onSuccess {
            toast(
                if (switching) "Переключаю на VPN: ${profile.name}…"
                else "Подключаю ${profile.name}…",
            )
        }.onFailure {
            toast(it.message ?: "Не удалось запустить VPN")
        }
    }

    fun toggleDpiOnly() {
        if (tunnel.running && tunnel.mode == "dpi") {
            WireproxyVpnService.stop(context)
            toast("Выключаю DPI-обход")
            return
        }
        if (autoChecking) {
            toast("Проверяю авто-маршруты, подождите…")
            return
        }
        if (checking) {
            toast("Проверяю профили, подождите…")
            return
        }
        if (!vpnPermissionGranted) {
            onRequestVpnPermission()
            toast("Подтвердите разрешение VPN (локальный туннель) и нажмите ещё раз")
            return
        }
        if (!AppSettings.dpiEnabled) AppSettings.updateDpi(true)
        val switching = tunnel.running && tunnel.mode == "vpn"
        runCatching {
            WireproxyVpnService.start(
                context,
                VpnConfigBuilder.buildDpiOnly(),
                dpiOnly = true,
            )
        }.onSuccess {
            toast(
                if (switching) "Переключаю на DPI-обход без VPN…"
                else "Запускаю DPI-обход без VPN…",
            )
        }.onFailure {
            toast(it.message ?: "Не удалось запустить DPI-обход")
        }
    }

    fun restartTunnelForSettings(): Boolean {
        if (!tunnel.running) return false
        if (tunnel.mode == "dpi") {
            WireproxyVpnService.restart(
                context,
                VpnConfigBuilder.buildDpiOnly(),
                dpiOnly = true,
            )
            return true
        }
        val profile = ProfileStore.active
        if (profile == null) {
            toast("Активный VPN-профиль не выбран")
            return false
        }
        WireproxyVpnService.restart(context, buildVpnConfig(profile))
        return true
    }

    fun checkAutoRoutes() {
        if (autoChecking) return
        if (tunnel.running && tunnel.mode == "dpi") {
            toast("Авто-маршруты требуют VPN-профиль: выключите DPI-обход или включите VPN")
            return
        }
        val profile = ProfileStore.active
        if (profile == null) {
            toast("Сначала импортируйте VPN-профиль")
            tab = Tab.Profiles
            return
        }
        val domains = AutoRouteStore.domains()
        if (domains.isEmpty()) {
            toast("Добавьте домены в авто-маршруты")
            return
        }
        autoChecking = true
        autoDone = 0
        autoTotal = domains.size
        scope.launch {
            try {
                val before = AutoRouteStore.routeMap()
                val checked = AutoRouteChecker.checkAll(context, profile) { done, total ->
                    autoDone = done
                    autoTotal = total
                }
                val changed = before != AutoRouteStore.routeMap()
                val restarted = changed && restartTunnelForSettings()
                val direct = AutoRouteStore.decisions.values.count { it.route == "direct" }
                toast(
                    "Авто-маршруты: $checked доменов, напрямую $direct" +
                        if (restarted) ", перезапускаю VPN…" else "",
                )
            } catch (error: Throwable) {
                toast(error.message ?: "Не удалось проверить авто-маршруты")
            } finally {
                autoChecking = false
                autoDone = 0
                autoTotal = 0
            }
        }
    }

    LaunchedEffect(Unit) {
        scope.launch {
            runCatching { DpiStrategyStore.refreshIfStale(context) }
        }
        if (SubscriptionStore.items.isNotEmpty()) {
            refreshAllSubscriptions(auto = true)
        } else if (!autoChecking &&
            !(tunnel.running && tunnel.mode == "dpi") &&
            ProfileStore.active != null &&
            AutoRouteStore.domains().isNotEmpty() &&
            AutoRouteStore.hasStale()
        ) {
            checkAutoRoutes()
        }
    }

    fun restartTelegramForDpi() {
        if (!telegram.running) return
        TelegramProxyService.stop(context)
        scope.launch {
            kotlinx.coroutines.delay(700)
            runCatching { TelegramProxyService.start(context, AppSettings.dpiEnabled) }
                .onSuccess { toast("Telegram-прокси перезапущен с новыми настройками DPI") }
                .onFailure { toast(it.message ?: "Не удалось перезапустить Telegram-прокси") }
        }
    }

    fun setDpi(enabled: Boolean) {
        AppSettings.updateDpi(enabled)
        val wasDpiOnly = tunnel.running && tunnel.mode == "dpi"
        if (!enabled && wasDpiOnly) {
            WireproxyVpnService.stop(context)
            toast("DPI-обход выключен")
        } else {
            val restarted = restartTunnelForSettings()
            if (restarted) {
                toast("Перезапускаю туннель с обходом DPI: ${if (enabled) "вкл" else "выкл"}")
            }
        }
        restartTelegramForDpi()
    }

    fun setDpiMode(mode: String) {
        AppSettings.updateDpiMode(mode)
        val restarted = restartTunnelForSettings()
        restartTelegramForDpi()
        if (restarted) {
            toast("Перезапускаю туннель со стратегией ByeDPI: ${DpiStrategyStore.nameFor(mode)}")
        }
    }

    fun addYoutubeDpiPreset() {
        val preset = VpnConfigBuilder.YOUTUBE_DOMAINS
        val existing = AppSettings.directDomainList().toMutableList()
        val known = existing.map { it.lowercase() }.toMutableSet()
        var added = 0
        for (domain in preset) {
            if (known.add(domain)) {
                existing += domain
                added += 1
            }
        }
        AppSettings.updateDirectDomains(existing.joinToString("\n"))
        val dpiWas = AppSettings.dpiEnabled
        if (!dpiWas) AppSettings.updateDpi(true)
        if (telegram.running && !dpiWas) restartTelegramForDpi()
        if (tunnel.running) {
            if (!restartTunnelForSettings()) return
            toast(
                "YouTube: добавлено $added доменов, стратегия " +
                    "${DpiStrategyStore.nameFor(AppSettings.dpiMode)}, перезапускаю туннель…",
            )
        } else {
            if (!vpnPermissionGranted) {
                onRequestVpnPermission()
                toast("Подтвердите разрешение VPN и нажмите «YouTube через DPI» ещё раз")
                return
            }
            val profile = ProfileStore.active
            if (profile != null) {
                runCatching {
                    WireproxyVpnService.start(context, buildVpnConfig(profile))
                }.onSuccess {
                    toast("YouTube через DPI: добавлено $added доменов, запускаю VPN…")
                }.onFailure {
                    toast(it.message ?: "Не удалось запустить VPN")
                }
            } else {
                runCatching {
                    WireproxyVpnService.start(
                        context,
                        VpnConfigBuilder.buildDpiOnly(),
                        dpiOnly = true,
                    )
                }.onSuccess {
                    toast("YouTube через DPI: добавлено $added доменов, запускаю DPI-обход без VPN…")
                }.onFailure {
                    toast(it.message ?: "Не удалось запустить DPI-обход")
                }
            }
        }
    }

    fun openTelegram(link: String) {
        if (link.isBlank()) {
            toast("Сначала запустите Telegram-прокси")
            return
        }
        runCatching {
            context.startActivity(
                Intent(Intent.ACTION_VIEW, Uri.parse(link))
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            )
        }.onFailure {
            toast("Telegram не найден. Скопируйте ссылку и вставьте её в Telegram")
        }
    }

    fun copyTelegramLink(link: String) {
        if (link.isBlank()) {
            toast("Сначала запустите Telegram-прокси")
            return
        }
        clipboard.setText(AnnotatedString(link))
        toast("Ссылка скопирована")
    }

    LaunchedEffect(ImportBus.pending) {
        val link = ImportBus.pending ?: return@LaunchedEffect
        ImportBus.clear()
        tab = Tab.Profiles
        importProfile(link)
    }

    Scaffold(
        contentWindowInsets = WindowInsets.safeDrawing,
        snackbarHost = { SnackbarHost(snackbar) },
        topBar = {
            TopAppBar(
                title = {
                    Column {
                        Text("Wireproxy", fontWeight = FontWeight.SemiBold)
                        Text(
                            "VPN · Telegram · DPI bypass",
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                },
            )
        },
        bottomBar = {
            NavigationBar {
                Tab.entries.forEach { item ->
                    NavigationBarItem(
                        selected = tab == item,
                        onClick = { tab = item },
                        icon = { Icon(item.icon, contentDescription = item.label) },
                        label = { Text(item.label) },
                    )
                }
            }
        },
    ) { padding ->
        Column(
            Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            when (tab) {
                Tab.Home -> HomeScreen(
                    dpiEnabled = AppSettings.dpiEnabled,
                    onDpi = ::setDpi,
                    vpnPermissionGranted = vpnPermissionGranted,
                    tunnel = tunnel,
                    telegram = telegram,
                    profileName = ProfileStore.active?.name,
                    onCheckXray = {
                        scope.launch { snackbar.showSnackbar("Xray: ${XrayBridge.version()}") }
                    },
                    onToggleVpn = ::toggleVpn,
                    onToggleDpiOnly = ::toggleDpiOnly,
                    onToggleTelegram = ::toggleTelegram,
                    onYoutubeDpi = ::addYoutubeDpiPreset,
                    onOpenTelegram = { openTelegram(telegram.link) },
                    onCopyTelegramLink = { copyTelegramLink(telegram.link) },
                )
                Tab.Profiles -> ProfilesScreen(
                    onImport = ::importProfile,
                    onSubscription = ::importSubscription,
                    onRefreshSubscription = ::refreshSubscription,
                    onRemoveSubscription = ::removeSubscription,
                    refreshingAll = refreshingSubscriptions,
                    onRefreshAllSubscriptions = { refreshAllSubscriptions() },
                    onTestAll = { testProfiles(target = "all") },
                    onTestSubscription = { id ->
                        testProfiles(
                            ProfileStore.items.filter { it.sourceId == id },
                            target = "sub:$id",
                        )
                    },
                    onTestManual = {
                        val sourceIds = SubscriptionStore.items.map { it.id }.toSet()
                        testProfiles(
                            ProfileStore.items.filter {
                                it.sourceId == null || it.sourceId !in sourceIds
                            },
                            target = "manual",
                        )
                    },
                    onImportPreset = ::importPreset,
                    importingPreset = importingPreset,
                    checking = checking,
                    checkTarget = checkTarget,
                    checkDone = checkDone,
                    checkTotal = checkTotal,
                )
                Tab.Settings -> SettingsScreen(
                    dpiEnabled = AppSettings.dpiEnabled,
                    onDpi = ::setDpi,
                    onDpiMode = ::setDpiMode,
                    onYoutubeDpi = ::addYoutubeDpiPreset,
                    dpiOnlyRunning = tunnel.running && tunnel.mode == "dpi",
                    onToggleDpiOnly = ::toggleDpiOnly,
                    autoChecking = autoChecking,
                    autoDone = autoDone,
                    autoTotal = autoTotal,
                    onCheckAutoRoutes = ::checkAutoRoutes,
                )
            }
        }
    }
}

@Composable
private fun HomeScreen(
    dpiEnabled: Boolean,
    onDpi: (Boolean) -> Unit,
    vpnPermissionGranted: Boolean,
    tunnel: TunnelStatus,
    telegram: TelegramStatus,
    profileName: String?,
    onCheckXray: () -> Unit,
    onToggleVpn: () -> Unit,
    onToggleDpiOnly: () -> Unit,
    onToggleTelegram: () -> Unit,
    onYoutubeDpi: () -> Unit,
    onOpenTelegram: () -> Unit,
    onCopyTelegramLink: () -> Unit,
) {
    val vpnActive = tunnel.running && tunnel.mode != "dpi"
    val dpiOnlyActive = tunnel.running && tunnel.mode == "dpi"
    Card(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(28.dp),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.45f),
        ),
    ) {
        Column(
            modifier = Modifier.padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    Icons.Default.Security,
                    contentDescription = null,
                    modifier = Modifier.size(30.dp),
                    tint = MaterialTheme.colorScheme.primary,
                )
                Spacer(Modifier.size(10.dp))
                Column(Modifier.weight(1f)) {
                    Text(
                        if (vpnActive) "VPN включён" else "VPN выключен",
                        style = MaterialTheme.typography.titleLarge,
                    )
                    Text(
                        if (vpnActive || dpiOnlyActive) tunnel.message
                        else "Весь трафик телефона пойдёт через выбранный профиль",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            Text(
                profileName?.let { "Профиль: $it" } ?: "Профиль ещё не выбран",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (!tunnel.running && !vpnPermissionGranted) {
                Text(
                    "Android попросит разрешение VPN при первом включении",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            Button(
                onClick = onToggleVpn,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(56.dp),
                shape = RoundedCornerShape(16.dp),
            ) {
                Icon(Icons.Default.PowerSettingsNew, contentDescription = null)
                Spacer(Modifier.size(10.dp))
                Text(
                    if (vpnActive) "Отключить VPN" else "Подключить VPN",
                    style = MaterialTheme.typography.titleMedium,
                )
            }
        }
    }

    Card(modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(Icons.Default.Bolt, contentDescription = null, tint = MaterialTheme.colorScheme.tertiary)
                Spacer(Modifier.size(12.dp))
                Column(Modifier.weight(1f)) {
                    Text("Обход DPI", fontWeight = FontWeight.Medium)
                    val directCount = AppSettings.directDomainList().size
                    Text(
                        when {
                            dpiOnlyActive -> "DPI-обход без VPN: YouTube и домены из списка через ByeDPI"
                            !dpiEnabled -> "Выключен"
                            directCount > 0 ->
                                "VPN: TLS-фрагмент для $directCount доменов напрямую · Telegram: ByeDPI"
                            else ->
                                "VPN: добавьте «Домены напрямую» · Telegram: ByeDPI"
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Switch(checked = dpiEnabled, onCheckedChange = onDpi)
            }
            Text(
                "Стратегия ByeDPI: ${DpiStrategyStore.nameFor(AppSettings.dpiMode)}",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Button(
                onClick = onYoutubeDpi,
                modifier = Modifier.fillMaxWidth(),
                colors = androidx.compose.material3.ButtonDefaults.outlinedButtonColors(),
            ) {
                Text("YouTube через DPI")
            }
            Button(
                onClick = onToggleDpiOnly,
                modifier = Modifier.fillMaxWidth(),
                colors = androidx.compose.material3.ButtonDefaults.outlinedButtonColors(),
            ) {
                Text(
                    if (dpiOnlyActive) "Выключить DPI без VPN"
                    else "Включить DPI без VPN",
                )
            }
            Text(
                "DPI без VPN работает без профиля: YouTube и домены из списка идут через ByeDPI, " +
                    "остальное напрямую, QUIC блокируется.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }

    Card(modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    Icons.Default.Bolt,
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.primary,
                )
                Spacer(Modifier.size(8.dp))
                Column(Modifier.weight(1f)) {
                    Text("Telegram-прокси", fontWeight = FontWeight.Medium)
                    Text(
                        if (telegram.running) "Запущен" else "Выключен",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            if (telegram.running) {
                val port = if (telegram.port > 0) telegram.port else 1443
                Text(
                    "127.0.0.1:$port · клиентов: ${telegram.clients} · " +
                        "${formatBytes(telegram.bytesUp)} ↑ / ${formatBytes(telegram.bytesDown)} ↓",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                if (telegram.message.isNotBlank()) {
                    Text(
                        telegram.message,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            } else if (telegram.message.isNotBlank() &&
                telegram.message != "Telegram-прокси выключен"
            ) {
                Text(
                    telegram.message,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                )
            }
            Text(
                "Можно включать вместе с VPN: сначала напрямую, при неудаче — через VPN.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Button(
                onClick = onToggleTelegram,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(52.dp),
                shape = RoundedCornerShape(16.dp),
            ) {
                Icon(Icons.Default.PowerSettingsNew, contentDescription = null)
                Spacer(Modifier.size(10.dp))
                Text(
                    if (telegram.running) "Остановить Telegram-прокси" else "Запустить Telegram-прокси",
                    style = MaterialTheme.typography.titleMedium,
                )
            }
            if (telegram.running) {
                Button(
                    onClick = onOpenTelegram,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text("Открыть в Telegram")
                }
                Button(
                    onClick = onCopyTelegramLink,
                    modifier = Modifier.fillMaxWidth(),
                    colors = androidx.compose.material3.ButtonDefaults.outlinedButtonColors(),
                ) {
                    Text("Скопировать ссылку")
                }
                Text(
                    "Секрет: ${telegram.link.substringAfter("secret=", "").take(6)}… " +
                        "(хранится в Android Keystore)",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
    }

    Card(modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text("Что уже готово", fontWeight = FontWeight.Medium)
            Text(
                "• профили: VLESS/VMess/Trojan/SS/Outline, WireGuard, подписки\n" +
                    "• полный VPN через Xray и hev-socks5-tunnel\n" +
                    "• Telegram-only MTProto/WSS-прокси на 127.0.0.1\n" +
                    "• ByeDPI без root и автовыбор быстрейшего профиля",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Button(
                onClick = onCheckXray,
                colors = androidx.compose.material3.ButtonDefaults.outlinedButtonColors(),
            ) {
                Text("Проверить Xray-core")
            }
        }
    }
}

private fun formatBytes(value: Long): String {
    if (value < 1024) return "$value Б"
    var size = value.toDouble()
    for (unit in listOf("КБ", "МБ", "ГБ")) {
        size /= 1024
        if (size < 1024) return "%.1f %s".format(size, unit)
    }
    return "%.1f ТБ".format(size / 1024)
}

private fun formatTime(timestamp: Long): String =
    java.text.SimpleDateFormat("dd.MM HH:mm", java.util.Locale.getDefault())
        .format(java.util.Date(timestamp))

@Composable
private fun ProfilesScreen(
    onImport: (String) -> Unit,
    onSubscription: (String) -> Unit,
    onRefreshSubscription: (Long) -> Unit,
    onRemoveSubscription: (Long) -> Unit,
    refreshingAll: Boolean,
    onRefreshAllSubscriptions: () -> Unit,
    onTestAll: () -> Unit,
    onTestSubscription: (Long) -> Unit,
    onTestManual: () -> Unit,
    onImportPreset: (String) -> Unit,
    importingPreset: Boolean,
    checking: Boolean,
    checkTarget: String?,
    checkDone: Int,
    checkTotal: Int,
) {
    var link by rememberSaveable { mutableStateOf("") }
    var subscription by rememberSaveable { mutableStateOf("") }
    val allChecking = checking && checkTarget == "all"
    val profiles = ProfileStore.items
    val allStats = profileCheckStats(profiles)
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text("Профили", style = MaterialTheme.typography.titleLarge)
            Text(
                "Вставьте vless://, vmess://, trojan://, ss://, " +
                    "WireGuard [Interface]/[Peer] или ссылку подписки.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            OutlinedTextField(
                value = link,
                onValueChange = { link = it },
                modifier = Modifier.fillMaxWidth(),
                label = { Text("Ссылка профиля") },
                placeholder = { Text("vless://…") },
                minLines = 2,
                maxLines = 4,
            )
            Button(
                onClick = {
                    onImport(link)
                    link = ""
                },
                enabled = link.isNotBlank(),
            ) {
                Text("Импортировать")
            }
            OutlinedTextField(
                value = subscription,
                onValueChange = { subscription = it },
                modifier = Modifier.fillMaxWidth(),
                label = { Text("URL подписки") },
                placeholder = { Text("https://…/subscription.txt") },
                singleLine = true,
            )
            Button(
                onClick = {
                    onSubscription(subscription)
                    subscription = ""
                },
                enabled = subscription.isNotBlank(),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("Добавить подписку")
            }
            Text(
                "Готовые наборы igareck/vpn-configs-for-russia",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Button(
                onClick = { onImportPreset("black") },
                enabled = !importingPreset,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(if (importingPreset) "Загружаю наборы…" else "Добавить BLACK")
            }
            Button(
                onClick = { onImportPreset("white") },
                enabled = !importingPreset,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("Добавить WHITE (CIDR/SNI)")
            }
            Button(
                onClick = onRefreshAllSubscriptions,
                enabled = !refreshingAll && !checking && SubscriptionStore.items.isNotEmpty(),
                modifier = Modifier.fillMaxWidth(),
                colors = androidx.compose.material3.ButtonDefaults.outlinedButtonColors(),
            ) {
                Text(if (refreshingAll) "Обновляю все подписки…" else "Обновить все подписки")
            }
            Button(
                onClick = onTestAll,
                enabled = !checking && ProfileStore.items.isNotEmpty(),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(
                    if (allChecking) {
                        if (checkTotal > 0) "Проверяю… $checkDone из $checkTotal" else "Проверяю…"
                    } else {
                        "Проверить все и выбрать лучший"
                    },
                )
            }
            if (allChecking && checkTotal > 0) {
                LinearProgressIndicator(
                    progress = { checkDone.toFloat() / checkTotal.toFloat() },
                    modifier = Modifier.fillMaxWidth(),
                )
                Text(
                    "Проверено $checkDone из $checkTotal",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            Text(
                "Статус профилей: ${profileCheckStatsText(allStats)}",
                style = MaterialTheme.typography.bodySmall,
                color = when {
                    allStats.checked == 0 -> MaterialTheme.colorScheme.onSurfaceVariant
                    allStats.working == 0 -> MaterialTheme.colorScheme.error
                    else -> MaterialTheme.colorScheme.primary
                },
                maxLines = 3,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }

    val subscriptions = SubscriptionStore.items
    val sourceIds = subscriptions.map { it.id }.toSet()
    val manualProfiles = profiles.filter { it.sourceId == null || it.sourceId !in sourceIds }
    val nameCounts = subscriptions.groupingBy { it.name }.eachCount()
    val previewLimit = 8

    subscriptions.forEach { subscription ->
        val subProfiles = profiles.filter { it.sourceId == subscription.id }
        val active = subProfiles.firstOrNull { it.id == ProfileStore.activeId }
        val title = if ((nameCounts[subscription.name] ?: 0) > 1) {
            "${subscription.name} #${subscription.id}"
        } else {
            subscription.name
        }
        var expanded by rememberSaveable("expanded-${subscription.id}") {
            mutableStateOf(false)
        }
        var showAll by rememberSaveable("all-${subscription.id}") {
            mutableStateOf(false)
        }
        val subStats = profileCheckStats(subProfiles)
        val subChecking = checking && checkTarget == "sub:${subscription.id}"
        Card(modifier = Modifier.fillMaxWidth()) {
            Column(Modifier.padding(12.dp)) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable { expanded = !expanded }
                        .padding(vertical = 2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            title,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            "${subProfiles.size} профилей · " + (
                                subscription.lastError
                                    ?: if (subscription.updatedAt > 0) {
                                        "обновлено ${formatTime(subscription.updatedAt)}"
                                    } else {
                                        "ещё не обновлялась"
                                    }
                                ),
                            style = MaterialTheme.typography.bodySmall,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            color = if (subscription.lastError != null) {
                                MaterialTheme.colorScheme.error
                            } else {
                                MaterialTheme.colorScheme.onSurfaceVariant
                            },
                        )
                        active?.let { profile ->
                            Text(
                                "Выбран: ${profile.name} · ${profileStatusText(profile)}",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.primary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        Text(
                            profileCheckStatsText(subStats),
                            style = MaterialTheme.typography.bodySmall,
                            color = when {
                                subStats.checked == 0 -> MaterialTheme.colorScheme.onSurfaceVariant
                                subStats.working == 0 -> MaterialTheme.colorScheme.error
                                else -> MaterialTheme.colorScheme.primary
                            },
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Icon(
                        if (expanded) Icons.Default.ExpandLess else Icons.Default.ExpandMore,
                        contentDescription = if (expanded) "Свернуть" else "Развернуть",
                    )
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    TextButton(
                        onClick = { onRefreshSubscription(subscription.id) },
                    ) {
                        Text("Обновить")
                    }
                    TextButton(
                        onClick = { onTestSubscription(subscription.id) },
                        enabled = !checking && subProfiles.isNotEmpty(),
                    ) {
                        Text(
                            if (subChecking) {
                                if (checkTotal > 0) {
                                    "Проверяю… $checkDone/$checkTotal"
                                } else {
                                    "Проверяю…"
                                }
                            } else {
                                "Проверить"
                            },
                        )
                    }
                    Spacer(Modifier.weight(1f))
                    IconButton(onClick = { onRemoveSubscription(subscription.id) }) {
                        Icon(Icons.Default.Delete, contentDescription = "Удалить подписку")
                    }
                }
                if (subChecking && checkTotal > 0) {
                    LinearProgressIndicator(
                        progress = { checkDone.toFloat() / checkTotal.toFloat() },
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 8.dp),
                    )
                    Text(
                        "Проверено $checkDone из $checkTotal",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 8.dp),
                    )
                }
                if (subProfiles.isEmpty()) {
                    Text(
                        "Профилей нет — нажмите «Обновить»",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                    )
                } else if (expanded) {
                    val shown = if (showAll) subProfiles else subProfiles.take(previewLimit)
                    shown.forEach { profile -> ProfileRow(profile) }
                    if (subProfiles.size > previewLimit) {
                        TextButton(
                            onClick = { showAll = !showAll },
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text(
                                if (showAll) {
                                    "Свернуть список"
                                } else {
                                    "Показать ещё ${subProfiles.size - previewLimit}"
                                },
                            )
                        }
                    }
                }
            }
        }
    }

    if (manualProfiles.isNotEmpty()) {
        val manualActive = manualProfiles.firstOrNull { it.id == ProfileStore.activeId }
        val manualStats = profileCheckStats(manualProfiles)
        val manualChecking = checking && checkTarget == "manual"
        var manualExpanded by rememberSaveable("manual-expanded") { mutableStateOf(true) }
        var manualShowAll by rememberSaveable("manual-all") { mutableStateOf(false) }
        Card(modifier = Modifier.fillMaxWidth()) {
            Column(Modifier.padding(12.dp)) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable { manualExpanded = !manualExpanded }
                        .padding(vertical = 2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f)) {
                        Text("Ручные профили", fontWeight = FontWeight.Medium)
                        Text(
                            "${manualProfiles.size} профилей",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        manualActive?.let { profile ->
                            Text(
                                "Выбран: ${profile.name} · ${profileStatusText(profile)}",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.primary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        Text(
                            profileCheckStatsText(manualStats),
                            style = MaterialTheme.typography.bodySmall,
                            color = when {
                                manualStats.checked == 0 -> MaterialTheme.colorScheme.onSurfaceVariant
                                manualStats.working == 0 -> MaterialTheme.colorScheme.error
                                else -> MaterialTheme.colorScheme.primary
                            },
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Icon(
                        if (manualExpanded) Icons.Default.ExpandLess else Icons.Default.ExpandMore,
                        contentDescription = if (manualExpanded) "Свернуть" else "Развернуть",
                    )
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    TextButton(
                        onClick = onTestManual,
                        enabled = !checking && manualProfiles.isNotEmpty(),
                    ) {
                        Text(
                            if (manualChecking) {
                                if (checkTotal > 0) {
                                    "Проверяю… $checkDone/$checkTotal"
                                } else {
                                    "Проверяю…"
                                }
                            } else {
                                "Проверить"
                            },
                        )
                    }
                }
                if (manualChecking && checkTotal > 0) {
                    LinearProgressIndicator(
                        progress = { checkDone.toFloat() / checkTotal.toFloat() },
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 8.dp),
                    )
                    Text(
                        "Проверено $checkDone из $checkTotal",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 8.dp),
                    )
                }
                if (manualExpanded) {
                    val shown = if (manualShowAll) manualProfiles else manualProfiles.take(previewLimit)
                    shown.forEach { profile -> ProfileRow(profile) }
                    if (manualProfiles.size > previewLimit) {
                        TextButton(
                            onClick = { manualShowAll = !manualShowAll },
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text(
                                if (manualShowAll) {
                                    "Свернуть список"
                                } else {
                                    "Показать ещё ${manualProfiles.size - previewLimit}"
                                },
                            )
                        }
                    }
                }
            }
        }
    }

    if (profiles.isEmpty()) {
        Text(
            "Профилей пока нет",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun ProfileRow(profile: Profile) {
    val latency = profile.latencyMs
    val rejected = profile.checkedAt != null && latency == null
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 1.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        RadioButton(
            selected = ProfileStore.activeId == profile.id,
            onClick = { ProfileStore.select(profile.id) },
        )
        Column(Modifier.weight(1f)) {
            Text(
                profile.name,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (rejected) {
                Text(
                    "✗ " + (profile.lastError?.takeIf { it.isNotBlank() } ?: "проверка не прошла"),
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.error,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        Spacer(Modifier.size(6.dp))
        val badgeColor = when {
            latency != null -> MaterialTheme.colorScheme.primary
            rejected -> MaterialTheme.colorScheme.error
            else -> MaterialTheme.colorScheme.onSurfaceVariant
        }
        val badgeBackground = when {
            latency != null -> MaterialTheme.colorScheme.primary.copy(alpha = 0.12f)
            rejected -> MaterialTheme.colorScheme.error.copy(alpha = 0.12f)
            else -> MaterialTheme.colorScheme.surfaceVariant
        }
        Text(
            when {
                latency != null -> "✓ $latency мс"
                rejected -> "✗ не работает"
                else -> "не проверен"
            },
            style = MaterialTheme.typography.labelSmall,
            color = badgeColor,
            modifier = Modifier
                .background(badgeBackground, RoundedCornerShape(6.dp))
                .padding(horizontal = 6.dp, vertical = 2.dp),
        )
        IconButton(onClick = { ProfileStore.remove(profile.id) }) {
            Icon(Icons.Default.Delete, contentDescription = "Удалить профиль")
        }
    }
}

@Composable
private fun SettingsScreen(
    dpiEnabled: Boolean,
    onDpi: (Boolean) -> Unit,
    onDpiMode: (String) -> Unit,
    onYoutubeDpi: () -> Unit,
    dpiOnlyRunning: Boolean,
    onToggleDpiOnly: () -> Unit,
    autoChecking: Boolean,
    autoDone: Int,
    autoTotal: Int,
    onCheckAutoRoutes: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val update by UpdateManager.state.collectAsState()
    var showApps by remember { mutableStateOf(false) }
    var strategyRefreshing by remember { mutableStateOf(false) }
    var strategyTesting by remember { mutableStateOf(false) }
    var strategyStatus by remember { mutableStateOf("") }
    val autoDomains = AutoRouteStore.domains()
    val strategies = DpiStrategyStore.items
    fun toast(text: String) {
        android.widget.Toast.makeText(context, text, android.widget.Toast.LENGTH_LONG).show()
    }
    fun refreshStrategies() {
        if (strategyRefreshing || strategyTesting) return
        strategyRefreshing = true
        strategyStatus = "Обновляю список стратегий из Zaprett…"
        scope.launch {
            try {
                val count = DpiStrategyStore.refresh(context)
                toast("Загружено стратегий: $count")
            } catch (error: Throwable) {
                toast("Не удалось обновить стратегии: ${error.message}")
            } finally {
                strategyRefreshing = false
                strategyStatus = ""
            }
        }
    }
    fun autoSelectStrategy() {
        if (strategyRefreshing || strategyTesting) return
        scope.launch {
            strategyRefreshing = true
            strategyStatus = "Обновляю список стратегий из Zaprett…"
            runCatching { DpiStrategyStore.refresh(context) }
                .onFailure { toast("Список не обновился: ${it.message}") }
            strategyRefreshing = false
            if (DpiStrategyStore.items.isEmpty()) {
                strategyStatus = ""
                toast("Нет стратегий для проверки")
                return@launch
            }
            strategyTesting = true
            strategyStatus = "Проверяю стратегии…"
            try {
                val best = ByeDpiStrategyTester.testAll(context) { done, total, id ->
                    strategyStatus = "Проверяю $done из $total: $id"
                }
                if (best != null) {
                    onDpiMode(best)
                    toast("Выбрана стратегия: ${DpiStrategyStore.nameFor(best)}")
                } else {
                    toast("Ни одна стратегия не ответила на YouTube")
                }
            } catch (error: Throwable) {
                toast(error.message ?: "Не удалось подобрать стратегию")
            } finally {
                strategyTesting = false
                strategyStatus = ""
            }
        }
    }
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text("Обновления", style = MaterialTheme.typography.titleLarge)
            Text(
                "Установлено: ${UpdateManager.currentVersion}",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            update.available?.let { available ->
                Text(
                    "Доступна версия ${available.version}",
                    fontWeight = FontWeight.Medium,
                )
                if (available.notes.isNotBlank()) {
                    Text(
                        available.notes.take(400),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            if (update.message.isNotBlank()) {
                Text(
                    update.message,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            update.error?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                )
            }
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Button(
                    onClick = { scope.launch { UpdateManager.check(context) } },
                    enabled = !update.checking && !update.downloading,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(if (update.checking) "Проверяю…" else "Проверить обновления")
                }
                if (update.available != null) {
                    Button(
                        onClick = {
                            scope.launch {
                                when (val result = UpdateManager.downloadAndInstall(context)) {
                                    InstallResult.Started -> toast("Открыт установщик Android")
                                    InstallResult.NeedsPermission ->
                                        toast("Разрешите установку из этого приложения и повторите")
                                    is InstallResult.Failed -> toast(result.message)
                                }
                            }
                        },
                        enabled = !update.checking && !update.downloading,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            if (update.downloading) {
                                if (update.progress >= 0) "Скачивание ${update.progress}%" else "Скачивание…"
                            } else {
                                "Скачать и установить"
                            },
                        )
                    }
                }
            }
        }
    }
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text("Настройки", style = MaterialTheme.typography.titleLarge)
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("Обход DPI")
                    Text(
                        "В VPN — TLS-фрагментация доменов напрямую; в Telegram — ByeDPI для TCP-fallback",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Switch(checked = dpiEnabled, onCheckedChange = onDpi)
            }
            if (dpiEnabled && AppSettings.directDomainList().isEmpty()) {
                Text(
                    "В VPN обход DPI применяется только к «Доменам напрямую». Список пуст — " +
                        "в VPN тумблер пока ни на что не влияет; в Telegram он включает ByeDPI.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                )
            }
            Text("Стратегия ByeDPI", fontWeight = FontWeight.Medium)
            Text(
                "Выбрана: ${DpiStrategyStore.nameFor(AppSettings.dpiMode)} · " +
                    "стратегий: ${strategies.size}",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Button(
                    onClick = ::autoSelectStrategy,
                    enabled = !strategyRefreshing && !strategyTesting && dpiEnabled,
                    modifier = Modifier.weight(1f),
                ) {
                    Text(if (strategyTesting) "Подбираю…" else "Подобрать лучшую")
                }
                Button(
                    onClick = ::refreshStrategies,
                    enabled = !strategyRefreshing && !strategyTesting,
                    modifier = Modifier.weight(1f),
                    colors = androidx.compose.material3.ButtonDefaults.outlinedButtonColors(),
                ) {
                    Text(if (strategyRefreshing) "Обновляю…" else "Обновить")
                }
            }
            if (strategyStatus.isNotBlank()) {
                LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
                Text(
                    strategyStatus,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            strategies.forEach { strategy ->
                val selected = AppSettings.dpiMode == strategy.id
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable(enabled = !strategyTesting && !strategyRefreshing) {
                            onDpiMode(strategy.id)
                        },
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    RadioButton(
                        selected = selected,
                        onClick = {
                            if (!strategyTesting && !strategyRefreshing) onDpiMode(strategy.id)
                        },
                        enabled = !strategyTesting && !strategyRefreshing,
                    )
                    Column(Modifier.weight(1f)) {
                        Text(
                            strategy.name,
                            style = MaterialTheme.typography.bodyMedium,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            strategy.args,
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    val latency = strategy.latencyMs
                    val failed = strategy.available == false
                    val badgeColor = when {
                        latency != null -> MaterialTheme.colorScheme.primary
                        failed -> MaterialTheme.colorScheme.error
                        else -> MaterialTheme.colorScheme.onSurfaceVariant
                    }
                    val badgeBg = when {
                        latency != null -> MaterialTheme.colorScheme.primary.copy(alpha = 0.12f)
                        failed -> MaterialTheme.colorScheme.error.copy(alpha = 0.12f)
                        else -> MaterialTheme.colorScheme.surfaceVariant
                    }
                    Text(
                        when {
                            latency != null -> "$latency мс"
                            failed -> "не работает"
                            else -> "—"
                        },
                        style = MaterialTheme.typography.labelSmall,
                        color = badgeColor,
                        modifier = Modifier
                            .background(badgeBg, RoundedCornerShape(6.dp))
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
            }
            Button(
                onClick = onToggleDpiOnly,
                modifier = Modifier.fillMaxWidth(),
                colors = androidx.compose.material3.ButtonDefaults.outlinedButtonColors(),
            ) {
                Text(
                    if (dpiOnlyRunning) "Выключить DPI без VPN"
                    else "Включить DPI без VPN",
                )
            }
            Text(
                "DPI без VPN не требует VPN-профиля: YouTube и домены из списка идут через ByeDPI, " +
                    "остальное напрямую, QUIC блокируется.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Text("Домены напрямую", fontWeight = FontWeight.Medium)
            OutlinedTextField(
                value = AppSettings.directDomains,
                onValueChange = { AppSettings.updateDirectDomains(it) },
                modifier = Modifier.fillMaxWidth(),
                placeholder = { Text("example.com\nanother.org") },
                minLines = 3,
                maxLines = 6,
            )
            Text(
                "Сайты из списка пойдут мимо VPN-профиля. При включённом обходе DPI " +
                    "Xray фрагментирует их TLS-рукопожатие, а UDP/443 (QUIC) блокируется, " +
                    "чтобы браузер перешёл на TCP.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Text("Авто-маршруты (напрямую или VPN)", fontWeight = FontWeight.Medium)
            OutlinedTextField(
                value = AutoRouteStore.domainsText,
                onValueChange = { AutoRouteStore.updateDomains(it) },
                modifier = Modifier.fillMaxWidth(),
                placeholder = { Text("chatgpt.com\nyoutube.com") },
                minLines = 3,
                maxLines = 6,
            )
            Text(
                "Для каждого домена приложение проверяет прямой путь (через ByeDPI, если " +
                    "включён обход DPI) и через активный VPN-профиль. Выбирается самый быстрый " +
                    "рабочий путь; если оба недоступны, остаётся прошлый маршрут (по умолчанию VPN). " +
                    "Изменения применяются после проверки или перезапуска VPN.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Button(
                onClick = onCheckAutoRoutes,
                enabled = !autoChecking && autoDomains.isNotEmpty(),
                modifier = Modifier.fillMaxWidth(),
                colors = androidx.compose.material3.ButtonDefaults.outlinedButtonColors(),
            ) {
                Text(if (autoChecking) "Проверяю маршруты…" else "Проверить маршруты")
            }
            if (autoChecking && autoTotal > 0) {
                LinearProgressIndicator(
                    progress = { autoDone.toFloat() / autoTotal.toFloat() },
                    modifier = Modifier.fillMaxWidth(),
                )
                Text(
                    "Проверено $autoDone из $autoTotal",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            autoDomains.forEach { domain ->
                val decision = AutoRouteStore.decisions[domain]
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f)) {
                        Text(domain, fontWeight = FontWeight.Medium)
                        val routeText = when {
                            decision == null -> "не проверено · по умолчанию VPN"
                            !decision.available ->
                                "нет ответа · остаётся " +
                                    if (decision.route == "direct") "напрямую" else "VPN"
                            decision.route == "direct" ->
                                "Напрямую · ${decision.latencyMs} мс"
                            else -> "VPN · ${decision.latencyMs} мс"
                        }
                        Text(
                            routeText,
                            style = MaterialTheme.typography.bodySmall,
                            color = if (decision?.available == false) {
                                MaterialTheme.colorScheme.error
                            } else {
                                MaterialTheme.colorScheme.onSurfaceVariant
                            },
                        )
                        if (decision != null) {
                            Text(
                                "напрямую ${probeCodeText(decision.direct.code)} " +
                                    "${decision.direct.ms} мс · VPN " +
                                    "${probeCodeText(decision.vpn.code)} ${decision.vpn.ms} мс",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                    IconButton(onClick = { AutoRouteStore.removeDomain(domain) }) {
                        Icon(Icons.Default.Delete, contentDescription = "Убрать домен")
                    }
                }
            }
            Button(
                onClick = onYoutubeDpi,
                modifier = Modifier.fillMaxWidth(),
                colors = androidx.compose.material3.ButtonDefaults.outlinedButtonColors(),
            ) {
                Text("YouTube через DPI")
            }
            Button(
                onClick = { showApps = true },
                colors = androidx.compose.material3.ButtonDefaults.outlinedButtonColors(),
            ) {
                Text("Приложения вне VPN: ${AppSettings.excludedPackages.size}")
            }
            Button(
                onClick = {
                    runCatching {
                        context.startActivity(
                            Intent(Settings.ACTION_VPN_SETTINGS)
                                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                        )
                    }
                },
                colors = androidx.compose.material3.ButtonDefaults.outlinedButtonColors(),
            ) {
                Text("Always-on VPN и Kill Switch")
            }
            Text(
                "Включите Always-on VPN и «Блокировать соединения без VPN», чтобы " +
                    "после падения туннеля трафик не уходил напрямую.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Text("Версия ${BuildConfig.VERSION_NAME}", style = MaterialTheme.typography.bodySmall)
            Text(
                "Desktop-версия: wireproxy-control",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }

    if (showApps) {
        val apps = remember { loadInstalledApps(context) }
        AlertDialog(
            onDismissRequest = { showApps = false },
            title = { Text("Приложения вне VPN") },
            text = {
                LazyColumn(Modifier.heightIn(max = 420.dp)) {
                    items(apps, key = { it.packageName }) { app ->
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(vertical = 2.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Checkbox(
                                checked = app.packageName in AppSettings.excludedPackages,
                                onCheckedChange = { checked ->
                                    val next = AppSettings.excludedPackages.toMutableSet()
                                    if (checked) next += app.packageName
                                    else next -= app.packageName
                                    AppSettings.updateExcludedPackages(next)
                                },
                            )
                            Column(Modifier.weight(1f)) {
                                Text(app.label)
                                Text(
                                    app.packageName,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                }
            },
            confirmButton = {
                TextButton(onClick = { showApps = false }) { Text("Готово") }
            },
        )
    }
}

private data class InstalledApp(val label: String, val packageName: String)

private fun loadInstalledApps(context: android.content.Context): List<InstalledApp> {
    val manager = context.packageManager
    val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
    return manager.queryIntentActivities(intent, 0)
        .mapNotNull { info ->
            val packageName = info.activityInfo?.packageName ?: return@mapNotNull null
            if (packageName == context.packageName) return@mapNotNull null
            val label = runCatching { info.loadLabel(manager).toString() }
                .getOrDefault(packageName)
            InstalledApp(label, packageName)
        }
        .distinctBy { it.packageName }
        .sortedBy { it.label.lowercase() }
}
