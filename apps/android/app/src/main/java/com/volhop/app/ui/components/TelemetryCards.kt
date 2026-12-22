package com.volhop.app.ui.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Bluetooth
import androidx.compose.material.icons.rounded.SwapHoriz
import androidx.compose.material.icons.rounded.Wifi
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.volhop.app.model.RecommendationState
import com.volhop.app.model.SwitchMode
import com.volhop.app.model.TransportKind
import com.volhop.app.model.TransportMetrics
import com.volhop.app.model.TransportScore
import com.volhop.app.ui.theme.VolhopColors
import com.volhop.app.ui.theme.VolhopRadii
import com.volhop.app.ui.theme.VolhopTextStyles

@Composable
fun RecommendationBanner(
    activeTransport: TransportKind,
    switchMode: SwitchMode,
    rec: RecommendationState,
    wifiReachable: Boolean = true,
    btReachable: Boolean = false,
    onSelectMode: (SwitchMode) -> Unit,
    onSwitchNow: (TransportKind) -> Unit,
) {
    val isIdle = !wifiReachable && !btReachable && !rec.emergency
    val nextTransport = activeTransport.other()
    val targetReachable = if (nextTransport == TransportKind.BLUETOOTH) btReachable else wifiReachable

    val targetAccent by animateColorAsState(
        targetValue = when {
            rec.emergency -> VolhopColors.Critical
            isIdle -> VolhopColors.TextMuted
            rec.scoreDelta >= 15f -> VolhopColors.Warn
            else -> VolhopColors.Healthy
        },
        animationSpec = tween(250),
        label = "bannerAccent",
    )
    val cardBorderColor by animateColorAsState(
        targetValue = if (isIdle) VolhopColors.Border else targetAccent.copy(alpha = 0.55f),
        animationSpec = tween(250),
        label = "bannerBorder",
    )
    val nextAccent = if (nextTransport == TransportKind.BLUETOOTH) VolhopColors.Bluetooth else VolhopColors.Wifi
    val phaseLabel = if (isIdle) "IDLE" else rec.phase.label

    Surface(
        shape = RoundedCornerShape(VolhopRadii.Card),
        color = VolhopColors.SurfaceElevated,
        border = BorderStroke(1.dp, cardBorderColor),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .background(
                    if (isIdle) {
                        Brush.horizontalGradient(listOf(Color.Transparent, Color.Transparent))
                    } else {
                        Brush.horizontalGradient(
                            listOf(targetAccent.copy(alpha = 0.14f), Color.Transparent),
                        )
                    }
                ),
        ) {
            Column(
                modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                // Full-width headline so short messages never wrap awkwardly beside the switch button
                Text(
                    text = rec.verdict,
                    color = VolhopColors.TextPrimary,
                    fontWeight = FontWeight.Bold,
                    fontSize = 14.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )

                // Phase badge + delta on left, Switch pill on right
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Surface(
                            shape = RoundedCornerShape(999.dp),
                            color = targetAccent.copy(alpha = if (isIdle) 0.12f else 0.18f),
                            border = BorderStroke(1.dp, targetAccent.copy(alpha = if (isIdle) 0.30f else 0.42f)),
                        ) {
                            Text(
                                text = phaseLabel,
                                modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                                style = VolhopTextStyles.tabularMono(
                                    fontSize = 9.5.sp,
                                    fontWeight = FontWeight.Bold,
                                    color = targetAccent,
                                ),
                            )
                        }
                        Text(
                            text = "Δ = ${"%+.1f".format(rec.scoreDelta)}",
                            style = VolhopTextStyles.tabularMono(
                                fontSize = 11.sp,
                                fontWeight = FontWeight.SemiBold,
                                color = VolhopColors.TextMuted,
                            ),
                        )
                    }

                    Button(
                        onClick = { onSwitchNow(nextTransport) },
                        shape = RoundedCornerShape(VolhopRadii.Control),
                        contentPadding = PaddingValues(horizontal = 11.dp, vertical = 0.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = if (targetReachable) nextAccent.copy(alpha = 0.18f) else VolhopColors.Surface,
                            contentColor = if (targetReachable) nextAccent else VolhopColors.TextMuted,
                        ),
                        border = BorderStroke(
                            1.dp,
                            if (targetReachable) nextAccent.copy(alpha = 0.55f) else VolhopColors.Border,
                        ),
                        modifier = Modifier
                            .height(30.dp)
                            .alpha(if (targetReachable) 1f else 0.55f),
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.SwapHoriz,
                            contentDescription = null,
                            modifier = Modifier.size(14.dp),
                        )
                        Spacer(Modifier.width(4.dp))
                        Text(
                            text = if (nextTransport == TransportKind.BLUETOOTH) "Switch → BT" else "Switch → Wi-Fi",
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Bold,
                            maxLines = 1,
                        )
                    }
                }

                // Balanced 2×2 equal-width grid (eliminates orphan Lock BT chip)
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                        ModeChip(
                            mode = SwitchMode.RecommendOnly,
                            selected = switchMode == SwitchMode.RecommendOnly,
                            onSelect = onSelectMode,
                            modifier = Modifier.weight(1f),
                        )
                        ModeChip(
                            mode = SwitchMode.AutoSwitch,
                            selected = switchMode == SwitchMode.AutoSwitch,
                            onSelect = onSelectMode,
                            modifier = Modifier.weight(1f),
                        )
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                        ModeChip(
                            mode = SwitchMode.ManualLock(TransportKind.WIFI),
                            selected = switchMode == SwitchMode.ManualLock(TransportKind.WIFI),
                            onSelect = onSelectMode,
                            modifier = Modifier.weight(1f),
                        )
                        ModeChip(
                            mode = SwitchMode.ManualLock(TransportKind.BLUETOOTH),
                            selected = switchMode == SwitchMode.ManualLock(TransportKind.BLUETOOTH),
                            onSelect = onSelectMode,
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ModeChip(
    mode: SwitchMode,
    selected: Boolean,
    onSelect: (SwitchMode) -> Unit,
    modifier: Modifier = Modifier,
) {
    val chipColor = if (mode is SwitchMode.ManualLock && mode.target == TransportKind.BLUETOOTH) {
        VolhopColors.Bluetooth
    } else {
        VolhopColors.Wifi
    }
    val bg by animateColorAsState(
        targetValue = if (selected) chipColor.copy(alpha = 0.22f) else VolhopColors.Surface,
        animationSpec = tween(200),
        label = "modeChipBg",
    )
    val borderColor by animateColorAsState(
        targetValue = if (selected) chipColor else VolhopColors.Border,
        animationSpec = tween(200),
        label = "modeChipBorder",
    )
    val textColor by animateColorAsState(
        targetValue = if (selected) VolhopColors.TextPrimary else VolhopColors.TextMuted,
        animationSpec = tween(200),
        label = "modeChipText",
    )
    Surface(
        onClick = { onSelect(mode) },
        shape = RoundedCornerShape(VolhopRadii.Control),
        color = bg,
        border = BorderStroke(1.dp, borderColor),
        modifier = modifier,
    ) {
        Text(
            text = mode.label,
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 7.dp),
            fontSize = 11.5.sp,
            fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
            color = textColor,
            textAlign = TextAlign.Center,
            maxLines = 1,
        )
    }
}

