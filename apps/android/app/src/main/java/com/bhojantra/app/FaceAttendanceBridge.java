package com.bhojantra.app;

import android.content.Context;
import android.content.res.AssetManager;
import android.graphics.Bitmap;

import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.util.List;

/**
 * Clean-room pure-Java reflection adapter strictly for **Face ID + QR Attendance**.
 * Loads an external on-device Face Liveness & Recognition SDK at runtime ONLY when
 * present and licensed for this appId — zero proprietary AARs, weights, or keys are
 * bundled in this repository.
 *
 * Contract defaults:
 * - Liveness check enabled, level 0 (high accuracy)
 * - Liveness threshold: 0.700 (ISO/IEC 30107-1 anti-spoof gate)
 * - Identify threshold: 0.800
 * - NV21 orientation modes: front camera = 7, back camera = 6
 */
public final class FaceAttendanceBridge {
    public static final int SDK_SUCCESS = 0;
    public static final int LIVENESS_LEVEL_ACCURATE = 0;
    public static final int LIVENESS_LEVEL_LIGHTWEIGHT = 1;
    public static final float DEFAULT_LIVENESS_THRESHOLD = 0.7f;
    public static final float DEFAULT_IDENTIFY_THRESHOLD = 0.8f;
    public static final int NV21_MODE_FRONT = 7;
    public static final int NV21_MODE_BACK = 6;

    public static final class DetectionResult {
        public final int faceCount;
        public final int x1;
        public final int y1;
        public final int x2;
        public final int y2;
        public final float liveness;
        public final float yaw;
        public final float roll;
        public final float pitch;
        public final Object rawBox;

        DetectionResult(
                int faceCount,
                int x1,
                int y1,
                int x2,
                int y2,
                float liveness,
                float yaw,
                float roll,
                float pitch,
                Object rawBox
        ) {
            this.faceCount = faceCount;
            this.x1 = x1;
            this.y1 = y1;
            this.x2 = x2;
            this.y2 = y2;
            this.liveness = liveness;
            this.yaw = yaw;
            this.roll = roll;
            this.pitch = pitch;
            this.rawBox = rawBox;
        }
    }

    private final Class<?> sdkClass;
    private final Class<?> paramClass;
    private boolean initialized;

    private FaceAttendanceBridge(Class<?> sdkClass, Class<?> paramClass) {
        this.sdkClass = sdkClass;
        this.paramClass = paramClass;
    }

    /**
     * Resolves the runtime SDK classes by package prefix (e.g. passed from local config).
     * Returns null if no external SDK AAR is linked into this APK.
     */
    public static FaceAttendanceBridge loadIfPresent(String sdkPackagePrefix) {
        if (sdkPackagePrefix == null || sdkPackagePrefix.trim().isEmpty()) {
            return null;
        }
        String prefix = sdkPackagePrefix.trim();
        try {
            Class<?> sdk = Class.forName(prefix + ".FaceSDK");
            Class<?> param = Class.forName(prefix + ".FaceDetectionParam");
            return new FaceAttendanceBridge(sdk, param);
        } catch (ClassNotFoundException ignored) {
            return null;
        }
    }

    public int activateAndInit(Context context, String licenseKey) throws Exception {
        if (licenseKey == null || licenseKey.trim().isEmpty()) {
            return -1;
        }
        Method setAct = sdkClass.getMethod("setActivation", String.class);
        int ret = ((Integer) setAct.invoke(null, licenseKey)).intValue();
        if (ret != SDK_SUCCESS) {
            return ret;
        }
        Method init = sdkClass.getMethod("init", AssetManager.class);
        ret = ((Integer) init.invoke(null, context.getAssets())).intValue();
        initialized = (ret == SDK_SUCCESS);
        return ret;
    }

    public boolean isInitialized() {
        return initialized;
    }

    public Bitmap nv21ToBitmap(byte[] nv21, int width, int height, boolean frontCamera) throws Exception {
        int mode = frontCamera ? NV21_MODE_FRONT : NV21_MODE_BACK;
        Method fn = sdkClass.getMethod("yuv2Bitmap", byte[].class, int.class, int.class, int.class);
        return (Bitmap) fn.invoke(null, nv21, width, height, mode);
    }

    public DetectionResult detectSingleFace(Bitmap bitmap, boolean checkLiveness, int livenessLevel) throws Exception {
        Object param = paramClass.getDeclaredConstructor().newInstance();
        paramClass.getField("check_liveness").setBoolean(param, checkLiveness);
        paramClass.getField("check_liveness_level").setInt(param, livenessLevel);

        Method detect = sdkClass.getMethod("faceDetection", Bitmap.class, paramClass);
        List<?> boxes = (List<?>) detect.invoke(null, bitmap, param);
        if (boxes == null || boxes.isEmpty()) {
            return new DetectionResult(0, 0, 0, 0, 0, 0f, 0f, 0f, 0f, null);
        }
        Object b = boxes.get(0);
        Class<?> bc = b.getClass();
        Field x1 = bc.getField("x1");
        Field y1 = bc.getField("y1");
        Field x2 = bc.getField("x2");
        Field y2 = bc.getField("y2");
        Field live = bc.getField("liveness");
        Field yaw = bc.getField("yaw");
        Field roll = bc.getField("roll");
        Field pitch = bc.getField("pitch");
        return new DetectionResult(
                boxes.size(),
                x1.getInt(b),
                y1.getInt(b),
                x2.getInt(b),
                y2.getInt(b),
                live.getFloat(b),
                yaw.getFloat(b),
                roll.getFloat(b),
                pitch.getFloat(b),
                b
        );
    }

    public byte[] extractTemplate(Bitmap bitmap, Object rawFaceBox) throws Exception {
        Method fn = sdkClass.getMethod("templateExtraction", Bitmap.class, rawFaceBox.getClass());
        return (byte[]) fn.invoke(null, bitmap, rawFaceBox);
    }

    public float calculateSimilarity(byte[] probeTemplate, byte[] enrolledTemplate) throws Exception {
        Method fn = sdkClass.getMethod("similarityCalculation", byte[].class, byte[].class);
        return ((Float) fn.invoke(null, probeTemplate, enrolledTemplate)).floatValue();
    }
}
