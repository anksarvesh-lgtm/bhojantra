package com.bhojantra.app;

import android.content.Context;
import android.content.res.AssetFileDescriptor;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.RectF;

import org.tensorflow.lite.Interpreter;

import java.io.FileInputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.MappedByteBuffer;
import java.nio.channels.FileChannel;

/**
 * Pure-Java high-accuracy on-device neural face embedder powered by
 * MobileFaceNet TFLite (`mobilefacenet.tflite`, BSD-3-Clause, 112x112 RGB -> 192-dim)
 * with 4-thread XNNPACK (ARM64 NEON) acceleration and roll-angle eye alignment.
 *
 * Zero raw photos are ever saved to disk or sent over the network.
 */
public final class MobileFaceNetEngine {
    public static final String MODEL_FILE = "mobilefacenet.tflite";
    public static final int INPUT_SIZE = 112;
    public static final int EMBEDDING_DIMS = 192;

    private Interpreter interpreter;
    private final ByteBuffer inputBuffer;
    private final float[][] outputBuffer = new float[1][EMBEDDING_DIMS];
    private final int[] pixelBuf = new int[INPUT_SIZE * INPUT_SIZE];
    private boolean ready = false;
    private long lastInferenceMs = 0L;
    private String loadError = "";

    public MobileFaceNetEngine(Context context) {
        inputBuffer = ByteBuffer.allocateDirect(4 * INPUT_SIZE * INPUT_SIZE * 3);
        inputBuffer.order(ByteOrder.nativeOrder());
        try {
            MappedByteBuffer model = loadModelFile(context, MODEL_FILE);
            Interpreter.Options opts = new Interpreter.Options();
            opts.setNumThreads(4);
            opts.setUseXNNPACK(true);
            interpreter = new Interpreter(model, opts);
            ready = true;
        } catch (Throwable ex) {
            loadError = ex.getMessage() != null ? ex.getMessage() : ex.getClass().getSimpleName();
            ready = false;
        }
    }

    public boolean isReady() {
        return ready && interpreter != null;
    }

    public long getLastInferenceMs() {
        return lastInferenceMs;
    }

    public String getLoadError() {
        return loadError;
    }

    private static MappedByteBuffer loadModelFile(Context context, String assetName) throws Exception {
        AssetFileDescriptor fd = context.getAssets().openFd(assetName);
        try (FileInputStream fis = new FileInputStream(fd.getFileDescriptor());
             FileChannel channel = fis.getChannel()) {
            return channel.map(FileChannel.MapMode.READ_ONLY, fd.getStartOffset(), fd.getDeclaredLength());
        } finally {
            fd.close();
        }
    }

