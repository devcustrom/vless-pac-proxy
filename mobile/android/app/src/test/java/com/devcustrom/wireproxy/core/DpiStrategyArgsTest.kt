package com.devcustrom.wireproxy.core

import org.junit.Assert.assertEquals
import org.junit.Test

class DpiStrategyArgsTest {
    @Test
    fun parsesQuotedArgsAndDropsListPlaceholders() {
        val tokens = ByeDpiArgs.parse(
            "-d1 \$hostlist --auto=t,r -d 2 -H:\"a b c\" -x 'y z' \$ipset",
        )
        assertEquals(
            listOf("-d1", "--auto=t,r", "-d", "2", "-H:a b c", "-x", "y z"),
            tokens,
        )
    }

    @Test
    fun parsesYtNewFix() {
        val tokens = ByeDpiArgs.parse(ByeDpiArgs.YT_NEW_FIX)
        assertEquals("-d1", tokens.first())
        assertEquals("-a1", tokens.last())
        assertEquals(12, tokens.size)
    }
}
