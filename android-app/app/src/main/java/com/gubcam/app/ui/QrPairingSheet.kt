package com.gubcam.app.ui

import android.Manifest
import android.annotation.SuppressLint
import android.content.ClipboardManager
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import android.graphics.Matrix
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.view.Surface
import android.view.TextureView
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.CameraAlt
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.ContentPaste
import androidx.compose.material.icons.rounded.ErrorOutline
import androidx.compose.material.icons.rounded.Link
import androidx.compose.material.icons.rounded.QrCode2
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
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
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import kotlin.math.max
import androidx.core.content.ContextCompat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import com.gubcam.app.ui.m3e.GubCamMaterialShapes
import com.gubcam.app.ui.m3e.RoundedPolygonShape
import com.gubcam.app.ui.theme.GubCamExpressiveMotionScheme
import java.util.concurrent.atomic.AtomicBoolean

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun QrPairingSheet(
    strings: GubCamStrings,
    onDismiss: () -> Unit,
    onPairConfig: (QrPairConfig) -> Unit,
) {
    val context = LocalContext.current
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)

    var uriText by remember { mutableStateOf("") }
    var clipboardHint by remember { mutableStateOf<String?>(null) }
    var hasPaired by remember { mutableStateOf(false) }

    var hasCameraPermission by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
                PackageManager.PERMISSION_GRANTED,
        )
    }
    val camPermLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        hasCameraPermission = granted
    }

    LaunchedEffect(Unit) {
        if (!hasCameraPermission) {
            camPermLauncher.launch(Manifest.permission.CAMERA)
        }
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        val clip = cm?.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(context)?.toString()?.trim()
        if (!clip.isNullOrEmpty() && QrPairUri.parse(clip).isSuccess) {
            uriText = clip
            clipboardHint = strings.qrClipboardAutoDetected
        }
    }

    fun readClipboardText(): String? {
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        val clip = cm?.primaryClip ?: return null
        if (clip.itemCount == 0) return null
        return clip.getItemAt(0)?.coerceToText(context)?.toString()?.trim()
    }

    val parseResult = remember(uriText) {
        if (uriText.isBlank()) null else QrPairUri.parse(uriText)
    }
    val validConfig = parseResult?.getOrNull()
    val errorMsg = parseResult?.exceptionOrNull()?.message

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        sheetGesturesEnabled = false,
        shape = RoundedCornerShape(topStart = 32.dp, topEnd = 32.dp),
        containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 24.dp)
                .padding(bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Surface(
                    modifier = Modifier
                        .size(44.dp)
                        .clip(RoundedPolygonShape(GubCamMaterialShapes.Squircle)),
                    color = MaterialTheme.colorScheme.primaryContainer,
                    contentColor = MaterialTheme.colorScheme.onPrimaryContainer,
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Icon(
                            imageVector = Icons.Rounded.QrCode2,
                            contentDescription = null,
                            modifier = Modifier.size(24.dp),
                        )
                    }
                }
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = strings.qrTitle,
                        style = MaterialTheme.typography.titleLarge,
                        fontWeight = FontWeight.Bold,
                    )
                    Text(
                        text = strings.qrSubtitle,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                IconButton(onClick = onDismiss) {
                    Icon(
                        imageVector = Icons.Rounded.Close,
                        contentDescription = strings.actionCancel,
                    )
                }
            }

            // Live Camera2 + ZXing QR scanner viewport
            if (hasCameraPermission) {
                LiveQrScannerBox(
                    isValid = validConfig != null,
                    hintText = clipboardHint ?: strings.qrScanHint,
                    onQrTextDecoded = { decoded ->
                        if (!hasPaired) {
                            val parsed = QrPairUri.parse(decoded).getOrNull()
                            if (parsed != null) {
                                hasPaired = true
                                uriText = decoded
                                onPairConfig(parsed)
                            } else {
                                uriText = decoded
                            }
                        }
                    },
                )
            } else {
                Surface(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(180.dp),
                    shape = RoundedCornerShape(24.dp),
                    color = MaterialTheme.colorScheme.surfaceContainerHighest,
                ) {
                    Column(
                        modifier = Modifier
                            .fillMaxSize()
                            .padding(20.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.Center,
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.CameraAlt,
                            contentDescription = null,
                            modifier = Modifier.size(34.dp),
                            tint = MaterialTheme.colorScheme.primary,
                        )
                        Spacer(modifier = Modifier.height(8.dp))
                        Text(
                            text = strings.errCameraPermission,
                            style = MaterialTheme.typography.bodyMedium,
                            textAlign = TextAlign.Center,
                        )
                        Spacer(modifier = Modifier.height(10.dp))
                        FilledTonalButton(
                            onClick = { camPermLauncher.launch(Manifest.permission.CAMERA) },
                            shape = CircleShape,
                        ) {
                            Text(strings.actionGrantCamera)
                        }
                    }
                }
            }

            FilledTonalButton(
                onClick = {
                    val clip = readClipboardText()
                    if (!clip.isNullOrEmpty()) {
                        uriText = clip
                        clipboardHint = if (QrPairUri.parse(clip).isSuccess) {
                            strings.qrClipboardParsed
                        } else {
                            strings.qrClipboardCheckFormat
                        }
                    } else {
                        clipboardHint = strings.qrClipboardEmpty
                    }
                },
                modifier = Modifier
                    .fillMaxWidth()
                    .height(46.dp),
                shape = CircleShape,
            ) {
                Icon(
                    imageVector = Icons.Rounded.ContentPaste,
                    contentDescription = null,
                    modifier = Modifier.size(18.dp),
                )
                Spacer(modifier = Modifier.width(8.dp))
                Text(
                    text = strings.qrPasteLink,
                    style = MaterialTheme.typography.labelLarge,
                )
            }

            OutlinedTextField(
                value = uriText,
                onValueChange = {
                    uriText = it
                    clipboardHint = null
                },
                modifier = Modifier.fillMaxWidth(),
                label = { Text(strings.qrLinkLabel) },
                placeholder = { Text(strings.qrLinkPlaceholder) },
                isError = errorMsg != null,
                minLines = 2,
                maxLines = 4,
                shape = RoundedCornerShape(18.dp),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
            )

            AnimatedVisibility(
                visible = parseResult != null,
                enter = fadeIn(animationSpec = GubCamExpressiveMotionScheme.defaultEffectsSpec()),
                exit = fadeOut(animationSpec = GubCamExpressiveMotionScheme.fastEffectsSpec()),
            ) {
                if (validConfig != null) {
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(20.dp),
                        color = MaterialTheme.colorScheme.tertiaryContainer,
                        contentColor = MaterialTheme.colorScheme.onTertiaryContainer,
                    ) {
                        Column(
                            modifier = Modifier.padding(14.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Icon(
                                    imageVector = Icons.Rounded.CheckCircle,
                                    contentDescription = null,
                                    modifier = Modifier.size(18.dp),
                                )
                                Text(
                                    text = strings.qrReadyTitle(validConfig.version),
                                    style = MaterialTheme.typography.titleSmall,
                                    fontWeight = FontWeight.Bold,
                                )
                            }
                            Text(
                                text = strings.qrHosts(validConfig.ips.joinToString(", ")),
                                style = MaterialTheme.typography.bodySmall,
                                fontFamily = FontFamily.Monospace,
                            )
                            Text(
                                text = strings.qrPortKey(validConfig.port, validConfig.shortFingerprint()),
                                style = MaterialTheme.typography.bodySmall,
                                fontFamily = FontFamily.Monospace,
                            )
                        }
                    }
                } else if (errorMsg != null) {
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(20.dp),
                        color = MaterialTheme.colorScheme.errorContainer,
                        contentColor = MaterialTheme.colorScheme.onErrorContainer,
                    ) {
                        Row(
                            modifier = Modifier.padding(14.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.ErrorOutline,
                                contentDescription = null,
                                modifier = Modifier.size(20.dp),
                            )
                            Text(
                                text = errorMsg,
                                style = MaterialTheme.typography.bodySmall,
                            )
                        }
                    }
                }
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                TextButton(
                    onClick = onDismiss,
                    modifier = Modifier.weight(1f),
                ) {
                    Text(strings.actionCancel)
                }
                Button(
                    onClick = { validConfig?.let(onPairConfig) },
                    enabled = validConfig != null,
                    modifier = Modifier
                        .weight(1.8f)
                        .height(50.dp),
                    shape = CircleShape,
                ) {
                    Icon(
                        imageVector = Icons.Rounded.Link,
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                    )
                    Spacer(modifier = Modifier.width(8.dp))
                    Text(
                        text = strings.qrConnect,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.Bold,
                    )
                }
            }
        }
    }
}