@Composable
fun TransportTelemetryCard(
    title: String,
    lossLabel: String,
    accent: Color,
    isActive: Boolean,
    metrics: TransportMetrics,
    score: TransportScore,
    modifier: Modifier = Modifier,
) {
    val isWifi = accent == VolhopColors.Wifi
    val disqualified = score.disqualifiedReason != null
    val scoreColor by animateColorAsState(
        targetValue = when {
            !metrics.reachable -> VolhopColors.TextMuted
            disqualified -> VolhopColors.Critical
            else -> accent
        },
        animationSpec = tween(240),
        label = "scoreTextColor",
    )
    val borderColor by animateColorAsState(
        targetValue = if (isActive) accent.copy(alpha = if (metrics.reachable) 0.72f else 0.42f) else VolhopColors.Border,
        animationSpec = tween(260),
        label = "transportBorderColor",
    )
    val borderWidth by animateDpAsState(
        targetValue = if (isActive && metrics.reachable) 1.5.dp else 1.dp,
        animationSpec = tween(260),
        label = "transportBorderWidth",
    )
    val animatedScore by animateFloatAsState(
        targetValue = score.score.coerceIn(0f, 100f),
        animationSpec = tween(280),
        label = "scoreNumber",
    )
    val animatedProgress by animateFloatAsState(
        targetValue = (score.score / 100f).coerceIn(0f, 1f),
        animationSpec = tween(320),
        label = "scoreProgress",
    )
    val pillBg by animateColorAsState(
        targetValue = if (isActive) accent.copy(alpha = 0.20f) else VolhopColors.BackgroundAlt,
        animationSpec = tween(240),
        label = "pillBg",
    )
    val pillText by animateColorAsState(
        targetValue = if (isActive) accent else VolhopColors.TextMuted,
        animationSpec = tween(240),
        label = "pillText",
    )

    val gateText = score.disqualifiedReason
        ?: if (score.rssiRedistributed) "PASS • RSSI wt=0" else "GATES: PASS"
    val gateColor = if (disqualified) VolhopColors.Critical else VolhopColors.Healthy

    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(VolhopRadii.Card),
        color = VolhopColors.SurfaceElevated,
        border = BorderStroke(borderWidth, borderColor),
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .background(
                    if (isActive && metrics.reachable) {
                        Brush.verticalGradient(
                            listOf(accent.copy(alpha = 0.13f), Color.Transparent),
                            endY = 200f,
                        )
                    } else {
                        Brush.verticalGradient(listOf(Color.Transparent, Color.Transparent))
                    }
                ),
        ) {
            Column(
                modifier = Modifier.padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.weight(1f),
                    ) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(26.dp)
                                .clip(RoundedCornerShape(7.dp))
                                .background(accent.copy(alpha = if (isActive) 0.22f else 0.10f)),
                        ) {
                            Icon(
                                imageVector = if (isWifi) Icons.Rounded.Wifi else Icons.Rounded.Bluetooth,
                                contentDescription = null,
                                tint = accent,
                                modifier = Modifier.size(15.dp),
                            )
                        }
                        Text(
                            text = title,
                            color = accent,
                            fontWeight = FontWeight.Bold,
                            fontSize = 13.5.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Surface(
                        shape = RoundedCornerShape(999.dp),
                        color = pillBg,
                        border = BorderStroke(1.dp, if (isActive) accent.copy(alpha = 0.65f) else VolhopColors.BorderSoft),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(5.dp),
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                        ) {
                            if (isActive) {
                                Box(
                                    modifier = Modifier
                                        .size(5.dp)
                                        .clip(CircleShape)
                                        .background(if (metrics.reachable) accent else VolhopColors.TextMuted),
                                )
                            }
                            Text(
                                text = if (isActive) "ACTIVE" else "STANDBY",
                                style = VolhopTextStyles.tabularMono(
                                    fontSize = 9.5.sp,
                                    fontWeight = FontWeight.Bold,
                                    color = pillText,
                                ),
                            )
                        }
                    }
                }

                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Text(
                        text = "%.1f".format(animatedScore),
                        style = VolhopTextStyles.tabularMono(
                            fontSize = 29.sp,
                            fontWeight = FontWeight.ExtraBold,
                            color = scoreColor,
                        ),
                    )
                    Surface(
                        shape = RoundedCornerShape(7.dp),
                        color = gateColor.copy(alpha = 0.14f),
                        border = BorderStroke(1.dp, gateColor.copy(alpha = 0.38f)),
                    ) {
                        Text(
                            text = gateText,
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            style = VolhopTextStyles.tabularMono(
                                fontSize = 9.5.sp,
                                fontWeight = FontWeight.Bold,
                                color = gateColor,
                            ),
                        )
                    }
                }

                // Smooth capsule progress bar
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(7.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(VolhopColors.BackgroundAlt)
                        .border(1.dp, VolhopColors.BorderSoft, RoundedCornerShape(999.dp)),
                ) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth(animatedProgress)
                            .height(7.dp)
                            .clip(RoundedCornerShape(999.dp))
                            .background(
                                Brush.horizontalGradient(
                                    listOf(accent.copy(alpha = 0.78f), accent),
                                )
                            ),
                    )
                }

                // Compact 2x3 Metric Grid (shows clean "—" when unreachable)
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                        MetricTile(
                            label = "RTT (EWMA)",
                            value = if (metrics.reachable) "${"%.1f".format(metrics.rttMs)} ms (p95 ${metrics.rttP95Ms.toInt()})" else "—",
                            valueColor = if (metrics.reachable) VolhopColors.TextPrimary else VolhopColors.TextMuted,
                            modifier = Modifier.weight(1f),
                        )
                        MetricTile(
                            label = "Jitter",
                            value = if (metrics.reachable) "${"%.1f".format(metrics.jitterMs)} ms" else "—",
                            valueColor = when {
                                !metrics.reachable -> VolhopColors.TextMuted
                                metrics.jitterMs > 25f -> VolhopColors.Warn
                                else -> VolhopColors.TextPrimary
                            },
                            modifier = Modifier.weight(1f),
                        )
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                        MetricTile(
                            label = lossLabel,
                            value = if (metrics.reachable) "${"%.1f".format(metrics.lossOrStaleDropPct)}%" else "—",
                            valueColor = when {
                                !metrics.reachable -> VolhopColors.TextMuted
                                metrics.lossOrStaleDropPct > 5f -> VolhopColors.Critical
                                metrics.lossOrStaleDropPct > 1.5f -> VolhopColors.Warn
                                else -> VolhopColors.TextPrimary
                            },
                            modifier = Modifier.weight(1f),
                        )
                        MetricTile(
                            label = "RSSI",
                            value = metrics.rssiDbm?.let { "${it.toInt()} dBm" } ?: "N/A (wt=0)",
                            valueColor = if (metrics.rssiDbm == null) VolhopColors.TextMuted else VolhopColors.TextPrimary,
                            modifier = Modifier.weight(1f),
                        )
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                        MetricTile(
                            label = "BW Headroom",
                            value = if (metrics.reachable) "${"%.1f".format(metrics.bwHeadroomRatio)}× tier" else "—",
                            valueColor = if (metrics.reachable) VolhopColors.TextPrimary else VolhopColors.TextMuted,
                            modifier = Modifier.weight(1f),
                        )
                        MetricTile(
                            label = "Probe Rate",
                            value = if (metrics.reachable) "${"%.1f".format(metrics.probeHz)} Hz" else "OFF",
                            valueColor = if (metrics.reachable) VolhopColors.Healthy else VolhopColors.TextMuted,
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun MetricTile(
    label: String,
    value: String,
    modifier: Modifier = Modifier,
    valueColor: Color = VolhopColors.TextPrimary,
) {
    Column(
        modifier = modifier
            .clip(RoundedCornerShape(VolhopRadii.Tile))
            .background(VolhopColors.Surface)
            .border(1.dp, VolhopColors.BorderSoft, RoundedCornerShape(VolhopRadii.Tile))
            .padding(horizontal = 10.dp, vertical = 6.dp),
        verticalArrangement = Arrangement.spacedBy(1.dp),
    ) {
        Text(
            text = label,
            color = VolhopColors.TextMuted,
            fontSize = 10.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Text(
            text = value,
            style = VolhopTextStyles.tabularMono(
                fontSize = 11.5.sp,
                fontWeight = FontWeight.SemiBold,
                color = valueColor,
            ),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
