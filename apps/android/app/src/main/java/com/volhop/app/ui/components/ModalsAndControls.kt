package com.volhop.app.ui.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.VolumeOff
import androidx.compose.material.icons.automirrored.rounded.VolumeUp
import androidx.compose.material.icons.rounded.Bluetooth
import androidx.compose.material.icons.rounded.QrCode2
import androidx.compose.material.icons.rounded.QrCodeScanner
import androidx.compose.material.icons.rounded.Wifi
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExposedDropdownMenuAnchorType
import androidx.compose.material3.ExposedDropdownMenuBox
import androidx.compose.material3.ExposedDropdownMenuDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.volhop.app.model.AudioBufferState
import com.volhop.app.model.CodecTier
import com.volhop.app.model.PeerInfo
import com.volhop.app.model.StreamRole
import com.volhop.app.ui.PermissionSummary
import com.volhop.app.ui.theme.VolhopColors
import com.volhop.app.ui.theme.VolhopRadii
import com.volhop.app.ui.theme.VolhopTextStyles
import com.google.zxing.BarcodeFormat
import com.google.zxing.EncodeHintType
import com.google.zxing.qrcode.QRCodeWriter
import com.google.zxing.qrcode.decoder.ErrorCorrectionLevel
import kotlin.math.roundToInt