@SuppressLint("MissingPermission")
@Composable
private fun LiveQrScannerBox(
    isValid: Boolean,
    hintText: String,
    onQrTextDecoded: (String) -> Unit,
) {
    val context = LocalContext.current
    val mainHandler = remember { Handler(context.mainLooper) }
    val reader = remember { QRCodeReader() }
    val hints = remember { mapOf(DecodeHintType.TRY_HARDER to true) }
    val scanTransition = rememberInfiniteTransition(label = "qr_scan")
    val scanPos by scanTransition.animateFloat(
        initialValue = 0.14f,
        targetValue = 0.86f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 2000, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
        ),
        label = "qr_scan_y",
    )
    val bracketColor = if (isValid) {
        MaterialTheme.colorScheme.tertiary
    } else {
        MaterialTheme.colorScheme.primary
    }

    var activeSession by remember { mutableStateOf<QrCameraController?>(null) }
    DisposableEffect(Unit) {
        onDispose {
            activeSession?.stop()
            activeSession = null
        }
    }

    Box(
        modifier = Modifier.fillMaxWidth(),
        contentAlignment = Alignment.Center,
    ) {
        Surface(
            modifier = Modifier
                .size(240.dp)
                .clip(RoundedCornerShape(28.dp)),
            shape = RoundedCornerShape(28.dp),
            color = Color.Black,
        ) {
            Box(modifier = Modifier.fillMaxSize()) {
                AndroidView(
                    modifier = Modifier.fillMaxSize(),
                    factory = { ctx ->
                        val sensorRot = resolveBackCameraSensorOrientation(ctx)
                        TextureView(ctx).apply {
                            surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                                override fun onSurfaceTextureAvailable(st: SurfaceTexture, w: Int, h: Int) {
                                    applyQrCenterCropTransform(this@apply, w, h, 640, 480, sensorRot)
                                    activeSession?.stop()
                                    val ctrl = QrCameraController(
                                        context = ctx,
                                        previewTexture = st,
                                        reader = reader,
                                        hints = hints,
                                        onDecoded = { text ->
                                            mainHandler.post { onQrTextDecoded(text) }
                                        },
                                    )
                                    activeSession = ctrl
                                    ctrl.start()
                                }

                                override fun onSurfaceTextureSizeChanged(st: SurfaceTexture, w: Int, h: Int) {
                                    applyQrCenterCropTransform(this@apply, w, h, 640, 480, sensorRot)
                                }

                                override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean {
                                    activeSession?.stop()
                                    activeSession = null
                                    return true
                                }

                                override fun onSurfaceTextureUpdated(st: SurfaceTexture) {}
                            }
                        }
                    },
                )

                Canvas(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(20.dp),
                ) {
                    val corner = 24.dp.toPx()
                    val stroke = 4.dp.toPx()
                    val w = size.width
                    val h = size.height
                    drawLine(bracketColor, Offset(0f, 0f), Offset(corner, 0f), stroke, StrokeCap.Round)
                    drawLine(bracketColor, Offset(0f, 0f), Offset(0f, corner), stroke, StrokeCap.Round)
                    drawLine(bracketColor, Offset(w, 0f), Offset(w - corner, 0f), stroke, StrokeCap.Round)
                    drawLine(bracketColor, Offset(w, 0f), Offset(w, corner), stroke, StrokeCap.Round)
                    drawLine(bracketColor, Offset(0f, h), Offset(corner, h), stroke, StrokeCap.Round)
                    drawLine(bracketColor, Offset(0f, h), Offset(0f, h - corner), stroke, StrokeCap.Round)
                    drawLine(bracketColor, Offset(w, h), Offset(w - corner, h), stroke, StrokeCap.Round)
                    drawLine(bracketColor, Offset(w, h), Offset(w, h - corner), stroke, StrokeCap.Round)
                    if (!isValid) {
                        val y = h * scanPos
                        drawLine(
                            color = bracketColor.copy(alpha = 0.72f),
                            start = Offset(10.dp.toPx(), y),
                            end = Offset(w - 10.dp.toPx(), y),
                            strokeWidth = 2.5.dp.toPx(),
                            cap = StrokeCap.Round,
                        )
                    }
                }

                Surface(
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .padding(bottom = 10.dp, start = 10.dp, end = 10.dp),
                    shape = CircleShape,
                    color = Color.Black.copy(alpha = 0.62f),
                ) {
                    Text(
                        text = hintText,
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
                        style = MaterialTheme.typography.labelSmall,
                        color = Color.White,
                        textAlign = TextAlign.Center,
                        maxLines = 2,
                    )
                }
            }
        }
    }
}

