package com.volhop.app.ui.components

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.ImageFormat
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.util.Size
import android.view.Surface
import android.view.TextureView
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
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import com.volhop.app.net.WirePacket
import com.volhop.app.ui.theme.VolhopColors
import com.volhop.app.ui.theme.VolhopRadii
import com.volhop.app.ui.theme.VolhopTextStyles
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.GlobalHistogramBinarizer
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.abs

/**
 * In-app dark-themed Camera2 + ZXing QR pairing scanner with a paste-URI fallback.
 */
@Composable
fun QrScannerDialog(
    cameraGranted: Boolean,
    onRequestCamera: () -> Unit,
    onPaired: (String) -> Boolean,
    onDismiss: () -> Unit,
) {
    var pasteUri by remember { mutableStateOf("") }
    var statusMsg by remember { mutableStateOf("Point rear camera at the Linux QR code") }
    var isError by remember { mutableStateOf(false) }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Surface(
            shape = RoundedCornerShape(VolhopRadii.Card),
            color = VolhopColors.SurfaceElevated,
            border = BorderStroke(1.dp, VolhopColors.Border),
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 18.dp),
        ) {
            Column(
                modifier = Modifier.padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    text = "Scan Linux Volhop QR Code",
                    color = VolhopColors.TextPrimary,
                    fontWeight = FontWeight.Bold,
                    fontSize = 16.sp,
                )

                if (cameraGranted) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .aspectRatio(1f)
                            .clip(RoundedCornerShape(12.dp))
                            .background(VolhopColors.Background)
                            .border(1.dp, VolhopColors.Wifi.copy(alpha = 0.45f), RoundedCornerShape(12.dp)),
                    ) {
                        Camera2QrPreview(
                            onQrDecoded = { raw ->
                                if (WirePacket.parsePairingUri(raw) != null) {
                                    if (onPaired(raw)) {
                                        onDismiss()
                                    }
                                } else {
                                    statusMsg = "Ignored non-pairing QR code"
                                    isError = true
                                }
                            },
                            onError = { err ->
                                statusMsg = err
                                isError = true
                            },
                            modifier = Modifier.fillMaxSize(),
                        )
                        ViewfinderReticle(modifier = Modifier.fillMaxSize())
                    }
                } else {
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .background(VolhopColors.Surface)
                            .border(1.dp, VolhopColors.BorderSoft, RoundedCornerShape(12.dp))
                            .padding(20.dp),
                    ) {
                        Text(
                            text = "Camera permission is needed to scan QR codes directly.",
                            color = VolhopColors.TextMuted,
                            fontSize = 12.5.sp,
                            textAlign = TextAlign.Center,
                        )
                        Button(
                            onClick = onRequestCamera,
                            shape = RoundedCornerShape(VolhopRadii.Control),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = VolhopColors.Wifi,
                                contentColor = VolhopColors.Background,
                            ),
                        ) {
                            Text("Grant Camera Permission", fontWeight = FontWeight.Bold, fontSize = 12.sp)
                        }
                    }
                }

                Text(
                    text = statusMsg,
                    color = if (isError) VolhopColors.Critical else VolhopColors.TextMuted,
                    fontSize = 11.5.sp,
                    textAlign = TextAlign.Center,
                    modifier = Modifier.fillMaxWidth(),
                )

                Text(text = "OR PASTE PAIRING URI", style = VolhopTextStyles.SectionHeader)
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    OutlinedTextField(
                        value = pasteUri,
                        onValueChange = { pasteUri = it },
                        placeholder = { Text("volhop://192.168.x.x:48099?udp=48100", color = VolhopColors.TextMuted, fontSize = 11.sp) },
                        singleLine = true,
                        shape = RoundedCornerShape(VolhopRadii.Control),
                        textStyle = VolhopTextStyles.tabularMono(fontSize = 11.5.sp),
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
                        onClick = {
                            if (onPaired(pasteUri)) {
                                onDismiss()
                            } else {
                                statusMsg = "Invalid volhop:// URI or IP"
                                isError = true
                            }
                        },
                        shape = RoundedCornerShape(VolhopRadii.Control),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 14.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = VolhopColors.Wifi,
                            contentColor = VolhopColors.Background,
                        ),
                    ) {
                        Text("Connect", fontSize = 12.sp, fontWeight = FontWeight.Bold)
                    }
                }

                Spacer(Modifier.height(2.dp))
                Row(horizontalArrangement = Arrangement.End, modifier = Modifier.fillMaxWidth()) {
                    TextButton(onClick = onDismiss) {
                        Text("Close", color = VolhopColors.Wifi, fontWeight = FontWeight.Bold)
                    }
                }
            }
        }
    }
}

