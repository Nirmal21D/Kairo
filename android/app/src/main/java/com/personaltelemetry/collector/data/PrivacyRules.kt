package com.personaltelemetry.collector.data

import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.os.Build

enum class PrivacyMode(val storageKey: String, val displayName: String) {
    VISIBLE("VISIBLE", "Visible"),
    PRIVATE("PRIVATE", "(private)"),
    OMIT("OMIT", "Omit"),
    ;

    companion object {
        fun fromStorage(raw: String?): PrivacyMode =
            entries.firstOrNull { it.storageKey.equals(raw, ignoreCase = true) } ?: VISIBLE
    }
}

data class AutoPrivacyDecision(
    val mode: PrivacyMode,
    val reason: String?,
)

/**
 * Classifies installed Android packages and sanitizes app labels to uphold
 * server-side allow-list and privacy guarantees.
 */
object PrivacyDefaults {
    private val exactPrivateReasons: Map<String, String> = buildMap {
        // Messaging
        listOf(
            "com.whatsapp",
            "com.whatsapp.w4b",
            "org.telegram.messenger",
            "org.telegram.messenger.web",
            "org.thoughtcrime.securesms",
            "com.discord",
            "com.slack",
            "com.facebook.orca",
            "com.google.android.apps.messaging",
            "com.samsung.android.messaging",
            "com.snapchat.android",
            "jp.naver.line.android",
            "com.viber.voip",
            "com.microsoft.teams",
        ).forEach { put(it, "Messaging") }

        // Banking / UPI / Payments
        listOf(
            "com.google.android.apps.nbu.paisa.user",
            "com.google.android.apps.walletnfcrel",
            "com.phonepe.app",
            "net.one97.paytm",
            "in.org.npci.upiapp",
            "com.dreamplug.androidapp",
            "com.samsung.android.spay",
            "com.csam.icici.bank.imobile",
            "com.sbi.lotusintouch",
            "com.sbi.sbifreedomplus",
            "com.snapwork.hdfc",
            "com.axis.mobile",
            "com.kotak.bank.mobile",
            "com.mobikwik_new",
            "com.freecharge.android",
            "com.zerodha.kite3",
            "com.nextbillion.groww",
            "in.indwealth",
            "money.jupiter",
            "com.epifi.paisa",
        ).forEach { put(it, "Banking/UPI") }

        // Health
        listOf(
            "com.sec.android.app.shealth",
            "com.google.android.apps.healthdata",
            "com.google.android.apps.fitness",
            "com.strava",
            "com.fitbit.fitbitmobile",
            "com.myfitnesspal.android",
            "com.practo.fabric",
            "com.aranoah.healthkart.plus",
            "com.apollopharmacy.android",
            "com.medlife.pharmacy",
            "com.netmeds.marketplace",
        ).forEach { put(it, "Health") }

        // Auth / Password Managers
        listOf(
            "com.x8bit.bitwarden",
            "com.bitwarden.authenticator",
            "com.onepassword.android",
            "com.agilebits.onepassword",
            "com.authy.authy",
            "com.google.android.apps.authenticator2",
            "com.azure.authenticator",
            "keepass2android.keepass2android",
        ).forEach { put(it, "Auth/Vault") }
    }

    private val bankingTokens = setOf(
        "upi", "bank", "banking", "wallet", "paytm", "phonepe", "gpay",
        "bhim", "paisa", "icici", "hdfc", "sbi", "kotak", "axis",
    )
    private val healthTokens = setOf(
        "health", "fitness", "shealth", "medical", "pharma", "clinic", "hospital",
    )
    private val messagingTokens = setOf(
        "whatsapp", "telegram", "signal", "securesms", "messaging", "messages", "sms", "mms",
    )
    private val vaultTokens = setOf(
        "bitwarden", "1password", "onepassword", "keepass", "authenticator", "authy",
    )

    fun classify(packageName: String, appLabel: String = ""): AutoPrivacyDecision {
        val pkgLower = packageName.trim().lowercase()
        exactPrivateReasons[pkgLower]?.let { reason ->
            return AutoPrivacyDecision(PrivacyMode.PRIVATE, reason)
        }

        val tokens = (pkgLower.split('.', '_', '-', ' ') + appLabel.lowercase().split(' ', '_', '-', '/'))
            .filter { it.isNotBlank() }
            .toSet()

        if (tokens.any { it in bankingTokens }) {
            return AutoPrivacyDecision(PrivacyMode.PRIVATE, "Banking/UPI")
        }
        if (tokens.any { it in healthTokens }) {
            return AutoPrivacyDecision(PrivacyMode.PRIVATE, "Health")
        }
        if (tokens.any { it in messagingTokens }) {
            return AutoPrivacyDecision(PrivacyMode.PRIVATE, "Messaging")
        }
        if (tokens.any { it in vaultTokens }) {
            return AutoPrivacyDecision(PrivacyMode.PRIVATE, "Auth/Vault")
        }

        return AutoPrivacyDecision(PrivacyMode.VISIBLE, null)
    }