@Composable
fun RoleSelectorCard(role: StreamRole, onSelectRole: (StreamRole) -> Unit) {
    Surface(
        shape = RoundedCornerShape(VolhopRadii.Card),
        color = VolhopColors.SurfaceElevated,
        border = BorderStroke(1.dp, VolhopColors.Border),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(text = "SESSION ROLE", style = VolhopTextStyles.SectionHeader)

            // Recessed segmented pill bar
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(VolhopColors.BackgroundAlt)
                    .border(1.dp, VolhopColors.BorderSoft, RoundedCornerShape(12.dp))
                    .padding(4.dp),
            ) {
                StreamRole.entries.forEach { item ->
                    val selected = role == item
                    val bg by animateColorAsState(
                        targetValue = if (selected) VolhopColors.Wifi.copy(alpha = 0.22f) else Color.Transparent,
                        animationSpec = tween(200),
                        label = "roleBg",
                    )
                    val border by animateColorAsState(
                        targetValue = if (selected) VolhopColors.Wifi.copy(alpha = 0.8f) else Color.Transparent,
                        animationSpec = tween(200),
                        label = "roleBorder",
                    )
                    val fg by animateColorAsState(
                        targetValue = if (selected) VolhopColors.TextPrimary else VolhopColors.TextMuted,
                        animationSpec = tween(200),
                        label = "roleFg",
                    )
                    Surface(
                        onClick = { onSelectRole(item) },
                        shape = RoundedCornerShape(VolhopRadii.Control),
                        color = bg,
                        border = BorderStroke(1.dp, border),
                        modifier = Modifier.weight(1f),
                    ) {
                        Text(
                            text = item.label,
                            fontSize = 11.sp,
                            fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                            color = fg,
                            textAlign = TextAlign.Center,
                            maxLines = 1,
                            modifier = Modifier.padding(vertical = 8.dp, horizontal = 4.dp),
                        )
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CodecAndBufferCard(
    codecTier: CodecTier,
    buffer: AudioBufferState,
    volume: Float,
    muted: Boolean,
    rawOutputPass: Boolean,
    estimatedLatencyMs: Float,
    txPps: Int = 0,
    rxPps: Int = 0,
    onSelectTier: (CodecTier) -> Unit,
    onVolumeChange: (Float) -> Unit,
    onToggleMute: () -> Unit,
    onRawOutputPassChange: (Boolean) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    val animatedFill by animateFloatAsState(
        targetValue = (buffer.currentFillMs / buffer.maxDelayMs.coerceAtLeast(1f)).coerceIn(0f, 1f),
        animationSpec = tween(260),
        label = "jitterFillProgress",
    )
    val rawBorderColor by animateColorAsState(
        targetValue = if (rawOutputPass) VolhopColors.Healthy.copy(alpha = 0.55f) else VolhopColors.BorderSoft,
        animationSpec = tween(220),
        label = "rawPassBorder",
    )

    Surface(
        shape = RoundedCornerShape(VolhopRadii.Card),
        color = VolhopColors.SurfaceElevated,
        border = BorderStroke(1.dp, VolhopColors.Border),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(text = "CODEC, BUFFER & OUTPUT", style = VolhopTextStyles.SectionHeader)
                Surface(
                    shape = RoundedCornerShape(999.dp),
                    color = VolhopColors.Healthy.copy(alpha = 0.15f),
                    border = BorderStroke(1.dp, VolhopColors.Healthy.copy(alpha = 0.42f)),
                ) {
                    Text(
                        text = if (rawOutputPass) "E2E ~${estimatedLatencyMs.toInt()} ms • RAW"
                        else "E2E ~${estimatedLatencyMs.toInt()} ms",
                        modifier = Modifier.padding(horizontal = 9.dp, vertical = 3.dp),
                        style = VolhopTextStyles.tabularMono(
                            fontSize = 10.5.sp,
                            fontWeight = FontWeight.Bold,
                            color = VolhopColors.Healthy,
                        ),
                    )
                }
            }

            ExposedDropdownMenuBox(expanded = expanded, onExpandedChange = { expanded = it }) {
                OutlinedTextField(
                    value = codecTier.label,
                    onValueChange = {},
                    readOnly = true,
                    singleLine = true,
                    shape = RoundedCornerShape(VolhopRadii.Control),
                    textStyle = VolhopTextStyles.tabularMono(fontSize = 12.sp, fontWeight = FontWeight.Medium),
                    trailingIcon = { ExposedDropdownMenuDefaults.TrailingIcon(expanded) },
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedContainerColor = VolhopColors.Surface,
                        unfocusedContainerColor = VolhopColors.Surface,
                        focusedBorderColor = VolhopColors.Wifi,
                        unfocusedBorderColor = VolhopColors.Border,
                        focusedTextColor = VolhopColors.TextPrimary,
                        unfocusedTextColor = VolhopColors.TextPrimary,
                    ),
                    modifier = Modifier
                        .fillMaxWidth()
                        .menuAnchor(ExposedDropdownMenuAnchorType.PrimaryNotEditable, enabled = true),
                )
                ExposedDropdownMenu(
                    expanded = expanded,
                    onDismissRequest = { expanded = false },
                    modifier = Modifier.background(VolhopColors.Surface),
                ) {
                    CodecTier.entries.forEach { tier ->
                        DropdownMenuItem(
                            text = {
                                Text(
                                    text = tier.label,
                                    color = if (tier == codecTier) VolhopColors.Wifi else VolhopColors.TextPrimary,
                                    fontWeight = if (tier == codecTier) FontWeight.Bold else FontWeight.Normal,
                                    fontSize = 12.5.sp,
                                )
                            },
                            onClick = {
                                onSelectTier(tier)
                                expanded = false
                            },
                        )
                    }
                }
            }

            // Jitter fill readout + animated capsule bar + compact telemetry strip
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(
                    horizontalArrangement = Arrangement.SpaceBetween,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = "Jitter Fill: ${"%.1f".format(buffer.currentFillMs)} / ${"%.1f".format(buffer.targetDelayMs)} ms",
                        style = VolhopTextStyles.tabularMono(fontSize = 11.sp, color = VolhopColors.TextMuted),
                    )
                    Text(
                        text = "ASRC ${"%+.1f".format(buffer.driftPpm)} ppm",
                        style = VolhopTextStyles.tabularMono(fontSize = 11.sp, color = VolhopColors.Healthy),
                    )
                }

                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(8.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(VolhopColors.BackgroundAlt)
                        .border(1.dp, VolhopColors.BorderSoft, RoundedCornerShape(999.dp)),
                ) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth(animatedFill)
                            .height(8.dp)
                            .clip(RoundedCornerShape(999.dp))
                            .background(
                                Brush.horizontalGradient(
                                    listOf(VolhopColors.Healthy.copy(alpha = 0.78f), VolhopColors.Healthy),
                                )
                            ),
                    )
                }

                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(VolhopRadii.Tile))
                        .background(VolhopColors.Surface)
                        .border(1.dp, VolhopColors.BorderSoft, RoundedCornerShape(VolhopRadii.Tile))
                        .padding(horizontal = 10.dp, vertical = 7.dp),
                ) {
                    Text(
                        text = "TX $txPps / RX $rxPps pps  •  FEC ${buffer.fecRecovered}  •  PLC ${buffer.plcConcealed}  •  Xruns ${buffer.xruns}",
                        style = VolhopTextStyles.tabularMono(
                            fontSize = 10.5.sp,
                            fontWeight = FontWeight.Medium,
                            color = if (buffer.xruns > 0) VolhopColors.Warn else VolhopColors.TextMuted,
                        ),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            // Volume slider + Mute pill
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Button(
                    onClick = onToggleMute,
                    shape = RoundedCornerShape(VolhopRadii.Control),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = if (muted) VolhopColors.Critical.copy(alpha = 0.22f) else VolhopColors.Surface,
                        contentColor = if (muted) VolhopColors.Critical else VolhopColors.TextPrimary,
                    ),
                    border = BorderStroke(1.dp, if (muted) VolhopColors.Critical.copy(alpha = 0.65f) else VolhopColors.Border),
                ) {
                    Icon(
                        imageVector = if (muted) Icons.AutoMirrored.Rounded.VolumeOff else Icons.AutoMirrored.Rounded.VolumeUp,
                        contentDescription = null,
                        modifier = Modifier.size(16.dp),
                    )
                    Spacer(Modifier.width(5.dp))
                    Text(
                        text = if (muted) "Unmute" else "Mute",
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }

                Slider(
                    value = volume,
                    onValueChange = onVolumeChange,
                    enabled = !rawOutputPass,
                    modifier = Modifier.weight(1f),
                    colors = SliderDefaults.colors(
                        thumbColor = VolhopColors.Wifi,
                        activeTrackColor = VolhopColors.Wifi,
                        inactiveTrackColor = VolhopColors.BackgroundAlt,
                        disabledThumbColor = VolhopColors.TextMuted,
                        disabledActiveTrackColor = VolhopColors.Border,
                    ),
                )

                Text(
                    text = if (muted) "0%" else "${(volume * 100f).roundToInt()}%",
                    style = VolhopTextStyles.tabularMono(
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = if (rawOutputPass) VolhopColors.TextMuted else VolhopColors.TextPrimary,
                    ),
                    textAlign = TextAlign.End,
                    modifier = Modifier.width(36.dp),
                )
            }

            // Recessed Raw Output Pass row
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(VolhopRadii.Control))
                    .background(VolhopColors.Surface)
                    .border(1.dp, rawBorderColor, RoundedCornerShape(VolhopRadii.Control))
                    .padding(horizontal = 12.dp, vertical = 10.dp),
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = "Raw Output Pass",
                        color = VolhopColors.TextPrimary,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "Bit-Exact PCM / Bypass DSP",
                        color = VolhopColors.TextMuted,
                        fontSize = 11.sp,
                    )
                }
                Switch(
                    checked = rawOutputPass,
                    onCheckedChange = onRawOutputPassChange,
                    colors = SwitchDefaults.colors(
                        checkedThumbColor = VolhopColors.Background,
                        checkedTrackColor = VolhopColors.Healthy,
                        uncheckedThumbColor = VolhopColors.TextMuted,
                        uncheckedTrackColor = VolhopColors.BackgroundAlt,
                        uncheckedBorderColor = VolhopColors.Border,
                    ),
                )
            }
        }
    }
}