private fun resolveBackCameraSensorOrientation(context: Context): Int {
    return try {
        val mgr = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
        val camId = mgr.cameraIdList.firstOrNull { id ->
            try {
                mgr.getCameraCharacteristics(id).get(CameraCharacteristics.LENS_FACING) ==
                    CameraCharacteristics.LENS_FACING_BACK
            } catch (_: Throwable) {
                false
            }
        } ?: mgr.cameraIdList.firstOrNull() ?: return 90
        mgr.getCameraCharacteristics(camId).get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 90
    } catch (_: Throwable) {
        90
    }
}

private fun applyQrCenterCropTransform(
    tv: TextureView,
    viewW: Int,
    viewH: Int,
    bufW: Int,
    bufH: Int,
    sensorRotDeg: Int,
) {
    if (viewW <= 0 || viewH <= 0 || bufW <= 0 || bufH <= 0) return
    val swapped = (sensorRotDeg % 180) != 0
    val uprightW = if (swapped) bufH.toFloat() else bufW.toFloat()
    val uprightH = if (swapped) bufW.toFloat() else bufH.toFloat()
    val cropScale = max(viewW / uprightW, viewH / uprightH)
    val sx = (uprightW * cropScale) / viewW
    val sy = (uprightH * cropScale) / viewH
    val matrix = Matrix()
    matrix.setScale(sx, sy, viewW / 2f, viewH / 2f)
    tv.setTransform(matrix)
}

