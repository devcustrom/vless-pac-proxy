package com.devcustrom.wireproxy.core

import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/**
 * Non-secret preferences. Secrets live in the Android Keystore stores.
 */
object AppSettings {
    private const val PREFS = "wireproxy_settings"
    private var prefs: android.content.SharedPreferences? = null

    var vpnEnabled by mutableStateOf(true)
        private set
    var dpiEnabled by mutableStateOf(true)
        private set
    var dpiMode by mutableStateOf("strategy-yt-new-fix")
        private set
    var autoStrategy by mutableStateOf(true)
        private set
    var directDomains by mutableStateOf("")
        private set
    var excludedPackages by mutableStateOf<Set<String>>(emptySet())
        private set

    private val strategyId = Regex("^[A-Za-z0-9._-]{1,80}$")

    fun init(context: Context) {
        if (prefs != null) return
        prefs = context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val store = prefs ?: return
        vpnEnabled = store.getBoolean("vpn", true)
        dpiEnabled = store.getBoolean("dpi", true)
        autoStrategy = store.getBoolean("auto_strategy", true)
        val storedMode = store.getString("dpi_mode", null)
        dpiMode = when (storedMode) {
            null, "medium" -> "strategy-yt-new-fix"
            else -> storedMode.takeIf { strategyId.matches(it) } ?: "strategy-yt-new-fix"
        }
        directDomains = store.getString("direct_domains", "") ?: ""
        excludedPackages = (store.getString("excluded_packages", "") ?: "")
            .split('\n')
            .map(String::trim)
            .filter(String::isNotEmpty)
            .toSet()
    }

    fun updateVpn(enabled: Boolean) {
        vpnEnabled = enabled
        persist()
    }

    fun updateDpi(enabled: Boolean) {
        dpiEnabled = enabled
        persist()
    }

    fun updateDpiMode(mode: String) {
        if (!strategyId.matches(mode)) return
        dpiMode = mode
        persist()
    }

    fun updateDirectDomains(value: String) {
        directDomains = value
        persist()
    }

    fun updateAutoStrategy(enabled: Boolean) {
        autoStrategy = enabled
        persist()
    }

    fun updateExcludedPackages(packages: Set<String>) {
        excludedPackages = packages
        persist()
    }

    fun directDomainList(): List<String> = directDomains
        .split('\n', ',', ';', ' ')
        .map(String::trim)
        .filter { it.isNotEmpty() && !it.startsWith("#") }
        .distinct()
        .take(300)

    private fun persist() {
        prefs?.edit()
            ?.putBoolean("vpn", vpnEnabled)
            ?.putBoolean("dpi", dpiEnabled)
            ?.putBoolean("auto_strategy", autoStrategy)
            ?.putString("dpi_mode", dpiMode)
            ?.putString("direct_domains", directDomains)
            ?.putString("excluded_packages", excludedPackages.joinToString("\n"))
            ?.apply()
    }
}
