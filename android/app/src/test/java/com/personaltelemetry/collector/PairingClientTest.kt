package com.personaltelemetry.collector.network

import kotlinx.coroutines.test.runTest
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PairingClientTest {
    @Test
    fun parsePairingUriExtractsUrlAndCode() {
        val parsed = IngestClient.parsePairingUri(
            "kairo://pair?url=http%3A%2F%2F100.75.204.81%3A8080&code=KAIRO-ABCD-2345",
        )
        assertEquals("http://100.75.204.81:8080" to "KAIRO-ABCD-2345", parsed)
        assertNull(IngestClient.parsePairingUri("https://example.com/foo"))
        assertNull(IngestClient.parsePairingUri("kairo://pair?url=http://100.75.204.81:8080"))
    }

    @Test
    fun claimPairingCodeParsesIssuedToken() = runTest {
        val server = MockWebServer()
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setBody(
                    """{"device_id":"dev_1","device_name":"a33-phone","device_kind":"phone","bearer_token":"pth_secret123","token_prefix":"pth_secret12"}""",
                ),
        )
        server.start(java.net.InetAddress.getByName("127.0.0.1"), 0)
        try {
            val client = IngestClient(allowLoopbackForTests = true)
            val baseUrl = "http://127.0.0.1:${server.port}"
            val res = client.claimPairingCode(baseUrl, "KAIRO-ABCD-2345", "a33-phone")
            assertTrue("Expected Ok but got $res", res is PairClaimResult.Ok)
            val ok = res as PairClaimResult.Ok
            assertEquals("pth_secret123", ok.response.bearerToken)
            assertEquals("a33-phone", ok.response.deviceName)
        } finally {
            server.shutdown()
        }
    }
}
