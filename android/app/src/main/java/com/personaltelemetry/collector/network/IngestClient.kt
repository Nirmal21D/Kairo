package com.personaltelemetry.collector.network

import com.personaltelemetry.collector.data.OutboundEventEntity
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.io.IOException
import java.util.concurrent.TimeUnit

@Serializable
data class IngestEventDto(
    val seq: Long,
    val source: String,
    val kind: String,
    @SerialName("start_utc_ms") val startUtcMs: Long,
    @SerialName("end_utc_ms") val endUtcMs: Long,
    @SerialName("tz_offset_secs") val tzOffsetSecs: Int,
    val value: Double? = null,
    val metadata: JsonObject = JsonObject(emptyMap()),
)

@Serializable
data class IngestBatchRequestDto(
    val epoch: String,
    val events: List<IngestEventDto>,
)

@Serializable
data class IngestBatchResponseDto(
    val accepted: Int = 0,
    val duplicates: Int = 0,
    @SerialName("highest_confirmed_seq") val highestConfirmedSeq: Long? = null,
    @SerialName("flagged_future_timestamps") val flaggedFutureTimestamps: Int = 0,
)

sealed interface IngestResult {
    data class Ok(val response: IngestBatchResponseDto) : IngestResult
    data class BadRequest400(val reason: String) : IngestResult
    data class Unauthorized401(val reason: String) : IngestResult
    data class RetryableError(val detail: String) : IngestResult
}

data class ConnectionTestResult(
    val ok: Boolean,
    val message: String,
)

class IngestClient(
    private val allowLoopbackForTests: Boolean = false,
    private val http: OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(15, TimeUnit.SECONDS)
        .writeTimeout(15, TimeUnit.SECONDS)
        .build(),
) {
    private val json = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
    }

    fun toDto(ev: OutboundEventEntity): IngestEventDto {
        val metaObj = try {
            json.parseToJsonElement(ev.metadataJson).jsonObject
        } catch (_: Exception) {
            JsonObject(emptyMap())
        }
        return IngestEventDto(
            seq = ev.seq,
            source = ev.source,
            kind = ev.kind,
            startUtcMs = ev.startUtcMs,
            endUtcMs = ev.endUtcMs,
            tzOffsetSecs = ev.tzOffsetSecs,
            value = ev.value,
            metadata = metaObj,
        )
    }

    fun encodeSingleEventJson(ev: OutboundEventEntity): String =
        json.encodeToString(IngestEventDto.serializer(), toDto(ev))

    suspend fun testConnection(rawServerUrl: String, token: String): ConnectionTestResult =
        withContext(Dispatchers.IO) {
            val urlCheck = TailnetUrlValidator.validate(rawServerUrl, allowLoopbackForTests)
            if (!urlCheck.valid) {
                return@withContext ConnectionTestResult(false, urlCheck.error)
            }
            val cleanToken = token.trim()
            if (cleanToken.isEmpty()) {
                return@withContext ConnectionTestResult(false, "Device token is empty.")
            }

            // 1. Verify Tailscale / server reachability via /health
            val healthReq = Request.Builder()
                .url("${urlCheck.normalizedUrl}/health")
                .get()
                .build()
            try {
                http.newCall(healthReq).execute().use { resp ->
                    if (!resp.isSuccessful) {
                        return@withContext ConnectionTestResult(
                            false,
                            "Health check failed: HTTP ${resp.code}",
                        )
                    }
                }
            } catch (e: IOException) {
                return@withContext ConnectionTestResult(
                    false,
                    "Cannot reach ${urlCheck.normalizedUrl} (check Tailscale): ${e.message}",
                )
            }

            // 2. Verify bearer token via empty batch POST /v1/ingest
            return@withContext when (val ping = sendBatch(urlCheck.normalizedUrl, cleanToken, "conn-test", emptyList())) {
                is IngestResult.Ok -> ConnectionTestResult(
                    true,
                    "Connected to ${urlCheck.normalizedUrl} and bearer token verified.",
                )
                is IngestResult.Unauthorized401 -> ConnectionTestResult(
                    false,
                    "Server reachable, but token rejected (401): ${ping.reason}",
                )
                is IngestResult.BadRequest400 -> ConnectionTestResult(
                    false,
                    "Unexpected 400 response: ${ping.reason}",
                )
                is IngestResult.RetryableError -> ConnectionTestResult(
                    false,
                    "Connection check failed: ${ping.detail}",
                )
            }
        }

    suspend fun sendBatch(
        rawServerUrl: String,
        token: String,
        epoch: String,
        events: List<OutboundEventEntity>,
    ): IngestResult = withContext(Dispatchers.IO) {
        val urlCheck = TailnetUrlValidator.validate(rawServerUrl, allowLoopbackForTests)
        if (!urlCheck.valid) {
            return@withContext IngestResult.RetryableError(urlCheck.error)
        }
        val cleanToken = token.trim()
        if (cleanToken.isEmpty()) {
            return@withContext IngestResult.Unauthorized401("missing bearer token")
        }

        val payload = IngestBatchRequestDto(
            epoch = epoch,
            events = events.map(::toDto),
        )
        val bodyStr = json.encodeToString(IngestBatchRequestDto.serializer(), payload)
        val req = Request.Builder()
            .url("${urlCheck.normalizedUrl}/v1/ingest")
            .header("Authorization", "Bearer $cleanToken")
            .header("User-Agent", "personal-telemetry-android/0.1-m1")
            .post(bodyStr.toRequestBody(JSON_MEDIA))
            .build()

        try {
            http.newCall(req).execute().use { resp ->
                val respText = resp.body?.string().orEmpty()
                when (resp.code) {
                    in 200..299 -> {
                        val parsed = try {
                            json.decodeFromString(IngestBatchResponseDto.serializer(), respText)
                        } catch (e: Exception) {
                            return@withContext IngestResult.RetryableError(
                                "invalid 200 JSON from server: ${e.message}",
                            )
                        }
                        IngestResult.Ok(parsed)
                    }
                    400 -> IngestResult.BadRequest400(respText.ifBlank { "HTTP 400 Bad Request" })
                    401 -> IngestResult.Unauthorized401(respText.ifBlank { "HTTP 401 Unauthorized" })
                    else -> IngestResult.RetryableError("HTTP ${resp.code}: $respText")
                }
            }
        } catch (e: IOException) {
            IngestResult.RetryableError("network error: ${e.message ?: e.javaClass.simpleName}")
        }
    }

    companion object {
        private val JSON_MEDIA = "application/json; charset=utf-8".toMediaType()
    }
}
