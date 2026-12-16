package com.devcustrom.wireproxy.core

import org.json.JSONArray
import org.json.JSONObject

/**
 * Adds the mobile TUN inbound and local policy to outbounds produced by
 * libXray's share-link converter.
 */
object VpnConfigBuilder {
    val YOUTUBE_DOMAINS = listOf(
        "youtube.com",
        "youtu.be",
        "yt.be",
        "youtube-nocookie.com",
        "googlevideo.com",
        "ytimg.com",
        "ggpht.com",
        "youtubei.googleapis.com",
        "youtube.googleapis.com",
        "lh3.googleusercontent.com",
    )

    fun build(
        outbounds: JSONArray,
        dpi: Boolean,
        socksPort: Int = 25346,
        directDomains: List<String> = emptyList(),
        byedpiPort: Int? = if (dpi) ByeDpi.PORT else null,
        autoRoutes: Map<String, String> = emptyMap(),
    ): String {
        require(outbounds.length() > 0) { "Нет outbound-профиля" }

        val firstOutbound = outbounds.getJSONObject(0)
        if (firstOutbound.optString("tag").isBlank()) {
            firstOutbound.put("tag", "vpn-out")
        }
        val vpnTag = firstOutbound.getString("tag")

        val directSettings = JSONObject().put("domainStrategy", "UseIP")
        val directOutbound = JSONObject()
            .put("tag", "direct")
            .put("protocol", "freedom")
            .put("settings", directSettings)
        if (dpi) {
            // Xray 26.x moved TLS fragmentation to streamSettings.finalmask.
            directOutbound.put(
                "streamSettings",
                JSONObject().put(
                    "finalmask",
                    JSONObject().put(
                        "tcp",
                        JSONArray().put(
                            JSONObject()
                                .put("type", "fragment")
                                .put(
                                    "settings",
                                    JSONObject()
                                        .put("packets", "tlshello")
                                        .put("length", "100-200")
                                        .put("delay", "10-20"),
                                ),
                        ),
                    ),
                ),
            )
        }

        val allOutbounds = JSONArray()
        for (index in 0 until outbounds.length()) {
            allOutbounds.put(outbounds.getJSONObject(index))
        }
        allOutbounds.put(directOutbound)
        if (byedpiPort != null) {
            allOutbounds.put(
                JSONObject()
                    .put("tag", "byedpi")
                    .put("protocol", "socks")
                    .put(
                        "settings",
                        JSONObject().put(
                            "servers",
                            JSONArray().put(
                                JSONObject()
                                    .put("address", "127.0.0.1")
                                    .put("port", byedpiPort),
                            ),
                        ),
                    ),
            )
        }
        allOutbounds.put(JSONObject().put("tag", "dns-out").put("protocol", "dns"))
        allOutbounds.put(JSONObject().put("tag", "block").put("protocol", "blackhole"))

        val privateIps = JSONArray()
            .put("10.0.0.0/8")
            .put("172.16.0.0/12")
            .put("192.168.0.0/16")
            .put("127.0.0.0/8")
            .put("169.254.0.0/16")
            .put("::1/128")
            .put("fc00::/7")
            .put("fe80::/10")
        val dnsIps = JSONArray()
            .put("1.1.1.1/32")
            .put("8.8.8.8/32")
        val rules = JSONArray()
            // The VPN probe inbound is used while the tunnel is running to
            // test the VPN profile independently of all other routing rules.
            .put(
                JSONObject()
                    .put("type", "field")
                    .put("inboundTag", JSONArray().put("vpn-probe"))
                    .put("outboundTag", vpnTag),
            )
            .put(
                JSONObject()
                    .put("type", "field")
                    .put("port", 53)
                    .put("outboundTag", "dns-out"),
            )
            // Xray's DoH client dials through routing, and the first outbound
            // is the VPN profile. Keep DNS resolution independent of it so a
            // direct/ByeDPI domain can still resolve when the VPN is down.
            .put(
                JSONObject()
                    .put("type", "field")
                    .put("ip", dnsIps)
                    .put("outboundTag", "direct"),
            )

        val rawDomains = directDomains
            .map(String::trim)
            .filter { it.isNotEmpty() }
            .distinct()
        val domains = rawDomains.map {
            if (it.startsWith("domain:") || it.startsWith("full:")) it else "domain:$it"
        }
        val youtubeRequested = dpi || rawDomains.any { raw ->
            val value = raw.lowercase().removePrefix("domain:").removePrefix("full:")
            value in YOUTUBE_DOMAINS || YOUTUBE_DOMAINS.any { value.endsWith(".$it") }
        }
        val directDpiTag = if (byedpiPort != null) "byedpi" else "direct"
        val autoDirectDomains = autoRoutes.entries
            .filter { it.key.isNotBlank() && it.value.equals("direct", ignoreCase = true) }
            .map { ruleDomain(it.key) }
            .distinct()
        val autoVpnDomains = autoRoutes.entries
            .filter { it.key.isNotBlank() && !it.value.equals("direct", ignoreCase = true) }
            .map { ruleDomain(it.key) }
            .distinct()
        // Direct-first fallback: prefer the direct/ByeDPI path, and let
        // Xray's observatory switch the balancer to the VPN profile when that
        // path stops answering.
        val useBalancer = (
            youtubeRequested ||
                (dpi && (domains.isNotEmpty() || autoDirectDomains.isNotEmpty()))
            ) && directDpiTag != vpnTag
        val directRoute = if (useBalancer) {
            JSONObject().put("balancerTag", "direct-first")
        } else {
            JSONObject().put("outboundTag", directDpiTag)
        }

        if (youtubeRequested) {
            // Zaprett's strategy-yt-new-fix goes straight to ciadpi first;
            // the balancer falls back to the VPN profile if direct is dead.
            val youtubeRules = JSONArray(YOUTUBE_DOMAINS.map { "domain:$it" })
            rules.put(
                JSONObject()
                    .put("type", "field")
                    .put("network", "tcp")
                    .put("domain", youtubeRules)
                    .put("outboundTag", directDpiTag),
            )
            val youtubeRule = rules.getJSONObject(rules.length() - 1)
            youtubeRule.remove("outboundTag")
            for (key in directRoute.keys()) {
                youtubeRule.put(key, directRoute.get(key))
            }
        }
        if (domains.isNotEmpty()) {
            if (dpi) {
                val directRule = JSONObject()
                    .put("type", "field")
                    .put("network", "tcp")
                    .put("domain", JSONArray(domains))
                for (key in directRoute.keys()) {
                    directRule.put(key, directRoute.get(key))
                }
                rules.put(directRule)
            } else {
                rules.put(
                    JSONObject()
                        .put("type", "field")
                        .put("domain", JSONArray(domains))
                        .put("outboundTag", "direct"),
                )
            }
        }
        if (autoDirectDomains.isNotEmpty()) {
            val autoDirectRule = JSONObject()
                .put("type", "field")
                .put("network", "tcp")
                .put("domain", JSONArray(autoDirectDomains))
            for (key in directRoute.keys()) {
                autoDirectRule.put(key, directRoute.get(key))
            }
            rules.put(autoDirectRule)
        }
        if (autoVpnDomains.isNotEmpty()) {
            rules.put(
                JSONObject()
                    .put("type", "field")
                    .put("domain", JSONArray(autoVpnDomains))
                    .put("outboundTag", vpnTag),
            )
        }
        if (dpi) {
            // QUIC can't be desynced/fragmented by ByeDPI; block it globally
            // so browsers and the YouTube app fall back to TCP.
            rules.put(
                JSONObject()
                    .put("type", "field")
                    .put("network", "udp")
                    .put("port", 443)
                    .put("outboundTag", "block"),
            )
            if (domains.isNotEmpty()) {
                rules.put(
                    JSONObject()
                        .put("type", "field")
                        .put("network", "udp")
                        .put("domain", JSONArray(domains))
                        .put("outboundTag", "direct"),
                )
            }
        }
        rules.put(
            JSONObject()
                .put("type", "field")
                .put("ip", privateIps)
                .put("outboundTag", "direct"),
        )

        val routing = JSONObject()
            .put("domainStrategy", "AsIs")
            .put("rules", rules)
        var observatory: JSONObject? = null
        if (useBalancer) {
            // Selector contains only the direct path, so whenever its probe is
            // alive it is always chosen (strict direct-first). If the probe
            // reports it dead, leastPing returns empty and the balancer uses
            // fallbackTag -> VPN profile.
            routing.put(
                "balancers",
                JSONArray().put(
                    JSONObject()
                        .put("tag", "direct-first")
                        .put("selector", JSONArray().put(directDpiTag))
                        .put("fallbackTag", vpnTag)
                        .put("strategy", JSONObject().put("type", "leastPing")),
                ),
            )
            observatory = JSONObject()
                .put("subjectSelector", JSONArray().put(directDpiTag))
                .put(
                    "probeURL",
                    if (youtubeRequested) {
                        "https://www.youtube.com/"
                    } else {
                        "https://cp.cloudflare.com/generate_204"
                    },
                )
                .put("probeInterval", "15s")
                .put("enableConcurrency", true)
        }

        val dnsServers = JSONArray()
            .put(
                JSONObject()
                    .put("address", "https://1.1.1.1/dns-query")
                    .put("skipFallback", false),
            )
            .put(
                JSONObject()
                    .put("address", "https://8.8.8.8/dns-query")
                    .put("skipFallback", true),
            )
        val config = JSONObject()
            .put("log", JSONObject().put("loglevel", "warning"))
            .put(
                "dns",
                JSONObject()
                    .put("servers", dnsServers)
                    .put("queryStrategy", "UseIPv4"),
            )
            .put(
                "inbounds",
                JSONArray()
                    .put(
                        JSONObject()
                            .put("tag", "tun-in")
                            .put("listen", "127.0.0.1")
                            .put("port", socksPort)
                            .put("protocol", "socks")
                            .put(
                                "settings",
                                JSONObject().put("auth", "noauth").put("udp", true),
                            )
                            .put(
                                "sniffing",
                                JSONObject()
                                    .put("enabled", true)
                                    .put(
                                        "destOverride",
                                        JSONArray().put("http").put("tls").put("quic"),
                                    )
                                    // Keep the original IP so sniffing only informs
                                    // routing and never triggers an internal DNS lookup.
                                    .put("routeOnly", true),
                            ),
                    )
                    .put(
                        JSONObject()
                            .put("tag", "vpn-probe")
                            .put("listen", "127.0.0.1")
                            .put("port", if (socksPort < 65535) socksPort + 1 else socksPort)
                            .put("protocol", "socks")
                            .put("settings", JSONObject().put("auth", "noauth").put("udp", false)),
                    ),
            )
            .put("outbounds", allOutbounds)
            .put("routing", routing)
        if (observatory != null) {
            config.put("observatory", observatory)
        }
        return config.toString()
    }

