package com.volhop.app.service

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.media.projection.MediaProjectionManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import com.volhop.app.MainActivity
import com.volhop.app.R
import com.volhop.app.audio.LiveAudioHolder

/**
 * Typed Foreground Service (API 34+ `mediaPlayback | mediaProjection | connectedDevice`)
 * holding `WIFI_MODE_FULL_LOW_LATENCY` and `PARTIAL_WAKE_LOCK`, and starting real
 * `LiveAudioEngine` UDP + AudioTrack + (optional) `MediaProjection` capture.
 */
class AudioStreamForegroundService : Service() {

    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLock: WifiManager.WifiLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ensureChannel()
        acquireLocks()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val engine = LiveAudioHolder.get(this)
        when (intent?.action) {
            ACTION_STOP -> {
                engine.stop()
                releaseLocks()
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return START_NOT_STICKY
            }
            ACTION_START_PROJECTION, ACTION_START, null -> {
                val activeLabel = intent?.getStringExtra(EXTRA_TRANSPORT) ?: "Wi-Fi UDP"
                val notification = buildNotification("Active: $activeLabel • Low-Latency Lock ON")
                val includeProjection = intent?.action == ACTION_START_PROJECTION

                // Android 14+ requires startForeground() BEFORE calling getMediaProjection().
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                    val fgsType = if (includeProjection) {
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK or
                            ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION or
                            ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
                    } else {
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK or
                            ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
                    }
                    startForeground(NOTIF_ID, notification, fgsType)
                } else {
                    startForeground(NOTIF_ID, notification)
                }

                engine.start()

                if (includeProjection && intent != null) {
                    val resultCode = intent.getIntExtra(EXTRA_PROJECTION_RESULT_CODE, Activity.RESULT_CANCELED)
                    @Suppress("DEPRECATION")
                    val projData = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                        intent.getParcelableExtra(EXTRA_PROJECTION_DATA, Intent::class.java)
                    } else {
                        intent.getParcelableExtra(EXTRA_PROJECTION_DATA)
                    }
                    if (resultCode == Activity.RESULT_OK && projData != null) {
                        val mpm = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
                        runCatching {
                            val projection = mpm.getMediaProjection(resultCode, projData)
                            engine.attachMediaProjection(projection)
                        }
                    }
                }
            }
        }
        return START_STICKY
    }

    override fun onDestroy() {
        LiveAudioHolder.get(this).stop()
        releaseLocks()
        super.onDestroy()
    }

    private fun acquireLocks() {
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "Volhop::StreamLock").apply {
            setReferenceCounted(false)
            acquire()
        }
        val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        wifiLock = wm.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "Volhop::WifiLowLat").apply {
            setReferenceCounted(false)
            acquire()
        }
    }

    private fun releaseLocks() {
        runCatching { if (wakeLock?.isHeld == true) wakeLock?.release() }
        runCatching { if (wifiLock?.isHeld == true) wifiLock?.release() }
        wakeLock = null
        wifiLock = null
    }

    private fun ensureChannel() {
        val nm = getSystemService(NotificationManager::class.java)
        val channel = NotificationChannel(
            CHANNEL_ID,
            getString(R.string.notif_channel_name),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = getString(R.string.notif_channel_desc)
        }
        nm.createNotificationChannel(channel)
    }

    private fun buildNotification(text: String): Notification {
        val openIntent = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val stopIntent = PendingIntent.getService(
            this, 1, Intent(this, AudioStreamForegroundService::class.java).apply { action = ACTION_STOP },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        return Notification.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.mipmap.ic_launcher)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(text)
            .setOngoing(true)
            .setContentIntent(openIntent)
            .addAction(Notification.Action.Builder(null, "Stop", stopIntent).build())
            .build()
    }

    companion object {
        const val CHANNEL_ID = "volhop_stream"
        const val NOTIF_ID = 48100
        const val ACTION_START = "com.volhop.app.action.START"
        const val ACTION_START_PROJECTION = "com.volhop.app.action.START_PROJECTION"
        const val ACTION_STOP = "com.volhop.app.action.STOP"
        const val EXTRA_TRANSPORT = "transport"
        const val EXTRA_PROJECTION_RESULT_CODE = "projection_result_code"
        const val EXTRA_PROJECTION_DATA = "projection_data"
    }
}
