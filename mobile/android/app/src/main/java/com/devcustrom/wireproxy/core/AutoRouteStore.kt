package com.devcustrom.wireproxy.core

import android.content.Context
import android.content.SharedPreferences
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONObject

/**
 * Persists the auto-route domain list and the last direct/VPN decision for
 * each domain. Non-secret data, stored as plain JSON in SharedPreferences.
 */
object AutoRouteStore {
    private const val PREFS = "wireproxy_auto_routes"
    private const val KEY_DOMAINS = "domains"
    private const val KEY_DECISIONS = "decisions"
    const val RECHECK_MS = 10 * 60 * 1000L

    private var prefs: SharedPreferences? = null

    var domainsText by mutableStateOf("")
        private set
    val decisions = mutableStateMapOf<String, AutoRouteDecision>()

    fun init(context: Context) {
        if (prefs != null) return
        prefs = context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val store = prefs ?: return
        domainsText = store.getString(KEY_DOMAINS, "") ?: ""
        val raw = store.getString(KEY_DECISIONS, null)
        if (!raw.isNullOrBlank()) {
            runCatching {
                val obj = JSONObject(raw)
                val iterator = obj.keys()
                while (iterator.hasNext()) {
                    val domain = iterator.next()
                    val item = obj.optJSONObject(domain) ?: continue
                    val route = item.optString("route", "vpn")
                        .takeIf { it == "direct" } ?: "vpn"
                    decisions[domain] = AutoRouteDecision(
                        domain = domain,
                        route = route,
                        available = item.optBoolean("available", false),
                        latencyMs = item.optLong("latencyMs", 0),
                        direct = parseProbe(item.optJSONObject("direct")),
                        vpn = parseProbe(item.optJSONObject("vpn")),
                        checkedAt = item.optLong("checkedAt", 0),
                    )
                }
            }
        }
    }

    fun domains(): List<String> = AutoRouteLogic.parseDomains(domainsText)

    fun updateDomains(value: String) {
        domainsText = value
        prefs?.edit()?.putString(KEY_DOMAINS, value)?.apply()
    }

    fun removeDomain(domain: String) {
        decisions.remove(domain)
        persistDecisions()
        updateDomains(domains().filter { it != domain }.joinToString("\n"))
    }

    fun setDecision(decision: AutoRouteDecision) {
        decisions[decision.domain] = decision
        persistDecisions()
    }

    /** Domain -> "direct" or "vpn" for VpnConfigBuilder; unknown defaults to VPN. */
    fun routeMap(): Map<String, String> = domains().associateWith { domain ->
        decisions[domain]?.route ?: "vpn"
    }

    fun hasStale(maxAgeMs: Long = RECHECK_MS): Boolean {
        val now = System.currentTimeMillis()
        return domains().any { domain ->
            val checked = decisions[domain]?.checkedAt ?: 0L
            now - checked >= maxAgeMs
        }
    }

    private fun parseProbe(obj: JSONObject?): RouteProbe = RouteProbe(
        code = obj?.optString("code", "000") ?: "000",
        ms = obj?.optLong("ms", 0) ?: 0,
    )

    private fun persistDecisions() {
        val obj = JSONObject()
        decisions.forEach { (domain, decision) ->
            obj.put(
                domain,
                JSONObject()
                    .put("route", decision.route)
                    .put("available", decision.available)
                    .put("latencyMs", decision.latencyMs)
                    .put("checkedAt", decision.checkedAt)
                    .put(
                        "direct",
                        JSONObject()
                            .put("code", decision.direct.code)
                            .put("ms", decision.direct.ms),
                    )
                    .put(
                        "vpn",
                        JSONObject()
                            .put("code", decision.vpn.code)
                            .put("ms", decision.vpn.ms),
                    ),
            )
        }
        prefs?.edit()?.putString(KEY_DECISIONS, obj.toString())?.apply()
    }
}