@Composable
private fun ViewfinderReticle(modifier: Modifier = Modifier) {
    Canvas(modifier = modifier) {
        val pad = size.minDimension * 0.16f
        val len = size.minDimension * 0.14f
        val stroke = 3.5.dp.toPx()
        val color = Color(0xFF38BDF8)

        val l = pad
        val t = pad
        val r = size.width - pad
        val b = size.height - pad

        // Top-left
        drawLine(color, Offset(l, t), Offset(l + len, t), stroke, StrokeCap.Round)
        drawLine(color, Offset(l, t), Offset(l, t + len), stroke, StrokeCap.Round)
        // Top-right
        drawLine(color, Offset(r, t), Offset(r - len, t), stroke, StrokeCap.Round)
        drawLine(color, Offset(r, t), Offset(r, t + len), stroke, StrokeCap.Round)
        // Bottom-left
        drawLine(color, Offset(l, b), Offset(l + len, b), stroke, StrokeCap.Round)
        drawLine(color, Offset(l, b), Offset(l, b - len), stroke, StrokeCap.Round)
        // Bottom-right
        drawLine(color, Offset(r, b), Offset(r - len, b), stroke, StrokeCap.Round)
        drawLine(color, Offset(r, b), Offset(r, b - len), stroke, StrokeCap.Round)
    }
}

@SuppressLint("MissingPermission")
@Composable
private fun Camera2QrPreview(
    onQrDecoded: (String) -> Unit,
    onError: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val mainHandler = remember { Handler(context.mainLooper) }
    val decodedOnce = remember { AtomicBoolean(false) }

    val holder = remember { Camera2Holder() }

    DisposableEffect(Unit) {
        onDispose {
            holder.close()
        }
    }

    AndroidView(
        modifier = modifier,
        factory = { ctx ->
            TextureView(ctx).apply {
                surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                    override fun onSurfaceTextureAvailable(surface: SurfaceTexture, width: Int, height: Int) {
                        holder.open(
                            context = ctx,
                            texture = surface,
                            mainHandler = mainHandler,
                            onDecoded = { raw ->
                                if (decodedOnce.compareAndSet(false, true)) {
                                    mainHandler.post { onQrDecoded(raw) }
                                }
                            },
                            onError = { err ->
                                mainHandler.post { onError(err) }
                            },
                        )
                    }

                    override fun onSurfaceTextureSizeChanged(surface: SurfaceTexture, width: Int, height: Int) {}
                    override fun onSurfaceTextureDestroyed(surface: SurfaceTexture): Boolean {
                        holder.close()
                        return true
                    }

                    override fun onSurfaceTextureUpdated(surface: SurfaceTexture) {}
                }
            }
        },
    )
}

private class Camera2Holder {
    private var bgThread: HandlerThread? = null
    private var bgHandler: Handler? = null
    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    private var imageReader: ImageReader? = null
    private var lastDecodeMs = 0L
    private val reader = QRCodeReader()
    private val hints = mapOf(DecodeHintType.TRY_HARDER to true)

