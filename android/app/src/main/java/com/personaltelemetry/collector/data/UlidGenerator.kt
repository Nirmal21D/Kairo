package com.personaltelemetry.collector.data

import java.security.SecureRandom

/** Crockford Base32 ULID generator matching server-side ULID formatting. */
object UlidGenerator {
    private val ENCODING = "0123456789ABCDEFGHJKMNPQRSTVWXYZ".toCharArray()
    private val rng = SecureRandom()

    fun newUlid(nowMs: Long = System.currentTimeMillis()): String {
        val chars = CharArray(26)
        var t = nowMs.coerceAtLeast(0L)
        for (i in 9 downTo 0) {
            chars[i] = ENCODING[(t and 0x1FL).toInt()]
            t = t ushr 5
        }
        val rand = ByteArray(10)
        rng.nextBytes(rand)
        // Encode 80 random bits across 16 Base32 characters
        var acc = 0
        var bits = 0
        var idx = 10
        for (b in rand) {
            acc = (acc shl 8) or (b.toInt() and 0xFF)
            bits += 8
            while (bits >= 5 && idx < 26) {
                chars[idx++] = ENCODING[(acc ushr (bits - 5)) and 0x1F]
                bits -= 5
            }
        }
        while (idx < 26) {
            chars[idx++] = ENCODING[0]
        }
        return String(chars)
    }
}