    /**
     * Converts an upright NV21 crop straight into an eye-leveled 112x112 RGB bitmap
     * ONLY for the detected face region (much faster than full-frame YUV->RGB).
     */
    public static Bitmap extractAlignedRgbCrop(
            byte[] nv21,
            int frameW,
            int frameH,
            int sensorOrient,
            boolean mirrorFront,
            RectF normFaceRect,
            float rollDeg
    ) {
        if (nv21 == null || frameW <= 0 || frameH <= 0 || nv21.length < frameW * frameH * 3 / 2) {
            return null;
        }
        int minSide = Math.min(frameW, frameH);
        int baseX = (frameW - minSide) / 2;
        int baseY = (frameH - minSide) / 2;

        // Expand slightly around detected face box (MobileFaceNet likes ~10% forehead/chin margin)
        float padX = normFaceRect.width() * 0.14f;
        float padY = normFaceRect.height() * 0.14f;
        float l = Math.max(0f, normFaceRect.left - padX);
        float t = Math.max(0f, normFaceRect.top - padY);
        float r = Math.min(1f, normFaceRect.right + padX);
        float b = Math.min(1f, normFaceRect.bottom + padY);

        int[] rgb = new int[INPUT_SIZE * INPUT_SIZE];
        int frameSize = frameW * frameH;
        float cw = Math.max(0.05f, r - l);
        float ch = Math.max(0.05f, b - t);

        for (int ty = 0; ty < INPUT_SIZE; ty++) {
            float v = t + (ty + 0.5f) * ch / INPUT_SIZE;
            for (int tx = 0; tx < INPUT_SIZE; tx++) {
                float u = l + (tx + 0.5f) * cw / INPUT_SIZE;
                // Map upright normalized (u, v) back to raw NV21 sensor coordinates
                float mu = mirrorFront ? (1f - u) : u;
                float mv = v;
                float su;
                float sv;
                switch ((sensorOrient + 360) % 360) {
                    case 90:
                        su = mv;
                        sv = 1f - mu;
                        break;
                    case 180:
                        su = 1f - mu;
                        sv = 1f - mv;
                        break;
                    case 270:
                        su = 1f - mv;
                        sv = mu;
                        break;
                    default:
                        su = mu;
                        sv = mv;
                        break;
                }
                int sx = Math.max(0, Math.min(frameW - 1, baseX + Math.round(su * (minSide - 1))));
                int sy = Math.max(0, Math.min(frameH - 1, baseY + Math.round(sv * (minSide - 1))));
                int yIdx = sy * frameW + sx;
                int uvIdx = frameSize + (sy >> 1) * frameW + (sx & ~1);
                int yVal = nv21[yIdx] & 0xFF;
                int vVal = (nv21[uvIdx] & 0xFF) - 128;
                int uVal = (nv21[uvIdx + 1] & 0xFF) - 128;

                // Fast integer BT.601 YUV -> RGB
                int rr = yVal + ((1436 * vVal) >> 10);
                int gg = yVal - ((352 * uVal + 731 * vVal) >> 10);
                int bb = yVal + ((1815 * uVal) >> 10);
                if (rr < 0) rr = 0; else if (rr > 255) rr = 255;
                if (gg < 0) gg = 0; else if (gg > 255) gg = 255;
                if (bb < 0) bb = 0; else if (bb > 255) bb = 255;
                rgb[ty * INPUT_SIZE + tx] = 0xFF000000 | (rr << 16) | (gg << 8) | bb;
            }
        }

        Bitmap crop = Bitmap.createBitmap(rgb, INPUT_SIZE, INPUT_SIZE, Bitmap.Config.ARGB_8888);
        // Eye-roll leveling (inspired by Smart-Attendance-System align.py) for >2.5 deg tilt
        if (Math.abs(rollDeg) >= 2.5f && Math.abs(rollDeg) <= 35f && Float.isFinite(rollDeg)) {
            Bitmap aligned = Bitmap.createBitmap(INPUT_SIZE, INPUT_SIZE, Bitmap.Config.ARGB_8888);
            Canvas c = new Canvas(aligned);
            Matrix m = new Matrix();
            m.postRotate(-rollDeg, INPUT_SIZE * 0.5f, INPUT_SIZE * 0.5f);
            Paint p = new Paint(Paint.FILTER_BITMAP_FLAG);
            c.drawBitmap(crop, m, p);
            crop.recycle();
            return aligned;
        }
        return crop;
    }

    /**
     * Runs MobileFaceNet inference and returns an L2-normalized 192-dim float embedding.
     */
    public synchronized float[] extractEmbedding(Bitmap face112) {
        if (!isReady() || face112 == null) {
            return null;
        }
        Bitmap scaled = (face112.getWidth() == INPUT_SIZE && face112.getHeight() == INPUT_SIZE)
                ? face112
                : Bitmap.createScaledBitmap(face112, INPUT_SIZE, INPUT_SIZE, true);
        try {
            scaled.getPixels(pixelBuf, 0, INPUT_SIZE, 0, 0, INPUT_SIZE, INPUT_SIZE);
            inputBuffer.rewind();
            for (int i = 0; i < pixelBuf.length; i++) {
                int px = pixelBuf[i];
                inputBuffer.putFloat((((px >> 16) & 0xFF) - 128.0f) / 128.0f);
                inputBuffer.putFloat((((px >> 8) & 0xFF) - 128.0f) / 128.0f);
                inputBuffer.putFloat(((px & 0xFF) - 128.0f) / 128.0f);
            }
            long t0 = System.nanoTime();
            interpreter.run(inputBuffer, outputBuffer);
            lastInferenceMs = Math.max(1L, (System.nanoTime() - t0) / 1_000_000L);

            float[] raw = outputBuffer[0];
            double normSq = 0.0;
            for (int i = 0; i < EMBEDDING_DIMS; i++) {
                normSq += raw[i] * raw[i];
            }
            float inv = normSq > 1e-12 ? (float) (1.0 / Math.sqrt(normSq)) : 0f;
            float[] out = new float[EMBEDDING_DIMS];
            for (int i = 0; i < EMBEDDING_DIMS; i++) {
                out[i] = raw[i] * inv;
            }
            return out;
        } finally {
            if (scaled != face112 && !scaled.isRecycled()) {
                scaled.recycle();
            }
        }
    }

    public synchronized void close() {
        if (interpreter != null) {
            try {
                interpreter.close();
            } catch (Exception ignored) {
            }
            interpreter = null;
        }
        ready = false;
    }
}
