package com.devcustrom.wireproxy.core

import java.io.BufferedReader
import java.io.InputStreamReader
import java.net.InetAddress
import java.net.ServerSocket
import java.util.Base64
import java.util.concurrent.atomic.AtomicReference
import kotlin.concurrent.thread
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class SubscriptionFetcherTest {
    private val plain = """
        # comment
        vless://9d8c3007-dfcd-4d34-a729-ae793f826581@example.com:443#One
        ss://YWVzLTI1Ni1nY206cGFzcw==@1.2.3.4:8388#Two
    """.trimIndent()

    @Test
    fun parsesPlainAndBase64() {
        assertEquals(2, SubscriptionFetcher.links(plain).size)
        val encoded = Base64.getEncoder().encodeToString(plain.toByteArray())
        assertEquals(2, SubscriptionFetcher.links(encoded).size)
        val urlSafe = Base64.getUrlEncoder().withoutPadding().encodeToString(plain.toByteArray())
        assertEquals(2, SubscriptionFetcher.links(urlSafe).size)
    }

    @Test
    fun ignoresOtherSchemes() {
        assertEquals(0, SubscriptionFetcher.links("https://example.com/sub").size)
    }

    @Test
    fun followsSameUrlRedirectWithCookie() = runBlocking {
        val server = ServerSocket(0, 5, InetAddress.getByName("127.0.0.1"))
        val port = server.localPort
        val body = "vless://11111111-2222-3333-4444-555555555555@example.com:443#Cookie"
        val failure = AtomicReference<Throwable?>(null)
        val worker = thread(isDaemon = true) {
            try {
                for (attempt in 0..1) {
                    server.accept().use { socket ->
                        val reader = BufferedReader(InputStreamReader(socket.getInputStream()))
                        val headers = mutableListOf<String>()
                        while (true) {
                            val line = reader.readLine() ?: break
                            if (line.isEmpty()) break
                            headers += line
                        }
                        val out = socket.getOutputStream()
                        if (attempt == 0) {
                            val response = "HTTP/1.1 307 Temporary Redirect\r\n" +
                                "Location: http://127.0.0.1:$port/sub\r\n" +
                                "Set-Cookie: ck=ok; Path=/; Max-Age=60\r\n" +
                                "Content-Length: 0\r\nConnection: close\r\n\r\n"
                            out.write(response.toByteArray())
                        } else {
                            val hasCookie = headers.any {
                                it.lowercase().startsWith("cookie:") && it.contains("ck=ok")
                            }
                            if (!hasCookie) {
                                throw AssertionError("cookie not sent: $headers")
                            }
                            val bytes = body.toByteArray()
                            val response = "HTTP/1.1 200 OK\r\n" +
                                "Content-Length: ${bytes.size}\r\nConnection: close\r\n\r\n"
                            out.write(response.toByteArray())
                            out.write(bytes)
                        }
                        out.flush()
                    }
                }
            } catch (error: Throwable) {
                failure.set(error)
            }
        }
        try {
            val text = SubscriptionFetcher.fetch("http://127.0.0.1:$port/sub")
            worker.join(5_000)
            assertNull(failure.get())
            assertEquals(body, text)
        } finally {
            runCatching { server.close() }
        }
    }
}
