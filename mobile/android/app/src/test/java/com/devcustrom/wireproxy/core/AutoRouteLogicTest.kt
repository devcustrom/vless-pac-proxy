package com.devcustrom.wireproxy.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AutoRouteLogicTest {
    @Test
    fun parsesAndNormalizesDomains() {
        val parsed = AutoRouteLogic.parseDomains(
            """
            # comment
            https://Example.COM/path?x=1
            domain:example.com
            chatgpt.com, chatgpt.com; broken_domain
            not-a-domain
            """.trimIndent(),
        )
        assertEquals(listOf("example.com", "chatgpt.com"), parsed)
        assertNull(AutoRouteLogic.normalizeDomain("bad host"))
    }

    @Test
    fun usableMatchesDesktopRules() {
        assertTrue(AutoRouteLogic.usable("200"))
        assertTrue(AutoRouteLogic.usable("404"))
        assertFalse(AutoRouteLogic.usable("000"))
        assertFalse(AutoRouteLogic.usable("403"))
        assertFalse(AutoRouteLogic.usable("451"))
        assertFalse(AutoRouteLogic.usable("503"))
    }

    @Test
    fun choosesFastestUsablePath() {
        val direct = AutoRouteDecision(
            domain = "example.com",
            route = "direct",
            available = true,
            latencyMs = 40,
            direct = RouteProbe("200", 40),
            vpn = RouteProbe("200", 120),
            checkedAt = 1,
        )
        assertEquals("direct", direct.route)

        val vpn = AutoRouteLogic.choose(
            previous = null,
            domain = "example.com",
            direct = RouteProbe("200", 120),
            vpn = RouteProbe("200", 40),
            checkedAt = 1,
        )
        assertEquals("vpn", vpn.route)
        assertTrue(vpn.available)

        val onlyVpn = AutoRouteLogic.choose(
            previous = null,
            domain = "example.com",
            direct = RouteProbe("000", 6000),
            vpn = RouteProbe("200", 80),
            checkedAt = 1,
        )
        assertEquals("vpn", onlyVpn.route)
        assertTrue(onlyVpn.available)
    }

    @Test
    fun keepsPreviousRouteWhenBothFail() {
        val previous = AutoRouteDecision(
            domain = "example.com",
            route = "direct",
            available = true,
            latencyMs = 40,
            direct = RouteProbe("200", 40),
            vpn = RouteProbe("000", 6000),
            checkedAt = 1,
        )
        val next = AutoRouteLogic.choose(
            previous = previous,
            domain = "example.com",
            direct = RouteProbe("000", 6000),
            vpn = RouteProbe("000", 6000),
            checkedAt = 2,
        )
        assertEquals("direct", next.route)
        assertFalse(next.available)
    }

    @Test
    fun appliesHysteresisBeforeSwitching() {
        val previous = AutoRouteDecision(
            domain = "example.com",
            route = "direct",
            available = true,
            latencyMs = 100,
            direct = RouteProbe("200", 100),
            vpn = RouteProbe("200", 85),
            checkedAt = 1,
        )
        val notEnough = AutoRouteLogic.choose(
            previous = previous,
            domain = "example.com",
            direct = RouteProbe("200", 100),
            vpn = RouteProbe("200", 85),
            checkedAt = 2,
        )
        assertEquals("direct", notEnough.route)

        val enough = AutoRouteLogic.choose(
            previous = previous,
            domain = "example.com",
            direct = RouteProbe("200", 100),
            vpn = RouteProbe("200", 50),
            checkedAt = 2,
        )
        assertEquals("vpn", enough.route)
    }
}
