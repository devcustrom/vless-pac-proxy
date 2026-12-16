package com.devcustrom.wireproxy.core

data class RouteProbe(
    val code: String = "000",
    val ms: Long = 0,
) {
    val usable: Boolean
        get() = AutoRouteLogic.usable(code)
}

data class AutoRouteDecision(
    val domain: String,
    val route: String,
    val available: Boolean,
    val latencyMs: Long,
    val direct: RouteProbe,
    val vpn: RouteProbe,
    val checkedAt: Long,
)

/**
 * Pure routing-decision helpers shared by the Android UI and unit tests.
 * Mirrors the desktop auto-route logic (fastest usable path + hysteresis).
 */
object AutoRouteLogic {
    private const val HYSTERESIS_PERCENT = 80L
    private const val HYSTERESIS_MS = 30L
    private const val MAX_DOMAINS = 300
    private val hostname = Regex(
        "^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+$",
    )

    fun normalizeDomain(raw: String): String? {
        var value = raw.trim().lowercase()
        if (value.isEmpty() || value.startsWith("#")) return null
        value = value.removePrefix("domain:").removePrefix("full:")
        value = value.removePrefix("https://").removePrefix("http://")
        value = value.substringBefore('/').substringBefore('?').substringBefore('#')
        value = value.trimEnd('.')
        if (value.length !in 1..253) return null
        if (!hostname.matches(value)) return null
        return value
    }

    fun parseDomains(text: String): List<String> = text
        .split('\n', ',', ';', ' ')
        .mapNotNull { normalizeDomain(it) }
        .distinct()
        .take(MAX_DOMAINS)

    /** Matches the desktop probe usability rule: 000/403/451/5xx are failures. */
    fun usable(code: String): Boolean {
        if (code == "000") return false
        val value = code.toIntOrNull() ?: return false
        return value < 500 && value != 403 && value != 451
    }

    fun choose(
        previous: AutoRouteDecision?,
        domain: String,
        direct: RouteProbe,
        vpn: RouteProbe,
        checkedAt: Long,
    ): AutoRouteDecision {
        val candidates = buildList {
            if (direct.usable) add("direct" to direct)
            if (vpn.usable) add("vpn" to vpn)
        }
        if (candidates.isEmpty()) {
            val route = previous?.route ?: "vpn"
            val probe = if (route == "direct") direct else vpn
            return AutoRouteDecision(domain, route, false, probe.ms, direct, vpn, checkedAt)
        }
        val fastestRoute = candidates.minBy { it.second.ms }.first
        val fastestProbe = if (fastestRoute == "direct") direct else vpn
        var route = fastestRoute
        var chosen = fastestProbe
        if (previous != null) {
            val previousProbe = if (previous.route == "direct") direct else vpn
            if (previousProbe.usable) {
                val enoughFaster = fastestRoute != previous.route &&
                    fastestProbe.ms * 100 < previousProbe.ms * HYSTERESIS_PERCENT &&
                    previousProbe.ms > fastestProbe.ms + HYSTERESIS_MS
                if (!enoughFaster) {
                    route = previous.route
                    chosen = previousProbe
                }
            }
        }
        return AutoRouteDecision(domain, route, true, chosen.ms, direct, vpn, checkedAt)
    }
}
