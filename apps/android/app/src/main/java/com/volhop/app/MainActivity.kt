package com.volhop.app

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color as AndroidColor
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.QrCode2
import androidx.compose.material.icons.rounded.Stop
import androidx.compose.material.icons.rounded.VerifiedUser
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import com.volhop.app.model.TransportKind
import com.volhop.app.service.AudioStreamForegroundService
import com.volhop.app.ui.AudioShareViewModel
import com.volhop.app.ui.PermissionSummary
import com.volhop.app.ui.components.CodecAndBufferCard
import com.volhop.app.ui.components.PeerDiscoveryCard
import com.volhop.app.ui.components.PermissionsBottomSheet
import com.volhop.app.ui.components.QrPairingDialog
import com.volhop.app.ui.components.QrScannerDialog
import com.volhop.app.ui.components.RecommendationBanner
import com.volhop.app.ui.components.RoleSelectorCard
import com.volhop.app.ui.components.TransportTelemetryCard
import com.volhop.app.ui.theme.VolhopTheme
import com.volhop.app.ui.theme.VolhopColors
import com.volhop.app.ui.theme.VolhopRadii
import com.volhop.app.ui.theme.VolhopTextStyles

class MainActivity : ComponentActivity() {

    private val vm: AudioShareViewModel by viewModels()

    private val runtimePermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { refreshPermissions() }

    private val cameraPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { _ ->
        refreshPermissions()
        vm.setQrScannerVisible(true)
    }

