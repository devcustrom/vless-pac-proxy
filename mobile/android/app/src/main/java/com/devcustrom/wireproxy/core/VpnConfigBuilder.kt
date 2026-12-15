package com.devcustrom.wireproxy.core

import org.json.JSONArray
import org.json.JSONObject

/**
 * Adds the mobile TUN inbound and local policy to outbounds produced by
 * libXray's share-link converter.
 */
object VpnConfigBuilder {
    private val YOUTUBE_DOMAINS = listOf(
        "youtube.com",
        "youtu.be",
        "youtube-nocookie.com",
        "googlevideo.com",
        "ytimg.com",
        "ggpht.com",
        "youtubei.googleapis.com",
        "youtube.googleapis.com",
    )

    fun build(
        outbounds: JSONArray,
        dpi: Boolean,
        socksPort: Int = 25346,
        directDomains: List<String> = emptyList(),
        byedpiPort: Int? = if (dpi) ByeDpi.PORT else null,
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
        val rules = JSONArray()
            .put(
                JSONObject()
                    .put("type", "field")
                    .put("port", 53)
                    .put("outboundTag", "dns-out"),
            )

        val rawDomains = directDomains
            .map(String::trim)
            .filter { it.isNotEmpty() }
            .distinct()
        val domains = rawDomains.map {
            if (it.startsWith("domain:") || it.startsWith("full:")) it else "domain:$it"
        }
        val youtubeRequested = rawDomains.any { raw ->
            val value = raw.lowercase().removePrefix("domain:").removePrefix("full:")
            value in YOUTUBE_DOMAINS || YOUTUBE_DOMAINS.any { value.endsWith(".$it") }
        }
        val directDpiTag = if (byedpiPort != null) "byedpi" else "direct"

        if (youtubeRequested) {
            // YouTube direct through TLS fragmentation is not enough on many
            // Russian ISPs; ByeDPI (ciadpi) with Zaprett's strategy-yt-new-fix
            // handles it, and observatory falls back to the VPN profile when
            // direct/byedpi cannot reach YouTube.
            val youtubeRules = JSONArray(YOUTUBE_DOMAINS.map { "domain:$it" })
            rules.put(
                JSONObject()
                    .put("type", "field")
                    .put("network", "tcp")
                    .put("domain", youtubeRules)
                    .put("balancerTag", "youtube-dpi"),
            )
        }
        if (domains.isNotEmpty()) {
            if (dpi) {
                rules.put(
                    JSONObject()
                        .put("type", "field")
                        .put("network", "tcp")
                        .put("domain", JSONArray(domains))
                        .put("outboundTag", directDpiTag),
                )
                // QUIC can't be TLS-fragmented; force browsers to fall back
                // to TCP when DPI bypass is active for direct domains.
                rules.put(
                    JSONObject()
                        .put("type", "field")
                        .put("network", "udp")
                        .put("port", 443)
                        .put("domain", JSONArray(domains))
                        .put("outboundTag", "block"),
                )
                rules.put(
                    JSONObject()
                        .put("type", "field")
                        .put("network", "udp")
                        .put("domain", JSONArray(domains))
                        .put("outboundTag", "direct"),
                )
            } else {
                rules.put(
                    JSONObject()
                        .put("type", "field")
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
        if (youtubeRequested) {
            val selector = JSONArray()
                .put(directDpiTag)
                .put(vpnTag)
            routing.put(
                "balancers",
                JSONArray().put(
                    JSONObject()
                        .put("tag", "youtube-dpi")
                        .put("selector", selector)
                        .put("fallbackTag", vpnTag)
                        .put("strategy", JSONObject().put("type", "leastPing")),
                ),
            )
            observatory = JSONObject()
                .put("subjectSelector", JSONArray().put(directDpiTag).put(vpnTag))
                .put("probeURL", "https://www.youtube.com/")
                .put("probeInterval", "30s")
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
                    .put("queryStrategy", "UseIP"),
            )
            .put(
                "inbounds",
                JSONArray().put(
                    JSONObject()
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
                ),
            )
            .put("outbounds", allOutbounds)
            .put("routing", routing)
        if (observatory != null) {
            config.put("observatory", observatory)
        }
        return config.toString()
    }
}
