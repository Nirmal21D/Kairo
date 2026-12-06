package com.personaltelemetry.collector.network

import java.net.URI

/**
 * Enforces that bearer tokens are only ever transmitted to Tailscale tailnet destinations
 * (`100.64.0.0/10` CGNAT IPs or `*.ts.net` MagicDNS hostnames).
 */
object TailnetUrlValidator {
    data class ValidationResult(
        val valid: Boolean,
        val normalizedUrl: String = "",
        val error: String = "",
    )

    fun validate(rawUrl: String, allowLoopbackForTests: Boolean = false): ValidationResult {
        val trimmed = rawUrl.trim().trimEnd('/')
        if (trimmed.isEmpty()) {
            return ValidationResult(false, error = "Server URL is required.")
        }
        val uri = try {
            URI(trimmed)
        } catch (e: Exception) {
            return ValidationResult(false, error = "Invalid URL format: ${e.message}")
        }
        val scheme = uri.scheme?.lowercase()
        if (scheme != "http" && scheme != "https") {
            return ValidationResult(false, error = "Only http:// or https:// URLs are allowed.")
        }
        val host = uri.host?.trim()?.lowercase()
        if (host.isNullOrEmpty()) {
            return ValidationResult(false, error = "URL must include a hostname or Tailscale IP.")
        }

        val isTailnet = isTailscaleCgnatIp(host) ||
            host == "ts.net" ||
            host.endsWith(".ts.net") ||
            (allowLoopbackForTests && (host == "127.0.0.1" || host == "localhost"))

        if (!isTailnet) {
            return ValidationResult(
                false,
                error = "Refused off-tailnet host '$host'. Must be Tailscale IP (100.64.0.0/10) or *.ts.net.",
            )
        }

        val portPart = if (uri.port != -1) ":${uri.port}" else ""
        return ValidationResult(true, normalizedUrl = "$scheme://$host$portPart")
    }

    fun isTailscaleCgnatIp(host: String): Boolean {
        val parts = host.split('.')
        if (parts.size != 4) return false
        val octets = parts.map { it.toIntOrNull() ?: return false }
        if (octets.any { it !in 0..255 }) return false
        // Tailscale CGNAT range: 100.64.0.0/10 => 100.64.0.0 .. 100.127.255.255
        return octets[0] == 100 && octets[1] in 64..127
    }
}
