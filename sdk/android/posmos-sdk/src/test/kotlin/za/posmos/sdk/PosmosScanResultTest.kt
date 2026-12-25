package za.posmos.sdk

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PosmosScanResultTest {
    @Test
    fun doneResponseKeepsServerInternalId() {
        val parsed = parseScanSubmitResponse(
            JSONObject(
                """{"outcome":"Done","internal_id":"11111111-2222-3333-4444-555555555555"}""",
            ),
        )
        val result = scanResultFromSubmit(parsed)
        assertEquals(PosmosScanOutcome.Done, result.outcome)
        assertEquals("11111111-2222-3333-4444-555555555555", result.internalId)
    }

    @Test
    fun duplicateResponseKeepsOriginalInternalId() {
        val parsed = parseScanSubmitResponse(
            JSONObject(
                """{"outcome":"Duplicate","internal_id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"}""",
            ),
        )
        val result = scanResultFromSubmit(parsed)
        assertEquals(PosmosScanOutcome.Duplicate, result.outcome)
        assertEquals("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", result.internalId)
    }

    @Test
    fun rejectedResponseHasNullInternalId() {
        val parsed = parseScanSubmitResponse(
            JSONObject("""{"outcome":"Rejected","internal_id":null}"""),
        )
        val result = scanResultFromSubmit(parsed)
        assertEquals(PosmosScanOutcome.Rejected, result.outcome)
        assertNull(result.internalId)
    }

    @Test
    fun missingInternalIdIsNull() {
        val parsed = parseScanSubmitResponse(JSONObject("""{"outcome":"Rejected"}"""))
        assertNull(parsed.internalId)
        assertNull(scanResultFromSubmit(parsed).internalId)
    }

    @Test
    fun failedResultHasNullInternalId() {
        val result = PosmosScanResult.failed()
        assertEquals(PosmosScanOutcome.Failed, result.outcome)
        assertNull(result.internalId)
    }

    @Test
    fun paymentIdAndReasonAreReadWhenPresent() {
        val parsed = parseScanSubmitResponse(
            JSONObject(
                """{"outcome":"Rejected","payment_id":null,"internal_id":null,"reason":"terminal_not_allowed"}""",
            ),
        )
        val result = scanResultFromSubmit(parsed)
        assertEquals(PosmosScanOutcome.Rejected, result.outcome)
        assertEquals("terminal_not_allowed", result.reason)
        assertNull(result.paymentId)
    }
}
