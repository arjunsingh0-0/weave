package org.weave.android.service

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageFormat
import android.graphics.Matrix
import android.hardware.camera2.CameraCaptureSession
import java.io.ByteArrayOutputStream
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.ImageReader
import android.media.MediaRecorder
import android.os.Handler
import android.os.HandlerThread
import android.util.Base64
import android.util.Log
import android.util.Size
import android.view.OrientationEventListener
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs

/**
 * Low-latency Continuity Camera & Mic Streamer (Android Camera2 + OrientationEventListener).
 * - Automatically computes exact `JPEG_ORIENTATION` from `SENSOR_ORIENTATION` + live tilt angle
 *   so vertical (portrait) and horizontal (landscape) phone holding orient properly on GNOME!
 * - Picks a crisp low-latency resolution (~640x480 / 854x480 @ JPEG quality 54, ~25-35KB/frame)
 *   and drops frames if network is busy so PipeWire webcam latency stays ~100ms!
 */
class WeaveCameraStreamer(
    private val context: Context,
    private val onJpegFrame: (seq: Long, width: Int, height: Int, rotation: Int, jpegB64: String) -> Unit,
    private val onAudioFrame: (seq: Long, sampleRate: Int, channels: Int, pcm16B64: String) -> Unit,
    private val onStatus: (active: Boolean, lens: String, torch: Boolean, error: String?) -> Unit,
) {
    private var bgThread: HandlerThread? = null
    private var bgHandler: Handler? = null
    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    private var imageReader: ImageReader? = null
    private var audioThread: Thread? = null
    private var orientationListener: OrientationEventListener? = null
    private val sendExecutor = Executors.newSingleThreadExecutor()
    private val sendingFrame = AtomicBoolean(false)
    private val running = AtomicBoolean(false)
    private val frameSeq = AtomicLong(0)
    private val audioSeq = AtomicLong(0)
    private val currentDeviceDeg = AtomicInteger(0) // 0=portrait, 90, 180, 270
    private var sensorOrientation = 90
    private var isFrontFacing = false
    private var lastFrameMs = 0L

    private var currentLens = "rear_wide"
    private var currentTorch = false
    private var currentQuality = "1080p" // "1080p" or "4k"

    @SuppressLint("MissingPermission")
    fun start(
        lens: String = "rear_wide",
        torch: Boolean = false,
        includeMic: Boolean = true,
        quality: String = "1080p",
    ) {
        stop(notify = false)
        currentLens = lens
        currentTorch = torch
        currentQuality = quality
        running.set(true)

        val thread = HandlerThread("WeaveCamera").also { it.start() }
        bgThread = thread
        val handler = Handler(thread.looper)
        bgHandler = handler

        val camMgr = context.getSystemService(CameraManager::class.java)
        if (camMgr == null) {
            onStatus(false, lens, false, "CameraManager unavailable")
            return
        }
        val camId = pickCameraId(camMgr, lens)
        if (camId == null) {
            onStatus(false, lens, false, "No camera found for lens=$lens")
            return
        }

        val chars = camMgr.getCameraCharacteristics(camId)
        sensorOrientation = chars.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 90
        isFrontFacing = chars.get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_FRONT

        startOrientationListener()

        val chosen = pickStreamSize(chars, quality)
        Log.i("WeaveCam", "Opening camera $camId ($lens, quality=$quality, sensor=$sensorOrientation) at ${chosen.width}x${chosen.height}")

        val reader = ImageReader.newInstance(chosen.width, chosen.height, ImageFormat.JPEG, 2)
        reader.setOnImageAvailableListener({ r ->
            val img = r.acquireLatestImage() ?: return@setOnImageAvailableListener
            try {
                val now = System.currentTimeMillis()
                val minIntervalMs = if (currentQuality == "4k") 55L else 33L
                // Up to 30 FPS (1080p) / 18 FPS (4K), dropping cleanly if previous send is in flight
                if (!running.get() || now - lastFrameMs < minIntervalMs || !sendingFrame.compareAndSet(false, true)) {
                    return@setOnImageAvailableListener
                }
                lastFrameMs = now
                val buf = img.planes[0].buffer
                val bytes = ByteArray(buf.remaining())
                buf.get(bytes)
                val w = img.width
                val h = img.height
                val rot = computeJpegOrientation()
                val seq = frameSeq.incrementAndGet()
                sendExecutor.execute {
                    try {
                        // Physically rotate JPEG pixels into guaranteed upright orientation
                        // (eliminates EXIF mismatch & green-bar bugs on Linux PipeWire clients!)
                        val uprightBytes = if (rot != 0) rotateJpegPixels(bytes, rot) else bytes
                        val b64 = Base64.encodeToString(uprightBytes, Base64.NO_WRAP)
                        onJpegFrame(seq, w, h, 0, b64)
                    } catch (e: Exception) {
                        Log.w("WeaveCam", "frame send failed: ${e.message}")
                    } finally {
                        sendingFrame.set(false)
                    }
                }
            } finally {
                img.close()
            }
        }, handler)
        imageReader = reader

        runCatching {
            camMgr.openCamera(
                camId,
                object : CameraDevice.StateCallback() {
                    override fun onOpened(camera: CameraDevice) {
                        cameraDevice = camera
                        createSession(camera, reader, handler)
                    }

                    override fun onDisconnected(camera: CameraDevice) {
                        stop(notify = true, error = "Camera disconnected")
                    }

                    override fun onError(camera: CameraDevice, error: Int) {
                        stop(notify = true, error = "Camera error ($error)")
                    }
                },
                handler,
            )
        }.onFailure {
            stop(notify = true, error = it.message ?: "Camera permission denied")
            return
        }

        if (includeMic) {
            startMicLoop()
        }
    }

    private fun startOrientationListener() {
        runCatching {
            val listener = object : OrientationEventListener(context) {
                override fun onOrientationChanged(orientation: Int) {
                    if (orientation == ORIENTATION_UNKNOWN) return
                    val snapped = ((orientation + 45) / 90 * 90) % 360
                    if (currentDeviceDeg.getAndSet(snapped) != snapped) {
                        // Immediately update live capture request JPEG_ORIENTATION on tilt!
                        updateRepeatingRequest()
                    }
                }
            }
            if (listener.canDetectOrientation()) {
                listener.enable()
                orientationListener = listener
            }
        }
    }

    private fun computeJpegOrientation(): Int {
        val deviceDeg = currentDeviceDeg.get()
        return if (isFrontFacing) {
            (sensorOrientation - deviceDeg + 360) % 360
        } else {
            (sensorOrientation + deviceDeg) % 360
        }
    }

    private fun createSession(camera: CameraDevice, reader: ImageReader, handler: Handler) {
        @Suppress("DEPRECATION")
        runCatching {
            camera.createCaptureSession(
                listOf(reader.surface),
                object : CameraCaptureSession.StateCallback() {
                    override fun onConfigured(session: CameraCaptureSession) {
                        if (!running.get()) return
                        captureSession = session
                        updateRepeatingRequest()
                        onStatus(true, currentLens, currentTorch, null)
                    }

                    override fun onConfigureFailed(session: CameraCaptureSession) {
                        stop(notify = true, error = "Camera session configure failed")
                    }
                },
                handler,
            )
        }.onFailure {
            stop(notify = true, error = it.message)
        }
    }

    private fun updateRepeatingRequest() {
        val cam = cameraDevice ?: return
        val session = captureSession ?: return
        val reader = imageReader ?: return
        val handler = bgHandler ?: return
        runCatching {
            val req = cam.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
                addTarget(reader.surface)
                set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO)
                set(CaptureRequest.JPEG_QUALITY, 80.toByte())
                set(CaptureRequest.JPEG_ORIENTATION, 0)
                set(
                    CaptureRequest.FLASH_MODE,
                    if (currentTorch) CaptureRequest.FLASH_MODE_TORCH else CaptureRequest.FLASH_MODE_OFF,
                )
            }.build()
            session.setRepeatingRequest(req, null, handler)
        }
    }

    @SuppressLint("MissingPermission")
    private fun startMicLoop() {
        val sampleRate = 48000
        val minBuf = AudioRecord.getMinBufferSize(
            sampleRate,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
        ).coerceAtLeast(3840)

        audioThread = Thread {
            val rec = runCatching {
                AudioRecord(
                    MediaRecorder.AudioSource.VOICE_COMMUNICATION,
                    sampleRate,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                    minBuf,
                )
            }.getOrNull() ?: return@Thread

            try {
                rec.startRecording()
                val buf = ByteArray(3840)
                while (running.get()) {
                    val n = rec.read(buf, 0, buf.size)
                    if (n > 0) {
                        val slice = if (n == buf.size) buf else buf.copyOf(n)
                        val b64 = Base64.encodeToString(slice, Base64.NO_WRAP)
                        onAudioFrame(audioSeq.incrementAndGet(), sampleRate, 1, b64)
                    }
                }
            } catch (_: Exception) {
            } finally {
                runCatching { rec.stop() }
                runCatching { rec.release() }
            }
        }.apply { start() }
    }

    fun stop(notify: Boolean = true, error: String? = null) {
        val wasRunning = running.getAndSet(false)
        runCatching { orientationListener?.disable() }
        orientationListener = null
        runCatching { captureSession?.close() }
        runCatching { cameraDevice?.close() }
        runCatching { imageReader?.close() }
        runCatching { bgThread?.quitSafely() }
        captureSession = null
        cameraDevice = null
        imageReader = null
        bgThread = null
        bgHandler = null
        audioThread = null
        if (notify && (wasRunning || error != null)) {
            onStatus(false, currentLens, false, error)
        }
    }

    private fun rotateJpegPixels(jpegBytes: ByteArray, degrees: Int): ByteArray {
        val src = BitmapFactory.decodeByteArray(jpegBytes, 0, jpegBytes.size) ?: return jpegBytes
        val matrix = Matrix().apply {
            postRotate(degrees.toFloat())
            if (isFrontFacing) postScale(-1f, 1f)
        }
        val rotated = Bitmap.createBitmap(src, 0, 0, src.width, src.height, matrix, false)
        val out = ByteArrayOutputStream(jpegBytes.size)
        rotated.compress(Bitmap.CompressFormat.JPEG, 78, out)
        src.recycle()
        if (rotated !== src) rotated.recycle()
        return out.toByteArray()
    }

    private fun pickStreamSize(chars: CameraCharacteristics, quality: String): Size {
        val map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
        val sizes = map?.getOutputSizes(ImageFormat.JPEG)?.toList().orEmpty()
        if (sizes.isEmpty()) return Size(1920, 1080)
        if (quality == "4k") {
            val uhd = sizes.filter { it.width in 2560..4096 && it.height in 1440..2304 }
            val pool = uhd.ifEmpty { sizes }
            return pool.minByOrNull { abs(it.width - 3840) + abs(it.height - 2160) } ?: Size(3840, 2160)
        }
        val fhd = sizes.filter { it.width in 1600..2048 && it.height in 900..1200 }
        val pool = fhd.ifEmpty { sizes.filter { it.width <= 1920 } }.ifEmpty { sizes }
        return pool.minByOrNull { abs(it.width - 1920) + abs(it.height - 1080) } ?: Size(1920, 1080)
    }

    private fun pickCameraId(camMgr: CameraManager, lens: String): String? {
        val wantFacing = if (lens == "front") {
            CameraCharacteristics.LENS_FACING_FRONT
        } else {
            CameraCharacteristics.LENS_FACING_BACK
        }
        val candidates = camMgr.cameraIdList.filter { id ->
            camMgr.getCameraCharacteristics(id).get(CameraCharacteristics.LENS_FACING) == wantFacing
        }
        if (candidates.isEmpty()) return camMgr.cameraIdList.firstOrNull()
        if (lens == "rear_ultrawide" && candidates.size > 1) {
            return candidates.minByOrNull { id ->
                camMgr.getCameraCharacteristics(id)
                    .get(CameraCharacteristics.LENS_INFO_AVAILABLE_FOCAL_LENGTHS)
                    ?.minOrNull() ?: 99f
            } ?: candidates.first()
        }
        return candidates.first()
    }
}