    @SuppressLint("MissingPermission")
    fun open(
        context: Context,
        texture: SurfaceTexture,
        mainHandler: Handler,
        onDecoded: (String) -> Unit,
        onError: (String) -> Unit,
    ) {
        close()
        val mgr = context.getSystemService(Context.CAMERA_SERVICE) as? CameraManager ?: run {
            onError("Camera service unavailable")
            return
        }
        val camId = mgr.cameraIdList.firstOrNull { id ->
            mgr.getCameraCharacteristics(id).get(CameraCharacteristics.LENS_FACING) ==
                CameraCharacteristics.LENS_FACING_BACK
        } ?: mgr.cameraIdList.firstOrNull() ?: run {
            onError("No camera found on device")
            return
        }

        val map = mgr.getCameraCharacteristics(camId)
            .get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
        val yuvSizes = map?.getOutputSizes(ImageFormat.YUV_420_888)
        val chosen = yuvSizes?.minByOrNull { abs(it.width - 640) + abs(it.height - 480) }
            ?: Size(640, 480)

        texture.setDefaultBufferSize(chosen.width, chosen.height)

        val thread = HandlerThread("volhop-qr-cam").apply { start() }
        val handler = Handler(thread.looper)
        bgThread = thread
        bgHandler = handler

        val imgReader = ImageReader.newInstance(chosen.width, chosen.height, ImageFormat.YUV_420_888, 2)
        imageReader = imgReader
        imgReader.setOnImageAvailableListener({ ir ->
            val img = ir.acquireLatestImage() ?: return@setOnImageAvailableListener
            img.use { frame ->
                val now = System.currentTimeMillis()
                if (now - lastDecodeMs < 150L) return@use
                lastDecodeMs = now

                val plane = frame.planes[0]
                val rowStride = plane.rowStride
                val w = frame.width
                val h = frame.height
                val buf = plane.buffer
                val yData = ByteArray(w * h)
                if (rowStride == w) {
                    buf.get(yData, 0, minOf(buf.remaining(), yData.size))
                } else {
                    val rowBuf = ByteArray(rowStride)
                    for (row in 0 until h) {
                        val toRead = minOf(buf.remaining(), rowStride)
                        buf.get(rowBuf, 0, toRead)
                        System.arraycopy(rowBuf, 0, yData, row * w, w)
                    }
                }

                val src = PlanarYUVLuminanceSource(yData, w, h, 0, 0, w, h, false)
                val decoded = try {
                    reader.decode(BinaryBitmap(HybridBinarizer(src)), hints).text
                } catch (_: Exception) {
                    try {
                        reader.decode(BinaryBitmap(GlobalHistogramBinarizer(src)), hints).text
                    } catch (_: Exception) {
                        null
                    }
                } finally {
                    reader.reset()
                }
                if (!decoded.isNullOrBlank()) {
                    onDecoded(decoded.trim())
                }
            }
        }, handler)

        runCatching {
            mgr.openCamera(camId, object : CameraDevice.StateCallback() {
                override fun onOpened(camera: CameraDevice) {
                    cameraDevice = camera
                    val previewSurface = Surface(texture)
                    val targets = listOf(previewSurface, imgReader.surface)
                    runCatching {
                        val req = camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
                            addTarget(previewSurface)
                            addTarget(imgReader.surface)
                        }
                        @Suppress("DEPRECATION")
                        camera.createCaptureSession(targets, object : CameraCaptureSession.StateCallback() {
                            override fun onConfigured(session: CameraCaptureSession) {
                                captureSession = session
                                runCatching { session.setRepeatingRequest(req.build(), null, handler) }
                            }

                            override fun onConfigureFailed(session: CameraCaptureSession) {
                                mainHandler.post { onError("Camera preview configure failed") }
                            }
                        }, handler)
                    }.onFailure { e ->
                        mainHandler.post { onError("Camera error: ${e.message}") }
                    }
                }

                override fun onDisconnected(camera: CameraDevice) {
                    camera.close()
                }

                override fun onError(camera: CameraDevice, error: Int) {
                    camera.close()
                    mainHandler.post { onError("Camera open error ($error)") }
                }
            }, handler)
        }.onFailure { e ->
            onError("Failed to open camera: ${e.message}")
        }
    }

    fun close() {
        runCatching { captureSession?.close() }
        runCatching { cameraDevice?.close() }
        runCatching { imageReader?.close() }
        captureSession = null
        cameraDevice = null
        imageReader = null
        bgThread?.quitSafely()
        bgThread = null
        bgHandler = null
    }
}
