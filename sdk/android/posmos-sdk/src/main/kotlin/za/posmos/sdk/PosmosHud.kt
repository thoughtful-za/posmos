package za.posmos.sdk

import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.posmos_core.GuidanceArrow
import uniffi.posmos_core.ScanFrameState

@Composable
fun PosmosHud(
    state: ScanFrameState,
    recording: Boolean,
    receiptBox: FloatArray? = null,
    imageWidth: Float = 720f,
    imageHeight: Float = 1280f,
) {
    Box(Modifier.fillMaxSize()) {
        ReceiptCorners(receiptBox, imageWidth, imageHeight)
        Column(
            modifier = Modifier.align(Alignment.Center),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            val hint = if (state.needsMoreLight) "Move to a brighter place" else state.prompt
            val view = androidx.compose.ui.platform.LocalView.current
            androidx.compose.runtime.LaunchedEffect(state.needsMoreLight) {
                if (state.needsMoreLight) {
                    view.announceForAccessibility("Move to a brighter place")
                }
            }
            if (hint.isNotEmpty()) {
                Text(
                    text = hint,
                    color = Color.White,
                    fontWeight = FontWeight.SemiBold,
                    modifier = Modifier
                        .clip(RoundedCornerShape(50))
                        .background(PosmosTheme.Surface.copy(alpha = 0.85f))
                        .padding(horizontal = 16.dp, vertical = 8.dp),
                )
            }
            Text(
                text = arrowGlyph(state.guidance),
                color = PosmosTheme.Sky,
                fontSize = 48.sp,
                modifier = Modifier.alpha(if (state.guidance == GuidanceArrow.LOCKED) 0f else 1f),
            )
            Text(
                text = "${state.lockPercent.toInt()}%",
                color = Color.White,
                fontSize = 64.sp,
                fontWeight = FontWeight.Bold,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                val locks = listOf(
                    state.fieldLocks.dateTime,
                    state.fieldLocks.terminalId,
                    state.fieldLocks.uti,
                    state.fieldLocks.rrn,
                    state.fieldLocks.authCode,
                    state.fieldLocks.responseCode,
                    state.fieldLocks.totalAmountCents,
                )
                locks.forEach { locked ->
                    Box(
                        Modifier
                            .size(12.dp)
                            .clip(CircleShape)
                            .background(if (locked) PosmosTheme.Success else PosmosTheme.IndigoSoft.copy(alpha = 0.35f)),
                    )
                }
            }
        }

        if (recording) {
            val pulse by rememberInfiniteTransition(label = "rec").animateFloat(
                initialValue = 0.25f,
                targetValue = 1f,
                animationSpec = infiniteRepeatable(tween(800), RepeatMode.Reverse),
                label = "recPulse",
            )
            Row(
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(16.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Box(
                    Modifier
                        .size(10.dp)
                        .clip(CircleShape)
                        .background(PosmosTheme.Danger)
                        .alpha(pulse),
                )
                Text("REC", color = PosmosTheme.Danger, fontWeight = FontWeight.Bold, fontSize = 12.sp)
            }
        }
    }
}

@Composable
private fun ReceiptCorners(box: FloatArray?, imageWidth: Float, imageHeight: Float) {
    Canvas(Modifier.fillMaxSize()) {
        val source = box ?: floatArrayOf(0.22f, 0.18f, 0.78f, 0.86f)
        val mapped = fillCenterRect(
            source[0],
            source[1],
            source[2],
            source[3],
            imageWidth.coerceAtLeast(1f),
            imageHeight.coerceAtLeast(1f),
            size.width,
            size.height,
        )
        val length = 28.dp.toPx()
        val stroke = 4.dp.toPx()
        val corners = listOf(
            Offset(mapped[0], mapped[1]) to (Offset(1f, 0f) to Offset(0f, 1f)),
            Offset(mapped[2], mapped[1]) to (Offset(-1f, 0f) to Offset(0f, 1f)),
            Offset(mapped[0], mapped[3]) to (Offset(1f, 0f) to Offset(0f, -1f)),
            Offset(mapped[2], mapped[3]) to (Offset(-1f, 0f) to Offset(0f, -1f)),
        )
        for ((origin, arms) in corners) {
            drawLine(
                color = PosmosTheme.Sky,
                start = origin + Offset(arms.first.x * length, arms.first.y * length),
                end = origin,
                strokeWidth = stroke,
                cap = StrokeCap.Square,
            )
            drawLine(
                color = PosmosTheme.Sky,
                start = origin,
                end = origin + Offset(arms.second.x * length, arms.second.y * length),
                strokeWidth = stroke,
                cap = StrokeCap.Square,
            )
        }
    }
}

@Composable
fun PosmosCompletion(
    result: PosmosScanResult,
    canReportFault: Boolean,
    onOk: () -> Unit,
    onReportFault: () -> Unit,
) {
    val title = when (result.outcome) {
        PosmosScanOutcome.Done -> "Done"
        PosmosScanOutcome.Duplicate -> "Duplicate"
        PosmosScanOutcome.Rejected, PosmosScanOutcome.Failed -> "Rejected"
    }
    val color = when (result.outcome) {
        PosmosScanOutcome.Done -> PosmosTheme.Success
        PosmosScanOutcome.Duplicate -> PosmosTheme.Amber
        PosmosScanOutcome.Rejected, PosmosScanOutcome.Failed -> PosmosTheme.Danger
    }
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(PosmosTheme.Background),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(title, color = color, fontSize = 40.sp, fontWeight = FontWeight.Bold)
        Spacer(Modifier.height(24.dp))
        Button(
            onClick = onOk,
            colors = ButtonDefaults.buttonColors(containerColor = PosmosTheme.Indigo),
        ) { Text("OK") }
        if (canReportFault && result.outcome == PosmosScanOutcome.Failed) {
            TextButton(onClick = onReportFault) {
                Text("Report fault", color = PosmosTheme.Amber)
            }
        }
    }
}

private fun arrowGlyph(guidance: GuidanceArrow): String = when (guidance) {
    GuidanceArrow.UP -> "↑"
    GuidanceArrow.DOWN -> "↓"
    GuidanceArrow.LEFT -> "←"
    GuidanceArrow.RIGHT -> "→"
    GuidanceArrow.FLATTEN -> "▭"
    GuidanceArrow.CLOSER -> "＋"
    GuidanceArrow.BACK -> "－"
    GuidanceArrow.HOLD_STEADY -> "◎"
    GuidanceArrow.LOCKED -> "✓"
}
