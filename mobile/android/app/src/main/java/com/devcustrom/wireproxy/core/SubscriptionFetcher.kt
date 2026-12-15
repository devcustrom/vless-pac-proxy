package com.devcustrom.wireproxy.core

import java.util.Base64
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.Cookie
import okhttp3.CookieJar
import okhttp3.HttpUrl
import okhttp3.OkHttpClient
import okhttp3.Request
import java.util.concurrent.TimeUnit

private object MemoryCookieJar : CookieJar {
    private val cookies = mutableListOf<Cookie>()

    @Synchronized
    override fun saveFromResponse(url: HttpUrl, cookies: List<Cookie>) {
        val now = System.currentTimeMillis()
        this.cookies.removeAll { it.expiresAt < now }
        this.cookies.removeAll { old ->
            cookies.any { it.name == old.name && it.domain == old.domain && it.path == old.path }
        }
        this.cookies.addAll(cookies)
    }

    @Synchronized
    override fun loadForRequest(url: HttpUrl): List<Cookie> {
        val now = System.currentTimeMillis()
        cookies.removeAll { it.expiresAt < now }
        return cookies.filter { it.matches(url) }
    }
}

object SubscriptionFetcher {
    private val client = OkHttpClient.Builder()
        .cookieJar(MemoryCookieJar)
        .connectTimeout(15, TimeUnit.SECONDS)
        .readTimeout(30, TimeUnit.SECONDS)
        .build()

    suspend fun fetch(url: String): String = withContext(Dispatchers.IO) {
        require(url.startsWith("https://") || url.startsWith("http://")) {
            "Подписка должна быть http(s)-ссылкой"
        }
        val request = Request.Builder().url(url).get().build()
        client.newCall(request).execute().use { response ->
            check(response.isSuccessful) { "HTTP ${response.code}" }
            response.body?.string().orEmpty()
        }
    }

    fun links(text: String): List<String> {
        var body = text
        if (!body.contains("://")) {
            val compact = body.filterNot(Char::isWhitespace)
            val padded = compact + "=".repeat((4 - compact.length % 4) % 4)
            val decoded = runCatching {
                String(Base64.getDecoder().decode(padded), Charsets.UTF_8)
            }.getOrNull() ?: runCatching {
                String(Base64.getUrlDecoder().decode(padded), Charsets.UTF_8)
            }.getOrNull()
            if (decoded != null) body = decoded
        }
        return body.lineSequence()
            .map(String::trim)
            .filter { it.isNotEmpty() && !it.startsWith("#") }
            .filter {
                val lower = it.lowercase()
                lower.startsWith("vless://") ||
                    lower.startsWith("vmess://") ||
                    lower.startsWith("trojan://") ||
                    lower.startsWith("ss://")
            }
            .toList()
    }
}
