package com.personaltelemetry.collector

import android.app.Application
import android.content.Context
import android.util.Base64
import androidx.room.Room
import androidx.test.core.app.ApplicationProvider
import androidx.work.ListenableWorker
import com.personaltelemetry.collector.data.EventDraft
import com.personaltelemetry.collector.data.QueueDao
import com.personaltelemetry.collector.data.QueueDatabase
import com.personaltelemetry.collector.data.SettingsStore
import com.personaltelemetry.collector.data.TokenCipher
import com.personaltelemetry.collector.network.IngestClient
import com.personaltelemetry.collector.network.TailnetUrlValidator
import com.personaltelemetry.collector.sync.IngestSyncWorker
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.net.InetAddress

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class QueueAndSyncTest {
    private lateinit var context: Context
    private lateinit var db: QueueDatabase
    private lateinit var dao: QueueDao
    private lateinit var server: MockWebServer

    private val testCipher = object : TokenCipher {
        override fun encrypt(plaintext: String): String =
            Base64.encodeToString(plaintext.toByteArray(Charsets.UTF_8), Base64.NO_WRAP)

        override fun decrypt(encoded: String): String =
            String(Base64.decode(encoded, Base64.NO_WRAP), Charsets.UTF_8)
    }

    @Before
    fun setUp() {
        context = ApplicationProvider.getApplicationContext()
        db = Room.inMemoryDatabaseBuilder(context, QueueDatabase::class.java)
            .allowMainThreadQueries()
            .build()
        dao = db.queueDao()
        server = MockWebServer()
        server.start(InetAddress.getByName("127.0.0.1"), 0)
    }

    @After
    fun tearDown() {
        server.shutdown()
        db.close()
    }

    @Test
    fun tailnetUrlValidatorPermitsOnlyCgnatAndTsNet() {
        assertTrue(TailnetUrlValidator.validate("http://100.75.204.81:8080/").valid)
        assertTrue(TailnetUrlValidator.validate("https://inspiron.tail1234.ts.net").valid)
        assertFalse(TailnetUrlValidator.validate("http://192.168.1.50:8080").valid)
        assertFalse(TailnetUrlValidator.validate("https://example.com").valid)
        assertFalse(TailnetUrlValidator.validate("ftp://100.75.204.81:8080").valid)
    }

    @Test
    fun roomQueueEnqueuesMonotonicallyQuarantines400AndRetries5xx() = runTest {
        val settings = SettingsStore(context, testCipher)
        settings.serverUrl = "http://127.0.0.1:${server.port}"
        settings.setDeviceToken("pth_testtoken")

        val client = IngestClient(allowLoopbackForTests = true)
        val firstState = dao.ensureInitialized(1_000L)
        assertEquals(1L, firstState.nextSeq)

        dao.enqueueEvents(
            listOf(
                EventDraft(
                    kind = "screen_session",
                    startUtcMs = 1_000L,
                    endUtcMs = 2_000L,
                    tzOffsetSecs = 19800,
                    metadataJson = """{"package":"com.good.app"}""",
                ),
                EventDraft(
                    kind = "screen_session",
                    startUtcMs = 2_000L,
                    endUtcMs = 3_000L,
                    tzOffsetSecs = 19800,
                    metadataJson = """{"package":"bad/path"}""",
                ),
            ),
        )
        assertEquals(2, dao.pendingCount())
        assertEquals(3L, dao.ensureInitialized().nextSeq)

        // Batch hits 400 -> isolates single events: seq 1 succeeds (200), seq 2 quarantined (400).
        server.enqueue(MockResponse().setResponseCode(400).setBody("""{"error":"path not allowed"}"""))
        server.enqueue(MockResponse().setResponseCode(200).setBody("""{"accepted":1,"duplicates":0,"highest_confirmed_seq":1,"flagged_future_timestamps":0}"""))
        server.enqueue(MockResponse().setResponseCode(400).setBody("""{"error":"path not allowed"}"""))

        val res = IngestSyncWorker.runSync(dao, settings, client)
        assertEquals("sync failed: ${settings.lastSyncStatus}", ListenableWorker.Result.success(), res)
        assertEquals(0, dao.pendingCount())
        assertEquals(1, dao.observeQuarantinedCount().first())
        val quarantined = dao.observeRecentQuarantined().first().single()
        assertEquals(2L, quarantined.seq)
        assertEquals(400, quarantined.httpStatus)
        assertTrue(quarantined.reason.contains("path not allowed"))
        assertTrue(quarantined.rawJson.contains("bad/path"))
        assertEquals("Uploaded 1 (dup=0, quarantined=1)", settings.lastSyncStatus)

        // Enqueue seq 3, verify 5xx returns Result.retry() and preserves seq 3 safely in queue.
        dao.enqueueEvents(
            listOf(
                EventDraft(
                    kind = "usage_checkpoint",
                    startUtcMs = 3_000L,
                    endUtcMs = 4_000L,
                    tzOffsetSecs = 19800,
                    metadataJson = """{"trigger":"manual"}""",
                ),
            ),
        )
        server.enqueue(MockResponse().setResponseCode(503).setBody("server busy"))
        val retryRes = IngestSyncWorker.runSync(dao, settings, client)
        assertEquals(ListenableWorker.Result.retry(), retryRes)
        assertEquals(1, dao.pendingCount())

        // Verify 401 returns failure while leaving event in queue.
        server.enqueue(MockResponse().setResponseCode(401).setBody("""{"error":"revoked"}"""))
        val unauthRes = IngestSyncWorker.runSync(dao, settings, client)
        assertEquals(ListenableWorker.Result.failure(), unauthRes)
        assertEquals(1, dao.pendingCount())
        assertTrue(settings.authErrorWarning.contains("401"))
    }
}