    /**
     * DPI-only tunnel: no VPN profile/outbound is required. All TCP traffic
     * goes through the local ByeDPI SOCKS proxy (Zaprett's model), DNS is
     * resolved directly over DoH, QUIC is blocked and UDP goes direct.
     */
    fun buildDpiOnly(
        socksPort: Int = 25346,
        byedpiPort: Int = ByeDpi.PORT,
    ): String {
        val directOutbound = JSONObject()
            .put("tag", "direct")
            .put("protocol", "freedom")
            .put("settings", JSONObject().put("domainStrategy", "UseIP"))
            .put(
                "streamSettings",
                JSONObject().put(
                    "finalmask",
                    JSONObject().put(
                        "tcp",
                        JSONArray().put(
                            JSONObject()
                                .put("type", "fragment")
                                .put(
                                    "settings",
                                    JSONObject()
                                        .put("packets", "tlshello")
                                        .put("length", "100-200")
                                        .put("delay", "10-20"),
                                ),
                        ),
                    ),
                ),
            )
        val byedpiOutbound = JSONObject()
            .put("tag", "byedpi")
            .put("protocol", "socks")
            .put(
                "settings",
                JSONObject().put(
                    "servers",
                    JSONArray().put(
                        JSONObject()
                            .put("address", "127.0.0.1")
                            .put("port", byedpiPort),
                    ),
                ),
            )
        val outbounds = JSONArray()
            .put(byedpiOutbound)
            .put(directOutbound)
            .put(JSONObject().put("tag", "dns-out").put("protocol", "dns"))
            .put(JSONObject().put("tag", "block").put("protocol", "blackhole"))

        val dnsIps = JSONArray()
            .put("1.1.1.1/32")
            .put("8.8.8.8/32")
        val privateIps = JSONArray()
            .put("10.0.0.0/8")
            .put("172.16.0.0/12")
            .put("192.168.0.0/16")
            .put("127.0.0.0/8")
            .put("169.254.0.0/16")
            .put("::1/128")
            .put("fc00::/7")
            .put("fe80::/10")
        val rules = JSONArray()
            .put(
                JSONObject()
                    .put("type", "field")
                    .put("port", 53)
                    .put("outboundTag", "dns-out"),
            )
            .put(
                JSONObject()
                    .put("type", "field")
                    .put("ip", dnsIps)
                    .put("outboundTag", "direct"),
            )
            .put(
                JSONObject()
                    .put("type", "field")
                    .put("ip", privateIps)
                    .put("outboundTag", "direct"),
            )
            .put(
                JSONObject()
                    .put("type", "field")
                    .put("network", "udp")
                    .put("port", 443)
                    .put("outboundTag", "block"),
            )
            .put(
                JSONObject()
                    .put("type", "field")
                    .put("network", "udp")
                    .put("outboundTag", "direct"),
            )

        val dnsServers = JSONArray()
            .put(
                JSONObject()
                    .put("address", "https://1.1.1.1/dns-query")
                    .put("skipFallback", false),
            )
            .put(
                JSONObject()
                    .put("address", "https://8.8.8.8/dns-query")
                    .put("skipFallback", true),
            )
        return JSONObject()
            .put("log", JSONObject().put("loglevel", "warning"))
            .put(
                "dns",
                JSONObject()
                    .put("servers", dnsServers)
                    .put("queryStrategy", "UseIPv4"),
            )
            .put(
                "inbounds",
                JSONArray().put(
                    JSONObject()
                        .put("tag", "tun-in")
                        .put("listen", "127.0.0.1")
                        .put("port", socksPort)
                        .put("protocol", "socks")
                        .put(
                            "settings",
                            JSONObject().put("auth", "noauth").put("udp", true),
                        ),
                ),
            )
            .put("outbounds", outbounds)
            .put(
                "routing",
                JSONObject()
                    .put("domainStrategy", "AsIs")
                    .put("rules", rules),
            )
            .toString()
    }

    private fun ruleDomain(raw: String): String {
        val value = raw.trim().lowercase()
        return if (value.startsWith("domain:") || value.startsWith("full:")) {
            value
        } else {
            "domain:$value"
        }
    }
}