private class QrCameraController(
    private val context: Context,
    private val previewTexture: SurfaceTexture,
    private val reader: QRCodeReader,
    private val hints: Map<DecodeHintType, Any>,
    private val onDecoded: (String) -> Unit,
) {
    private val running = AtomicBoolean(false)
    private var thread: HandlerThread? = null
    private var handler: Handler? = null
    private var cameraDevice: CameraDevice? = null
    private var session: CameraCaptureSession? = null
    private var imageReader: ImageReader? = null
    private var previewSurface: Surface? = null
    private var lastDecodeMs = 0L
    private var openRetryCount = 0

    @SuppressLint("MissingPermission")
    fun start() {
        if (!running.compareAndSet(false, true)) return
        val t = HandlerThread("gubcam-qr-scan").also { it.start() }
        thread = t
        val h = Handler(t.looper)
        handler = h
        val mgr = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
        val camId = mgr.cameraIdList.firstOrNull { id ->
            try {
                mgr.getCameraCharacteristics(id).get(CameraCharacteristics.LENS_FACING) ==
                    CameraCharacteristics.LENS_FACING_BACK
            } catch (_: Throwable) {
                false
            }
        } ?: mgr.cameraIdList.firstOrNull()
        if (camId == null) {
            t.quitSafely()
            thread = null
            handler = null
            running.set(false)
            return
        }

        previewTexture.setDefaultBufferSize(640, 480)
        val pvSurface = Surface(previewTexture)
        previewSurface = pvSurface

        val ir = ImageReader.newInstance(640, 480, ImageFormat.YUV_420_888, 2)
        imageReader = ir
        ir.setOnImageAvailableListener({ r ->
            val img = try {
                r.acquireLatestImage()
            } catch (_: Throwable) {
                null
            } ?: return@setOnImageAvailableListener
            try {
                val now = System.currentTimeMillis()
                if (!running.get() || now - lastDecodeMs < 180L) return@setOnImageAvailableListener
                lastDecodeMs = now
                val yPlane = img.planes[0]
                val buf = yPlane.buffer
                val w = img.width
                val hImg = img.height
                val rowStride = yPlane.rowStride
                val luma = if (rowStride == w) {
                    ByteArray(buf.remaining()).also { buf.get(it) }
                } else {
                    ByteArray(w * hImg).also { out ->
                        for (row in 0 until hImg) {
                            buf.position(row * rowStride)
                            buf.get(out, row * w, w)
                        }
                    }
                }
                val source = PlanarYUVLuminanceSource(luma, w, hImg, 0, 0, w, hImg, false)
                val bitmap = BinaryBitmap(HybridBinarizer(source))
                val res = try {
                    reader.decode(bitmap, hints)
                } catch (_: Throwable) {
                    null
                } finally {
                    reader.reset()
                }
                val text = res?.text
                if (!text.isNullOrBlank()) {
                    // Only stop scanning once a valid GubCam pairing URI is recognized.
                    if (QrPairUri.parse(text).isSuccess) {
                        running.set(false)
                    }
                    onDecoded(text)
                }
            } finally {
                img.close()
            }
        }, h)

        openCameraAttempt(mgr, camId, pvSurface, ir, h)
    }

    @SuppressLint("MissingPermission")
    private fun openCameraAttempt(
        mgr: CameraManager,
        camId: String,
        pvSurface: Surface,
        ir: ImageReader,
        h: Handler,
    ) {
        if (!running.get()) return
        try {
            mgr.openCamera(
                camId,
                object : CameraDevice.StateCallback() {
                    @Suppress("DEPRECATION")
                    override fun onOpened(device: CameraDevice) {
                        if (!running.get()) {
                            device.close()
                            return
                        }
                        openRetryCount = 0
                        cameraDevice = device
                        try {
                            val req = device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
                                addTarget(pvSurface)
                                addTarget(ir.surface)
                                set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE)
                            }
                            device.createCaptureSession(
                                listOf(pvSurface, ir.surface),
                                object : CameraCaptureSession.StateCallback() {
                                    override fun onConfigured(s: CameraCaptureSession) {
                                        if (!running.get()) {
                                            s.close()
                                            return
                                        }
                                        session = s
                                        try {
                                            s.setRepeatingRequest(req.build(), null, h)
                                        } catch (_: Throwable) {}
                                    }

                                    override fun onConfigureFailed(s: CameraCaptureSession) {}
                                },
                                h,
                            )
                        } catch (_: Throwable) {}
                    }

                    override fun onDisconnected(device: CameraDevice) {
                        device.close()
                    }

                    override fun onError(device: CameraDevice, error: Int) {
                        device.close()
                        if (error == CameraDevice.StateCallback.ERROR_CAMERA_IN_USE &&
                            running.get() && openRetryCount < 4
                        ) {
                            openRetryCount += 1
                            h.postDelayed({ openCameraAttempt(mgr, camId, pvSurface, ir, h) }, 150L)
                        }
                    }
                },
                h,
            )
        } catch (_: Throwable) {}
    }

    fun stop() {
        running.set(false)
        val h = handler
        val t = thread
        handler = null
        thread = null
        val cleanup = {
            try { session?.stopRepeating() } catch (_: Throwable) {}
            try { session?.close() } catch (_: Throwable) {}
            session = null
            try { cameraDevice?.close() } catch (_: Throwable) {}
            cameraDevice = null
            try { imageReader?.close() } catch (_: Throwable) {}
            imageReader = null
            try { previewSurface?.release() } catch (_: Throwable) {}
            previewSurface = null
        }
        if (h != null && t != null && android.os.Looper.myLooper() != t.looper) {
            val latch = java.util.concurrent.CountDownLatch(1)
            h.post {
                try {
                    cleanup()
                } finally {
                    latch.countDown()
                }
            }
            try {
                latch.await(300L, java.util.concurrent.TimeUnit.MILLISECONDS)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            }
        } else {
            cleanup()
        }
        t?.quitSafely()
    }
}
