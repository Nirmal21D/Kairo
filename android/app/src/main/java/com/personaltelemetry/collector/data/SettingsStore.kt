package com.personaltelemetry.collector.data

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

interface TokenCipher {
    fun encrypt(plaintext: String): String
    fun decrypt(encoded: String): String
}

/** Hardware/TEE-backed AES-256-GCM cipher using AndroidKeyStore. */
class AndroidKeystoreTokenCipher(
    private val alias: String = "personal_telemetry_token_key",
) : TokenCipher {

    private fun getOrCreateKey(): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        val existing = ks.getKey(alias, null) as? SecretKey
        if (existing != null) return existing

        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        val spec = KeyGenParameterSpec.Builder(
            alias,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        generator.init(spec)
        return generator.generateKey()
    }

    override fun encrypt(plaintext: String): String {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, getOrCreateKey())
        val iv = cipher.iv
        val ciphertext = cipher.doFinal(plaintext.toByteArray(Charsets.UTF_8))
        val ivB64 = Base64.encodeToString(iv, Base64.NO_WRAP)
        val ctB64 = Base64.encodeToString(ciphertext, Base64.NO_WRAP)
        return "$ivB64:$ctB64"
    }

    override fun decrypt(encoded: String): String {
        val parts = encoded.split(':', limit = 2)
        if (parts.size != 2) return ""
        val iv = Base64.decode(parts[0], Base64.NO_WRAP)
        val ciphertext = Base64.decode(parts[1], Base64.NO_WRAP)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, getOrCreateKey(), GCMParameterSpec(128, iv))
        return String(cipher.doFinal(ciphertext), Charsets.UTF_8)
    }
}

/** Private configuration & secret store backed by SharedPreferences + AndroidKeyStore AES-GCM. */
class SettingsStore(
    context: Context,
    private val cipher: TokenCipher = AndroidKeystoreTokenCipher(),
) {
    private val prefs = context.getSharedPreferences("telemetry_collector_prefs", Context.MODE_PRIVATE)

    var serverUrl: String
        get() = prefs.getString(KEY_SERVER_URL, "")?.trim().orEmpty()
        set(value) {
            prefs.edit().putString(KEY_SERVER_URL, value.trim().trimEnd('/')).apply()
        }

    fun getDeviceToken(): String {
        val enc = prefs.getString(KEY_ENC_TOKEN, null) ?: return ""
        return try {
            cipher.decrypt(enc).trim()
        } catch (_: Exception) {
            ""
        }
    }

    fun setDeviceToken(token: String) {
        val trimmed = token.trim()
        if (trimmed.isEmpty()) {
            prefs.edit().remove(KEY_ENC_TOKEN).apply()
        } else {
            prefs.edit().putString(KEY_ENC_TOKEN, cipher.encrypt(trimmed)).apply()
        }
    }

    var lastSyncUtcMs: Long
        get() = prefs.getLong(KEY_LAST_SYNC_MS, 0L)
        set(value) {
            prefs.edit().putLong(KEY_LAST_SYNC_MS, value).apply()
        }

    var lastSyncStatus: String
        get() = prefs.getString(KEY_LAST_SYNC_STATUS, "Never synced")?.trim().orEmpty()
        set(value) {
            prefs.edit().putString(KEY_LAST_SYNC_STATUS, value).apply()
        }

    var authErrorWarning: String
        get() = prefs.getString(KEY_AUTH_WARNING, "")?.trim().orEmpty()
        set(value) {
            prefs.edit().putString(KEY_AUTH_WARNING, value).apply()
        }

    fun isConfigured(): Boolean = serverUrl.isNotEmpty() && getDeviceToken().isNotEmpty()

    companion object {
        private const val KEY_SERVER_URL = "server_url"
        private const val KEY_ENC_TOKEN = "enc_device_token"
        private const val KEY_LAST_SYNC_MS = "last_sync_utc_ms"
        private const val KEY_LAST_SYNC_STATUS = "last_sync_status"
        private const val KEY_AUTH_WARNING = "auth_error_warning"
    }
}