@Composable
fun PeerDiscoveryCard(
    localIp: String,
    peers: List<PeerInfo>,
    onTogglePeer: (String) -> Unit,
    onConnectManualIp: (String) -> Unit,
    onOpenQr: () -> Unit,
    onOpenScanner: () -> Unit = {},
) {
    var manualIp by remember { mutableStateOf("") }

    Surface(
        shape = RoundedCornerShape(VolhopRadii.Card),
        color = VolhopColors.SurfaceElevated,
        border = BorderStroke(1.dp, VolhopColors.Border),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(2.dp), modifier = Modifier.weight(1f)) {
                    Text(text = "LAN & BT PEERS (:48101)", style = VolhopTextStyles.SectionHeader)
                    Text(
                        text = "This phone: $localIp",
                        style = VolhopTextStyles.tabularMono(fontSize = 11.sp, color = VolhopColors.Wifi),
                    )
                }
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    OutlinedButton(
                        onClick = onOpenScanner,
                        shape = RoundedCornerShape(VolhopRadii.Control),
                        border = BorderStroke(1.dp, VolhopColors.Healthy.copy(alpha = 0.55f)),
                        contentPadding = PaddingValues(horizontal = 9.dp, vertical = 6.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.QrCodeScanner,
                            contentDescription = null,
                            tint = VolhopColors.Healthy,
                            modifier = Modifier.size(15.dp),
                        )
                        Spacer(Modifier.width(4.dp))
                        Text("Scan QR", color = VolhopColors.Healthy, fontSize = 11.sp, fontWeight = FontWeight.SemiBold)
                    }
                    OutlinedButton(
                        onClick = onOpenQr,
                        shape = RoundedCornerShape(VolhopRadii.Control),
                        border = BorderStroke(1.dp, VolhopColors.Wifi.copy(alpha = 0.55f)),
                        contentPadding = PaddingValues(horizontal = 9.dp, vertical = 6.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.QrCode2,
                            contentDescription = null,
                            tint = VolhopColors.Wifi,
                            modifier = Modifier.size(15.dp),
                        )
                        Spacer(Modifier.width(4.dp))
                        Text("QR Pair", color = VolhopColors.Wifi, fontSize = 11.sp, fontWeight = FontWeight.SemiBold)
                    }
                }
            }

            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OutlinedTextField(
                    value = manualIp,
                    onValueChange = { manualIp = it },
                    placeholder = { Text("Linux IP (192.168.x.x)", color = VolhopColors.TextMuted, fontSize = 12.sp) },
                    singleLine = true,
                    shape = RoundedCornerShape(VolhopRadii.Control),
                    textStyle = VolhopTextStyles.tabularMono(fontSize = 12.5.sp),
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedContainerColor = VolhopColors.Surface,
                        unfocusedContainerColor = VolhopColors.Surface,
                        focusedBorderColor = VolhopColors.Wifi,
                        unfocusedBorderColor = VolhopColors.Border,
                        focusedTextColor = VolhopColors.TextPrimary,
                        unfocusedTextColor = VolhopColors.TextPrimary,
                    ),
                    modifier = Modifier.weight(1f),
                )
                Button(
                    onClick = { if (manualIp.isNotBlank()) onConnectManualIp(manualIp) },
                    shape = RoundedCornerShape(VolhopRadii.Control),
                    contentPadding = PaddingValues(horizontal = 14.dp, vertical = 14.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VolhopColors.Wifi,
                        contentColor = VolhopColors.Background,
                    ),
                ) {
                    Text("Connect", fontSize = 12.sp, fontWeight = FontWeight.Bold)
                }
            }

            if (peers.isEmpty()) {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(VolhopRadii.Control))
                        .background(VolhopColors.Surface)
                        .border(1.dp, VolhopColors.BorderSoft, RoundedCornerShape(VolhopRadii.Control))
                        .padding(12.dp),
                ) {
                    Text(
                        "No beacons heard yet — launch Linux daemon or enter its IP above.",
                        color = VolhopColors.TextMuted,
                        fontSize = 11.5.sp,
                    )
                }
            }

            peers.forEach { peer ->
                val isBtOnly = peer.ipAddr.isEmpty() && peer.btMac.isNotEmpty() && peer.btMac != "—"
                val peerAccent = if (isBtOnly) VolhopColors.Bluetooth else VolhopColors.Wifi
                Surface(
                    shape = RoundedCornerShape(VolhopRadii.Control),
                    color = VolhopColors.Surface,
                    border = BorderStroke(1.dp, if (peer.connected) peerAccent.copy(alpha = 0.72f) else VolhopColors.BorderSoft),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(32.dp)
                                .clip(RoundedCornerShape(8.dp))
                                .background(peerAccent.copy(alpha = if (peer.connected) 0.22f else 0.10f)),
                        ) {
                            Icon(
                                imageVector = if (isBtOnly) Icons.Rounded.Bluetooth else Icons.Rounded.Wifi,
                                contentDescription = null,
                                tint = peerAccent,
                                modifier = Modifier.size(16.dp),
                            )
                        }
                        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                            Text(
                                text = peer.name,
                                color = VolhopColors.TextPrimary,
                                fontWeight = FontWeight.SemiBold,
                                fontSize = 13.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = if (isBtOnly) "BT ${peer.btMac} • ${peer.discoverySource}"
                                else "${peer.ipAddr}:${peer.udpPort} • ${peer.discoverySource}",
                                style = VolhopTextStyles.tabularMono(fontSize = 10.5.sp, color = VolhopColors.TextMuted),
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        Button(
                            onClick = { onTogglePeer(peer.id) },
                            shape = RoundedCornerShape(VolhopRadii.Control),
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 7.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = if (peer.connected) VolhopColors.Critical.copy(alpha = 0.18f) else peerAccent.copy(alpha = 0.18f),
                                contentColor = if (peer.connected) VolhopColors.Critical else peerAccent,
                            ),
                            border = BorderStroke(
                                1.dp,
                                if (peer.connected) VolhopColors.Critical.copy(alpha = 0.55f) else peerAccent.copy(alpha = 0.55f),
                            ),
                        ) {
                            Text(
                                text = when {
                                    peer.connected -> "Disconnect"
                                    isBtOnly -> "Connect BT"
                                    else -> "Connect"
                                },
                                fontSize = 11.5.sp,
                                fontWeight = FontWeight.Bold,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
fun QrPairingDialog(
    uri: String,
    onOpenScanner: () -> Unit = {},
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = VolhopColors.SurfaceElevated,
        shape = RoundedCornerShape(VolhopRadii.Card),
        title = {
            Text(
                "QR Pairing (LAN Endpoint)",
                color = VolhopColors.TextPrimary,
                fontWeight = FontWeight.Bold,
                fontSize = 16.sp,
            )
        },
        text = {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                RealQrCanvas(payload = uri, modifier = Modifier.size(212.dp))
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(VolhopRadii.Control))
                        .background(VolhopColors.Surface)
                        .border(1.dp, VolhopColors.BorderSoft, RoundedCornerShape(VolhopRadii.Control))
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                ) {
                    Text(
                        text = uri,
                        style = VolhopTextStyles.tabularMono(fontSize = 10.5.sp, color = VolhopColors.Wifi),
                        textAlign = TextAlign.Center,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }
        },
        dismissButton = {
            OutlinedButton(
                onClick = {
                    onDismiss()
                    onOpenScanner()
                },
                shape = RoundedCornerShape(VolhopRadii.Control),
                border = BorderStroke(1.dp, VolhopColors.Healthy.copy(alpha = 0.55f)),
            ) {
                Icon(
                    imageVector = Icons.Rounded.QrCodeScanner,
                    contentDescription = null,
                    tint = VolhopColors.Healthy,
                    modifier = Modifier.size(16.dp),
                )
                Spacer(Modifier.width(5.dp))
                Text("Scan Peer QR", color = VolhopColors.Healthy, fontWeight = FontWeight.Bold, fontSize = 12.sp)
            }
        },
        confirmButton = {
            TextButton(onClick = onDismiss) {
                Text("Close", color = VolhopColors.Wifi, fontWeight = FontWeight.Bold)
            }
        },
    )
}

@Composable
private fun RealQrCanvas(payload: String, modifier: Modifier = Modifier) {
    val matrix = remember(payload) {
        val hints = mapOf(
            EncodeHintType.ERROR_CORRECTION to ErrorCorrectionLevel.M,
            EncodeHintType.MARGIN to 2,
        )
        runCatching {
            QRCodeWriter().encode(payload, BarcodeFormat.QR_CODE, 0, 0, hints)
        }.getOrNull()
    }
    Canvas(
        modifier = modifier
            .clip(RoundedCornerShape(12.dp))
            .background(Color(0xFFF2F7FF))
            .padding(10.dp),
    ) {
        val m = matrix ?: return@Canvas
        val w = m.width
        val h = m.height
        val cell = minOf(size.width / w, size.height / h)
        val ox = (size.width - cell * w) / 2f
        val oy = (size.height - cell * h) / 2f
        val dark = Color(0xFF0B0F17)
        for (y in 0 until h) {
            for (x in 0 until w) {
                if (m.get(x, y)) {
                    drawRect(
                        color = dark,
                        topLeft = Offset(ox + x * cell, oy + y * cell),
                        size = Size(cell + 0.5f, cell + 0.5f),
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PermissionsBottomSheet(
    summary: PermissionSummary,
    serviceRunning: Boolean = false,
    onRequestRuntime: () -> Unit,
    onRequestMediaProjection: () -> Unit,
    onOpenBatterySettings: () -> Unit,
    onDismiss: () -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        containerColor = VolhopColors.Surface,
        shape = RoundedCornerShape(topStart = 20.dp, topEnd = 20.dp),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 20.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(
                "Permissions & Foreground Service",
                color = VolhopColors.TextPrimary,
                fontWeight = FontWeight.Bold,
                fontSize = 16.sp,
            )
            Text(
                "Android 12–14 runtime grants, capture consent, and low-latency lock status.",
                color = VolhopColors.TextMuted,
                fontSize = 12.sp,
            )
            PermissionRow("Foreground Audio Service (Low-Lat Lock)", serviceRunning, activeText = "RUNNING", pendingText = "IDLE")
            PermissionRow("BLUETOOTH_CONNECT / SCAN (API 31+)", summary.bluetoothConnectGranted && summary.bluetoothScanGranted)
            PermissionRow("RECORD_AUDIO (Required for AudioRecord)", summary.recordAudioGranted)
            PermissionRow("POST_NOTIFICATIONS (API 33+)", summary.notificationsGranted)
            PermissionRow("CAMERA (Optional — QR Pairing Scanner)", summary.cameraGranted)
            PermissionRow("MediaProjection (Android → Linux TX)", summary.mediaProjectionGranted)
            PermissionRow("Battery Optimization Exemption", summary.batteryExemptGranted)

            Spacer(Modifier.height(4.dp))
            Button(
                onClick = onRequestRuntime,
                shape = RoundedCornerShape(VolhopRadii.Control),
                colors = ButtonDefaults.buttonColors(
                    containerColor = VolhopColors.Wifi,
                    contentColor = VolhopColors.Background,
                ),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("Grant Runtime Permissions", fontWeight = FontWeight.Bold)
            }
            OutlinedButton(
                onClick = onRequestMediaProjection,
                shape = RoundedCornerShape(VolhopRadii.Control),
                border = BorderStroke(1.dp, VolhopColors.Bluetooth.copy(alpha = 0.65f)),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("Request MediaProjection Consent", color = VolhopColors.Bluetooth, fontWeight = FontWeight.SemiBold)
            }
            OutlinedButton(
                onClick = onOpenBatterySettings,
                shape = RoundedCornerShape(VolhopRadii.Control),
                border = BorderStroke(1.dp, VolhopColors.Warn.copy(alpha = 0.65f)),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("Allow Unrestricted Background", color = VolhopColors.Warn, fontWeight = FontWeight.SemiBold)
            }
            Spacer(Modifier.height(18.dp))
        }
    }
}

@Composable
private fun PermissionRow(
    label: String,
    granted: Boolean,
    activeText: String = "GRANTED",
    pendingText: String = "REQUIRED",
) {
    val accent = if (granted) VolhopColors.Healthy else VolhopColors.Warn
    Row(
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(VolhopRadii.Control))
            .background(VolhopColors.SurfaceElevated)
            .border(1.dp, if (granted) VolhopColors.Healthy.copy(alpha = 0.25f) else VolhopColors.BorderSoft, RoundedCornerShape(VolhopRadii.Control))
            .padding(horizontal = 12.dp, vertical = 10.dp),
    ) {
        Text(
            text = label,
            color = VolhopColors.TextPrimary,
            fontSize = 12.sp,
            modifier = Modifier.weight(1f),
        )
        Surface(
            shape = RoundedCornerShape(6.dp),
            color = accent.copy(alpha = 0.14f),
            border = BorderStroke(1.dp, accent.copy(alpha = 0.35f)),
        ) {
            Text(
                text = if (granted) activeText else pendingText,
                modifier = Modifier.padding(horizontal = 7.dp, vertical = 2.dp),
                style = VolhopTextStyles.tabularMono(
                    fontSize = 9.5.sp,
                    fontWeight = FontWeight.Bold,
                    color = accent,
                ),
            )
        }
    }
}
