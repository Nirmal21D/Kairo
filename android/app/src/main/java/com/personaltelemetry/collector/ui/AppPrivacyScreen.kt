package com.personaltelemetry.collector.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.Search
import androidx.compose.material.icons.rounded.Shield
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.personaltelemetry.collector.TelemetryApp
import com.personaltelemetry.collector.data.AppPrivacyRuleEntity
import com.personaltelemetry.collector.data.PrivacyMode
import com.personaltelemetry.collector.ui.theme.StatusPill
import com.personaltelemetry.collector.ui.theme.SurfaceCard
import com.personaltelemetry.collector.ui.theme.TelemetryColors
import kotlinx.coroutines.launch

private enum class PrivacyFilter(val label: String) {
    ALL("All"),
    PRIVATE("Protected"),
    OMIT("Omitted"),
    VISIBLE("Visible"),
}

@Composable
fun AppPrivacyScreen(
    app: TelemetryApp,
    padding: PaddingValues,
    rules: List<AppPrivacyRuleEntity>,
    appReviewDone: Boolean,
    onConfirmReview: () -> Unit,
    onRefreshApps: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    var query by remember { mutableStateOf("") }
    var filter by remember { mutableStateOf(PrivacyFilter.ALL) }

    val filtered = remember(rules, query, filter) {
        val q = query.trim().lowercase()
        rules.filter { rule ->
            val matchesMode = when (filter) {
                PrivacyFilter.ALL -> true
                PrivacyFilter.PRIVATE -> rule.mode == PrivacyMode.PRIVATE.storageKey
                PrivacyFilter.OMIT -> rule.mode == PrivacyMode.OMIT.storageKey
                PrivacyFilter.VISIBLE -> rule.mode == PrivacyMode.VISIBLE.storageKey
            }
            val matchesSearch = q.isEmpty() ||
                rule.appLabel.lowercase().contains(q) ||
                rule.packageName.lowercase().contains(q)
            matchesMode && matchesSearch
        }
    }

    val privateList = remember(filtered) {
        filtered.filter { it.mode == PrivacyMode.PRIVATE.storageKey }
    }
    val omitList = remember(filtered) {
        filtered.filter { it.mode == PrivacyMode.OMIT.storageKey }
    }
    val visibleList = remember(filtered) {
        filtered.filter { it.mode == PrivacyMode.VISIBLE.storageKey }
    }

    val totalPrivate = rules.count { it.mode == PrivacyMode.PRIVATE.storageKey }
    val totalOmit = rules.count { it.mode == PrivacyMode.OMIT.storageKey }
    val totalVisible = rules.count { it.mode == PrivacyMode.VISIBLE.storageKey }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(padding)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        SurfaceCard(
            containerColor = if (appReviewDone) TelemetryColors.Surface else TelemetryColors.SecondaryBg,
            borderColor = if (appReviewDone) TelemetryColors.Border else TelemetryColors.Secondary.copy(alpha = 0.45f),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(
                        Icons.Rounded.Shield,
                        contentDescription = null,
                        tint = if (appReviewDone) TelemetryColors.Ok else TelemetryColors.Secondary,
                        modifier = Modifier.size(18.dp),
                    )
                    Text(
                        if (appReviewDone) "Privacy Shield Active" else "Review Installed Apps",
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
                StatusPill(
                    label = "${totalPrivate + totalOmit} shielded",
                    fg = TelemetryColors.Ok,
                    bg = TelemetryColors.OkBg,
                )
            }
            Text(
                "Banking/UPI, Health, Messaging & Vault apps default to Protected ((private)). Omit drops events completely.",
                style = MaterialTheme.typography.bodySmall,
                color = TelemetryColors.TextSecondary,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                if (!appReviewDone) {
                    Button(
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(10.dp),
                        onClick = onConfirmReview,
                    ) {
                        Text("Confirm (${rules.size})", maxLines = 1, softWrap = false)
                    }
                }
                OutlinedButton(
                    modifier = if (appReviewDone) Modifier.fillMaxWidth() else Modifier.weight(1f),
                    shape = RoundedCornerShape(10.dp),
                    onClick = onRefreshApps,
                ) {
                    Icon(Icons.Rounded.Refresh, contentDescription = null, modifier = Modifier.size(16.dp))
                    Spacer(Modifier.size(6.dp))
                    Text("Rescan Apps", maxLines = 1, softWrap = false)
                }
            }
        }

        OutlinedTextField(
            value = query,
            onValueChange = { query = it },
            placeholder = { Text("Search apps or packages…") },
            leadingIcon = { Icon(Icons.Rounded.Search, contentDescription = null) },
            singleLine = true,
            shape = RoundedCornerShape(12.dp),
            modifier = Modifier.fillMaxWidth(),
        )

        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
        ) {
            val counts = mapOf(
                PrivacyFilter.ALL to rules.size,
                PrivacyFilter.PRIVATE to totalPrivate,
                PrivacyFilter.OMIT to totalOmit,
                PrivacyFilter.VISIBLE to totalVisible,
            )
            PrivacyFilter.entries.forEach { f ->
                FilterChip(
                    selected = filter == f,
                    onClick = { filter = f },
                    label = { Text("${f.label} (${counts[f] ?: 0})") },
                )
            }
        }

        LazyColumn(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            if (filter == PrivacyFilter.ALL) {
                if (privateList.isNotEmpty()) {
                    item(key = "hdr_private") {
                        PrivacySectionHeader(
                            title = "Protected Apps",
                            count = privateList.size,
                            fg = TelemetryColors.Secondary,
                            bg = TelemetryColors.SecondaryBg,
                        )
                    }
                    items(privateList, key = { it.packageName }) { rule ->
                        AppPrivacyRowCard(
                            rule = rule,
                            onModeChange = { nextMode ->
                                scope.launch {
                                    app.queueDao.updatePrivacyMode(rule.packageName, nextMode.storageKey)
                                }
                            },
                        )
                    }
                }

                if (omitList.isNotEmpty()) {
                    item(key = "hdr_omit") {
                        PrivacySectionHeader(
                            title = "Omitted Apps",
                            count = omitList.size,
                            fg = TelemetryColors.Err,
                            bg = TelemetryColors.ErrBg,
                        )
                    }
                    items(omitList, key = { it.packageName }) { rule ->
                        AppPrivacyRowCard(
                            rule = rule,
                            onModeChange = { nextMode ->
                                scope.launch {
                                    app.queueDao.updatePrivacyMode(rule.packageName, nextMode.storageKey)
                                }
                            },
                        )
                    }
                }

                if (visibleList.isNotEmpty()) {
                    item(key = "hdr_visible") {
                        PrivacySectionHeader(
                            title = "Visible Apps",
                            count = visibleList.size,
                            fg = TelemetryColors.AccentStrong,
                            bg = TelemetryColors.AccentBg,
                        )
                    }
                    items(visibleList, key = { it.packageName }) { rule ->
                        AppPrivacyRowCard(
                            rule = rule,
                            onModeChange = { nextMode ->
                                scope.launch {
                                    app.queueDao.updatePrivacyMode(rule.packageName, nextMode.storageKey)
                                }
                            },
                        )
                    }
                }
            } else {
                items(filtered, key = { it.packageName }) { rule ->
                    AppPrivacyRowCard(
                        rule = rule,
                        onModeChange = { nextMode ->
                            scope.launch {
                                app.queueDao.updatePrivacyMode(rule.packageName, nextMode.storageKey)
                            }
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun PrivacySectionHeader(
    title: String,
    count: Int,
    fg: Color,
    bg: Color,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(top = 4.dp, bottom = 2.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            title,
            style = MaterialTheme.typography.labelLarge,
            fontWeight = FontWeight.Bold,
            color = TelemetryColors.TextSecondary,
        )
        StatusPill(label = "$count", fg = fg, bg = bg)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AppPrivacyRowCard(
    rule: AppPrivacyRuleEntity,
    onModeChange: (PrivacyMode) -> Unit,
) {
    val activeMode = PrivacyMode.fromStorage(rule.mode)
    val iconBitmap = rememberAppIcon(rule.packageName)

    SurfaceCard(modifier = Modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (iconBitmap != null) {
                Image(
                    bitmap = iconBitmap,
                    contentDescription = null,
                    modifier = Modifier
                        .size(40.dp)
                        .clip(RoundedCornerShape(10.dp)),
                )
            } else {
                Box(
                    modifier = Modifier
                        .size(40.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(TelemetryColors.SurfaceHigh),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        rule.appLabel.firstOrNull()?.uppercase() ?: "?",
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.Bold,
                        color = TelemetryColors.AccentStrong,
                    )
                }
            }

            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        rule.appLabel,
                        style = MaterialTheme.typography.bodyLarge,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    rule.autoReason?.let { reason ->
                        StatusPill(
                            label = reason,
                            fg = TelemetryColors.Secondary,
                            bg = TelemetryColors.SecondaryBg,
                        )
                    }
                }
                Text(
                    rule.packageName,
                    style = MaterialTheme.typography.bodySmall,
                    color = TelemetryColors.TextMuted,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }

        HorizontalDivider(color = TelemetryColors.Border.copy(alpha = 0.5f))

        SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth()) {
            PrivacyMode.entries.forEachIndexed { idx, candidate ->
                val selected = activeMode == candidate
                val label = when (candidate) {
                    PrivacyMode.VISIBLE -> "Visible"
                    PrivacyMode.PRIVATE -> "Private"
                    PrivacyMode.OMIT -> "Omit"
                }
                SegmentedButton(
                    selected = selected,
                    onClick = { if (!selected) onModeChange(candidate) },
                    shape = SegmentedButtonDefaults.itemShape(index = idx, count = PrivacyMode.entries.size),
                    colors = SegmentedButtonDefaults.colors(
                        activeContainerColor = when (candidate) {
                            PrivacyMode.VISIBLE -> TelemetryColors.AccentBg
                            PrivacyMode.PRIVATE -> TelemetryColors.SecondaryBg
                            PrivacyMode.OMIT -> TelemetryColors.ErrBg
                        },
                        activeContentColor = when (candidate) {
                            PrivacyMode.VISIBLE -> TelemetryColors.TextPrimary
                            PrivacyMode.PRIVATE -> TelemetryColors.Secondary
                            PrivacyMode.OMIT -> TelemetryColors.Err
                        },
                    ),
                    label = { Text(label, style = MaterialTheme.typography.labelMedium) },
                )
            }
        }
    }
}