    private val mediaProjectionLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) { result ->
        val granted = result.resultCode == RESULT_OK && result.data != null
        vm.markMediaProjectionGranted(granted)
        if (granted) {
            startStreamService(projection = true, resultCode = result.resultCode, projData = result.data)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(AndroidColor.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(AndroidColor.TRANSPARENT),
        )
        super.onCreate(savedInstanceState)
        refreshPermissions()

        setContent {
            VolhopTheme {
                val snap by vm.snapshot.collectAsState()
                val showQr by vm.showQrModal.collectAsState()
                val showQrScanner by vm.showQrScanner.collectAsState()
                val showPerms by vm.showPermissionsSheet.collectAsState()
                val serviceRunning by vm.serviceRunning.collectAsState()
                val perms by vm.permissions.collectAsState()

                val missingPerms = !perms.bluetoothConnectGranted ||
                    !perms.bluetoothScanGranted ||
                    !perms.notificationsGranted ||
                    !perms.recordAudioGranted ||
                    !perms.batteryExemptGranted

                val connectedWifiPeer = snap.peers.firstOrNull { it.connected && it.ipAddr.isNotEmpty() }
                val activeDotColor by animateColorAsState(
                    targetValue = when {
                        snap.activeTransport == TransportKind.BLUETOOTH && snap.btMetrics.reachable -> VolhopColors.Bluetooth
                        snap.wifiMetrics.reachable -> VolhopColors.Wifi
                        else -> VolhopColors.TextMuted
                    },
                    animationSpec = tween(250),
                    label = "statusDotColor",
                )
                val subtitle = when {
                    snap.activeTransport == TransportKind.BLUETOOTH && snap.btMetrics.reachable -> "BT RFCOMM • Live"
                    connectedWifiPeer != null -> "${connectedWifiPeer.ipAddr} • Wi-Fi"
                    else -> "${vm.localIp} • Idle"
                }

                Column(
                    modifier = Modifier
                        .fillMaxSize()
                        .background(VolhopColors.Background),
                ) {
                    // Sleek GTK4/Libadwaita-inspired Top App Bar
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .background(VolhopColors.BackgroundAlt)
                            .statusBarsPadding(),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 14.dp, vertical = 10.dp),
                        ) {
                            Surface(
                                shape = RoundedCornerShape(8.dp),
                                color = VolhopColors.Surface,
                                border = BorderStroke(1.dp, VolhopColors.Border),
                                modifier = Modifier.size(32.dp),
                            ) {
                                Image(
                                    painter = painterResource(id = R.drawable.ic_launcher_foreground),
                                    contentDescription = "Volhop Logo",
                                    modifier = Modifier
                                        .fillMaxSize()
                                        .graphicsLayer(scaleX = 1.32f, scaleY = 1.32f),
                                )
                            }
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                Text(
                                    text = "Volhop",
                                    color = VolhopColors.TextPrimary,
                                    fontWeight = FontWeight.Bold,
                                    fontSize = 17.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    Box(
                                        modifier = Modifier
                                            .size(6.dp)
                                            .clip(CircleShape)
                                            .background(activeDotColor),
                                    )
                                    Text(
                                        text = subtitle,
                                        style = VolhopTextStyles.tabularMono(
                                            fontSize = 9.5.sp,
                                            fontWeight = FontWeight.Medium,
                                            color = activeDotColor,
                                        ),
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }

                            // Compact Permissions button (exact 36.dp box, no 48.dp IconButton overflow)
                            Box {
                                Surface(
                                    onClick = { vm.setPermissionsSheetVisible(true) },
                                    shape = RoundedCornerShape(VolhopRadii.Control),
                                    color = VolhopColors.Surface,
                                    border = BorderStroke(1.dp, VolhopColors.Border),
                                    modifier = Modifier.size(36.dp),
                                ) {
                                    Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxSize()) {
                                        Icon(
                                            imageVector = Icons.Rounded.VerifiedUser,
                                            contentDescription = "Permissions",
                                            tint = if (missingPerms) VolhopColors.Warn else VolhopColors.Healthy,
                                            modifier = Modifier.size(18.dp),
                                        )
                                    }
                                }
                                if (missingPerms) {
                                    Box(
                                        modifier = Modifier
                                            .size(8.dp)
                                            .align(Alignment.TopEnd)
                                            .offset(x = 2.dp, y = (-2).dp)
                                            .clip(CircleShape)
                                            .background(VolhopColors.Warn)
                                            .border(1.dp, VolhopColors.BackgroundAlt, CircleShape),
                                    )
                                }
                            }

                            // Compact QR Pair button (exact 36.dp box)
                            Surface(
                                onClick = { vm.setQrModalVisible(true) },
                                shape = RoundedCornerShape(VolhopRadii.Control),
                                color = VolhopColors.Surface,
                                border = BorderStroke(1.dp, VolhopColors.Border),
                                modifier = Modifier.size(36.dp),
                            ) {
                                Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxSize()) {
                                    Icon(
                                        imageVector = Icons.Rounded.QrCode2,
                                        contentDescription = "QR Pair",
                                        tint = VolhopColors.Wifi,
                                        modifier = Modifier.size(18.dp),
                                    )
                                }
                            }

                            // Prominent Start/Stop Audio Foreground Service pill
                            Button(
                                onClick = {
                                    if (serviceRunning) stopStreamService()
                                    else startStreamService(projection = false)
                                },
                                shape = RoundedCornerShape(VolhopRadii.Control),
                                contentPadding = PaddingValues(horizontal = 11.dp, vertical = 0.dp),
                                colors = ButtonDefaults.buttonColors(
                                    containerColor = if (serviceRunning) VolhopColors.Critical.copy(alpha = 0.20f) else VolhopColors.Healthy.copy(alpha = 0.20f),
                                    contentColor = if (serviceRunning) VolhopColors.Critical else VolhopColors.Healthy,
                                ),
                                border = BorderStroke(
                                    1.dp,
                                    if (serviceRunning) VolhopColors.Critical.copy(alpha = 0.65f) else VolhopColors.Healthy.copy(alpha = 0.65f),
                                ),
                                modifier = Modifier.height(36.dp),
                            ) {
                                Icon(
                                    imageVector = if (serviceRunning) Icons.Rounded.Stop else Icons.Rounded.PlayArrow,
                                    contentDescription = null,
                                    modifier = Modifier.size(16.dp),
                                )
                                Spacer(Modifier.width(3.dp))
                                Text(
                                    text = if (serviceRunning) "Stop" else "Start",
                                    fontSize = 11.5.sp,
                                    fontWeight = FontWeight.Bold,
                                    maxLines = 1,
                                )
                            }
                        }
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .height(1.dp)
                                .background(VolhopColors.Border),
                        )
                    }

                    // Scrollable Dashboard Body
                    Column(
                        modifier = Modifier
                            .weight(1f)
                            .verticalScroll(rememberScrollState())
                            .padding(horizontal = 14.dp, vertical = 10.dp)
                            .navigationBarsPadding(),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        RoleSelectorCard(role = snap.role, onSelectRole = vm::setRole)

                        RecommendationBanner(
                            activeTransport = snap.activeTransport,
                            switchMode = snap.switchMode,
                            rec = snap.recommendation,
                            wifiReachable = snap.wifiMetrics.reachable,
                            btReachable = snap.btMetrics.reachable,
                            onSelectMode = vm::setSwitchMode,
                            onSwitchNow = vm::switchTransport,
                        )

                        // Responsive dual-transport cards: side-by-side on wide/landscape, stacked on narrow portrait
                        BoxWithConstraints(modifier = Modifier.fillMaxWidth()) {
                            val wide = maxWidth >= 600.dp
                            if (wide) {
                                Row(
                                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    TransportTelemetryCard(
                                        title = "Wi-Fi (UDP :48100)",
                                        lossLabel = "Packet Loss",
                                        accent = VolhopColors.Wifi,
                                        isActive = snap.activeTransport == TransportKind.WIFI,
                                        metrics = snap.wifiMetrics,
                                        score = snap.wifiScore,
                                        modifier = Modifier.weight(1f),
                                    )
                                    TransportTelemetryCard(
                                        title = "Bluetooth (Classic RFCOMM)",
                                        lossLabel = "Stale-Drop",
                                        accent = VolhopColors.Bluetooth,
                                        isActive = snap.activeTransport == TransportKind.BLUETOOTH,
                                        metrics = snap.btMetrics,
                                        score = snap.btScore,
                                        modifier = Modifier.weight(1f),
                                    )
                                }
                            } else {
                                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                                    TransportTelemetryCard(
                                        title = "Wi-Fi (UDP :48100)",
                                        lossLabel = "Packet Loss",
                                        accent = VolhopColors.Wifi,
                                        isActive = snap.activeTransport == TransportKind.WIFI,
                                        metrics = snap.wifiMetrics,
                                        score = snap.wifiScore,
                                        modifier = Modifier.fillMaxWidth(),
                                    )
                                    TransportTelemetryCard(
                                        title = "Bluetooth (Classic RFCOMM)",
                                        lossLabel = "Stale-Drop",
                                        accent = VolhopColors.Bluetooth,
                                        isActive = snap.activeTransport == TransportKind.BLUETOOTH,
                                        metrics = snap.btMetrics,
                                        score = snap.btScore,
                                        modifier = Modifier.fillMaxWidth(),
                                    )
                                }
                            }
                        }

                        CodecAndBufferCard(
                            codecTier = snap.codecTier,
                            buffer = snap.buffer,
                            volume = snap.volume,
                            muted = snap.muted,
                            rawOutputPass = snap.rawOutputPass,
                            estimatedLatencyMs = snap.estimatedE2eLatencyMs,
                            txPps = snap.txPps,
                            rxPps = snap.rxPps,
                            onSelectTier = vm::setCodecTier,
                            onVolumeChange = vm::setVolume,
                            onToggleMute = vm::toggleMute,
                            onRawOutputPassChange = vm::setRawOutputPass,
                        )

                        PeerDiscoveryCard(
                            localIp = vm.localIp,
                            peers = snap.peers,
                            onTogglePeer = vm::togglePeer,
                            onConnectManualIp = vm::connectManualIp,
                            onOpenQr = { vm.setQrModalVisible(true) },
                            onOpenScanner = ::openQrScanner,
                        )

                        Spacer(Modifier.height(6.dp))
                    }
                }

                if (showQr) {
                    QrPairingDialog(
                        uri = snap.pairingUri,
                        onOpenScanner = ::openQrScanner,
                        onDismiss = { vm.setQrModalVisible(false) },
                    )
                }

                if (showQrScanner) {
                    QrScannerDialog(
                        cameraGranted = perms.cameraGranted,
                        onRequestCamera = { cameraPermissionLauncher.launch(Manifest.permission.CAMERA) },
                        onPaired = vm::connectFromPairingUri,
                        onDismiss = { vm.setQrScannerVisible(false) },
                    )
                }

                if (showPerms) {
                    PermissionsBottomSheet(
                        summary = perms,
                        serviceRunning = serviceRunning,
                        onRequestRuntime = ::requestRuntimePermissions,
                        onRequestMediaProjection = ::requestMediaProjectionConsent,
                        onOpenBatterySettings = ::openBatteryOptimizationSettings,
                        onDismiss = { vm.setPermissionsSheetVisible(false) },
                    )
                }
            }
        }
    }

    override fun onResume() {
        super.onResume()
        refreshPermissions()
    }

    private fun refreshPermissions() {
        val btConnect = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            isGranted(Manifest.permission.BLUETOOTH_CONNECT)
        } else true
        val btScan = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            isGranted(Manifest.permission.BLUETOOTH_SCAN)
        } else true
        val notif = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            isGranted(Manifest.permission.POST_NOTIFICATIONS)
        } else true
        val recordAudio = isGranted(Manifest.permission.RECORD_AUDIO)
        val camera = isGranted(Manifest.permission.CAMERA)
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        val exempt = pm.isIgnoringBatteryOptimizations(packageName)

        if (btConnect) {
            vm.ensureBtStarted()
        }
        vm.updatePermissions(
            PermissionSummary(
                bluetoothConnectGranted = btConnect,
                bluetoothScanGranted = btScan,
                notificationsGranted = notif,
                recordAudioGranted = recordAudio,
                cameraGranted = camera,
                mediaProjectionGranted = vm.permissions.value.mediaProjectionGranted,
                batteryExemptGranted = exempt,
            )
        )
    }

    private fun openQrScanner() {
        if (isGranted(Manifest.permission.CAMERA)) {
            vm.setQrScannerVisible(true)
        } else {
            cameraPermissionLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    private fun isGranted(permission: String): Boolean =
        ContextCompat.checkSelfPermission(this, permission) == PackageManager.PERMISSION_GRANTED

    private fun requestRuntimePermissions() {
        val needed = buildList {
            add(Manifest.permission.RECORD_AUDIO)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                add(Manifest.permission.BLUETOOTH_CONNECT)
                add(Manifest.permission.BLUETOOTH_SCAN)
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                add(Manifest.permission.POST_NOTIFICATIONS)
            }
        }
        if (needed.isNotEmpty()) {
            runtimePermissionLauncher.launch(needed.toTypedArray())
        }
    }

    private fun requestMediaProjectionConsent() {
        val mgr = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        mediaProjectionLauncher.launch(mgr.createScreenCaptureIntent())
    }

    @SuppressLint("BatteryLife")
    private fun openBatteryOptimizationSettings() {
        val intent = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS).apply {
            data = Uri.parse("package:$packageName")
        }
        startActivity(intent)
    }

    private fun startStreamService(
        projection: Boolean,
        resultCode: Int = RESULT_CANCELED,
        projData: Intent? = null,
    ) {
        val intent = Intent(this, AudioStreamForegroundService::class.java).apply {
            action = if (projection) {
                AudioStreamForegroundService.ACTION_START_PROJECTION
            } else {
                AudioStreamForegroundService.ACTION_START
            }
            putExtra(AudioStreamForegroundService.EXTRA_TRANSPORT, vm.snapshot.value.activeTransport.label)
            if (projection && projData != null) {
                putExtra(AudioStreamForegroundService.EXTRA_PROJECTION_RESULT_CODE, resultCode)
                putExtra(AudioStreamForegroundService.EXTRA_PROJECTION_DATA, projData)
            }
        }
        ContextCompat.startForegroundService(this, intent)
        vm.setServiceRunning(true)
    }

    private fun stopStreamService() {
        val intent = Intent(this, AudioStreamForegroundService::class.java).apply {
            action = AudioStreamForegroundService.ACTION_STOP
        }
        startService(intent)
        vm.setServiceRunning(false)
    }
}