    /** Ensures metadata.app / metadata.package never contains paths or URLs rejected by the server. */
    fun sanitizeLabel(rawLabel: String, fallbackPackage: String): String {
        val cleaned = rawLabel
            .replace("://", " ")
            .replace('/', ' ')
            .replace('\\', ' ')
            .replace(Regex("\\s+"), " ")
            .trim()
        return cleaned.ifEmpty { sanitizePackage(fallbackPackage) }
    }

    fun sanitizePackage(rawPackage: String): String {
        val cleaned = rawPackage
            .replace("://", "")
            .replace('/', '.')
            .replace('\\', '.')
            .trim()
        return cleaned.ifEmpty { "unknown.package" }
    }

    fun mapAndroidCategory(category: Int): String = when (category) {
        ApplicationInfo.CATEGORY_GAME -> "game"
        ApplicationInfo.CATEGORY_AUDIO -> "audio"
        ApplicationInfo.CATEGORY_VIDEO -> "video"
        ApplicationInfo.CATEGORY_IMAGE -> "image"
        ApplicationInfo.CATEGORY_SOCIAL -> "social"
        ApplicationInfo.CATEGORY_NEWS -> "news"
        ApplicationInfo.CATEGORY_MAPS -> "maps"
        ApplicationInfo.CATEGORY_PRODUCTIVITY -> "productivity"
        ApplicationInfo.CATEGORY_ACCESSIBILITY -> "accessibility"
        else -> "app"
    }
}

data class ScannedAppInfo(
    val packageName: String,
    val appLabel: String,
    val isSystemApp: Boolean,
)

object InstalledAppsScanner {
    fun scanLaunchableApps(context: Context): List<ScannedAppInfo> {
        val pm = context.packageManager
        val launchIntent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        val resolved = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            pm.queryIntentActivities(
                launchIntent,
                PackageManager.ResolveInfoFlags.of(PackageManager.MATCH_ALL.toLong()),
            )
        } else {
            @Suppress("DEPRECATION")
            pm.queryIntentActivities(launchIntent, PackageManager.MATCH_ALL)
        }

        val byPkg = linkedMapOf<String, ScannedAppInfo>()
        for (ri in resolved) {
            val ai = ri.activityInfo?.applicationInfo ?: continue
            val pkg = ai.packageName?.trim().orEmpty()
            if (pkg.isEmpty() || pkg == context.packageName) continue
            if (byPkg.containsKey(pkg)) continue
            val label = PrivacyDefaults.sanitizeLabel(
                ri.loadLabel(pm)?.toString().orEmpty(),
                fallbackPackage = pkg,
            )
            val isSystem = (ai.flags and ApplicationInfo.FLAG_SYSTEM) != 0 &&
                (ai.flags and ApplicationInfo.FLAG_UPDATED_SYSTEM_APP) == 0
            byPkg[pkg] = ScannedAppInfo(
                packageName = pkg,
                appLabel = label,
                isSystemApp = isSystem,
            )
        }

        return byPkg.values.sortedWith(
            compareBy<ScannedAppInfo> { it.appLabel.lowercase() }.thenBy { it.packageName.lowercase() },
        )
    }

    fun resolveAppLabel(context: Context, packageName: String): String {
        val pm = context.packageManager
        return try {
            val ai = getAppInfo(pm, packageName)
            PrivacyDefaults.sanitizeLabel(pm.getApplicationLabel(ai).toString(), packageName)
        } catch (_: Exception) {
            PrivacyDefaults.sanitizePackage(packageName)
        }
    }

    fun resolveAppCategory(context: Context, packageName: String): String {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return "app"
        return try {
            val ai = getAppInfo(context.packageManager, packageName)
            PrivacyDefaults.mapAndroidCategory(ai.category)
        } catch (_: Exception) {
            "app"
        }
    }

    private fun getAppInfo(pm: PackageManager, packageName: String): ApplicationInfo =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            pm.getApplicationInfo(
                packageName,
                PackageManager.ApplicationInfoFlags.of(0L),
            )
        } else {
            @Suppress("DEPRECATION")
            pm.getApplicationInfo(packageName, 0)
        }
}
