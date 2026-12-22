package com.volhop.app.ui

import android.app.Application
import androidx.lifecycle.AndroidViewModel
import com.volhop.app.audio.LiveAudioHolder
import com.volhop.app.model.CodecTier
import com.volhop.app.model.EngineSnapshot
import com.volhop.app.model.StreamRole
import com.volhop.app.model.SwitchMode
import com.volhop.app.model.TransportKind
import com.volhop.app.net.WirePacket
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

data class PermissionSummary(
    val bluetoothConnectGranted: Boolean = false,
    val bluetoothScanGranted: Boolean = false,
    val notificationsGranted: Boolean = false,
    val recordAudioGranted: Boolean = false,
    val cameraGranted: Boolean = false,
    val mediaProjectionGranted: Boolean = false,
    val batteryExemptGranted: Boolean = false,
)

class AudioShareViewModel(application: Application) : AndroidViewModel(application) {
    private val liveEngine = LiveAudioHolder.get(application)

    val snapshot: StateFlow<EngineSnapshot> = liveEngine.snapshot

    private val _showQrModal = MutableStateFlow(false)
    val showQrModal: StateFlow<Boolean> = _showQrModal.asStateFlow()

    private val _showQrScanner = MutableStateFlow(false)
    val showQrScanner: StateFlow<Boolean> = _showQrScanner.asStateFlow()

    private val _showPermissionsSheet = MutableStateFlow(false)
    val showPermissionsSheet: StateFlow<Boolean> = _showPermissionsSheet.asStateFlow()

    private val _serviceRunning = MutableStateFlow(false)
    val serviceRunning: StateFlow<Boolean> = _serviceRunning.asStateFlow()

    private val _permissions = MutableStateFlow(PermissionSummary())
    val permissions: StateFlow<PermissionSummary> = _permissions.asStateFlow()

    val localIp: String
        get() = liveEngine.localIp

    init {
        liveEngine.start()
    }

    fun connectManualIp(ip: String) {
        liveEngine.start()
        liveEngine.connectPeer(ip)
    }

    fun connectFromPairingUri(raw: String): Boolean {
        val ep = WirePacket.parsePairingUri(raw) ?: return false
        liveEngine.start()
        liveEngine.connectPeer(ep.ip, ep.udpPort)
        ep.btMac?.let { liveEngine.connectBluetooth(it) }
        return true
    }

    fun setRole(r: StreamRole) = liveEngine.setRole(r)
    fun setSwitchMode(m: SwitchMode) = liveEngine.setSwitchMode(m)
    fun switchTransport(t: TransportKind) = liveEngine.switchTransport(t)
    fun setCodecTier(c: CodecTier) = liveEngine.setCodecTier(c)
    fun setVolume(v: Float) = liveEngine.setVolume(v)
    fun toggleMute() = liveEngine.toggleMute()
    fun setRawOutputPass(enabled: Boolean) = liveEngine.setRawOutputPass(enabled)
    fun togglePeer(id: String) = liveEngine.togglePeer(id)
    fun ensureBtStarted() = liveEngine.ensureBtStarted()

    fun setQrModalVisible(visible: Boolean) { _showQrModal.value = visible }
    fun setQrScannerVisible(visible: Boolean) { _showQrScanner.value = visible }
    fun setPermissionsSheetVisible(visible: Boolean) { _showPermissionsSheet.value = visible }
    fun setServiceRunning(running: Boolean) { _serviceRunning.value = running }
    fun updatePermissions(summary: PermissionSummary) { _permissions.value = summary }
    fun markMediaProjectionGranted(granted: Boolean) {
        _permissions.value = _permissions.value.copy(mediaProjectionGranted = granted)
    }
}
