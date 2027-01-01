package com.bhojantra.app;

import android.app.NativeActivity;
import android.content.Intent;
import android.os.Build;
import android.os.Bundle;
import android.system.ErrnoException;
import android.system.Os;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowManager;
import android.window.OnBackInvokedDispatcher;

/**
 * Pure Java NativeActivity host for the shared BHOJANTRA Rust Liquid Glass UI.
 * Exports the active Gradle product flavor (`founder`, `staff`, `attendance`, `kitchen`)
 * and app private files dir via env vars before `android_main` starts, keeps the
 * screen awake, routes hardware Back, and launches `FaceCaptureActivity` for real
 * on-device front-camera Face ID enrollment & verification.
 */
public class MainActivity extends NativeActivity {
    private static final int REQ_FACE_CAPTURE = 4102;

    static {
        System.loadLibrary("bhojantra_android");
    }

    private static native boolean nativeOnBackPressed();

    private static native void nativeOnFaceCaptured(
            String mode,
            boolean isVerify,
            String empCode,
            short[] dims,
            int livenessX1000,
            int qualityX1000,
            int samples,
            int eyeDistPx,
            float yawDeg,
            float rollDeg,
            float pitchDeg,
            int inferenceMs,
            String source,
            String error
    );

    /** Called from Rust (`apps/android/src/lib.rs`) via JNI to toggle Android kiosk lock-task & FLAG_SECURE. */
    public void setKioskLockTask(final boolean enabled, final boolean blockCapture) {
        runOnUiThread(() -> {
            if (blockCapture) {
                getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            } else {
                getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);
            }
            try {
                if (enabled) {
                    startLockTask();
                } else {
                    stopLockTask();
                }
            } catch (Exception ignored) {
                // Screen pinning may require user confirmation or Device Owner mode.
            }
        });
    }

    /** Called from Rust (`apps/android/src/lib.rs`) via JNI to open live camera capture. */
    public void launchFaceCapture(
            final String mode,
            final String empCode,
            final String cameraLens,
            final boolean checkLiveness,
            final int livenessThresholdX1000,
            final float maxPoseDeg
    ) {
        runOnUiThread(() -> {
            Intent intent = new Intent(MainActivity.this, FaceCaptureActivity.class);
            intent.putExtra(FaceCaptureActivity.EXTRA_MODE, mode != null ? mode : "enroll");
            intent.putExtra(FaceCaptureActivity.EXTRA_EMP_CODE, empCode != null ? empCode : "");
            intent.putExtra(FaceCaptureActivity.EXTRA_CAMERA_LENS, cameraLens != null ? cameraLens : "front");
            intent.putExtra(FaceCaptureActivity.EXTRA_CHECK_LIVENESS, checkLiveness);
            intent.putExtra(FaceCaptureActivity.EXTRA_LIVENESS_THR_X1000, livenessThresholdX1000);
            intent.putExtra(FaceCaptureActivity.EXTRA_MAX_POSE_DEG, maxPoseDeg);
            try {
                startActivityForResult(intent, REQ_FACE_CAPTURE);
            } catch (Exception ex) {
                nativeOnFaceCaptured(
                        mode != null ? mode : "enroll",
                        !"enroll".equalsIgnoreCase(mode),
                        empCode != null ? empCode : "",
                        new short[0],
                        0,
                        0,
                        0,
                        0,
                        0f,
                        0f,
                        0f,
                        0,
                        "On-Device Camera",
                        "Camera launch failed: " + ex.getMessage()
                );
            }
        });
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQ_FACE_CAPTURE) {
            String mode = data != null ? data.getStringExtra(FaceCaptureActivity.EXTRA_MODE) : "enroll";
            if (mode == null || mode.isEmpty()) mode = "enroll";
            boolean isVerify = data != null ? data.getBooleanExtra(FaceCaptureActivity.EXTRA_IS_VERIFY, !"enroll".equalsIgnoreCase(mode)) : !"enroll".equalsIgnoreCase(mode);
            String emp = data != null ? data.getStringExtra(FaceCaptureActivity.EXTRA_EMP_CODE) : "";
            if (resultCode == RESULT_OK && data != null) {
                short[] dims = data.getShortArrayExtra(FaceCaptureActivity.EXTRA_DIMS);
                int live = data.getIntExtra(FaceCaptureActivity.EXTRA_LIVENESS_X1000, 0);
                int qual = data.getIntExtra(FaceCaptureActivity.EXTRA_QUALITY_X1000, 0);
                int samples = data.getIntExtra(FaceCaptureActivity.EXTRA_SAMPLES, 0);
                int eyePx = data.getIntExtra(FaceCaptureActivity.EXTRA_EYE_DIST_PX, 0);
                float yaw = data.getFloatExtra(FaceCaptureActivity.EXTRA_YAW_DEG, 0f);
                float roll = data.getFloatExtra(FaceCaptureActivity.EXTRA_ROLL_DEG, 0f);
                float pitch = data.getFloatExtra(FaceCaptureActivity.EXTRA_PITCH_DEG, 0f);
                int infMs = data.getIntExtra(FaceCaptureActivity.EXTRA_INFERENCE_MS, 0);
                String src = data.getStringExtra(FaceCaptureActivity.EXTRA_SOURCE);
                String err = data.getStringExtra(FaceCaptureActivity.EXTRA_ERROR);
                nativeOnFaceCaptured(
                        mode,
                        isVerify,
                        emp != null ? emp : "",
                        dims != null ? dims : new short[0],
                        live,
                        qual,
                        samples,
                        eyePx,
                        yaw,
                        roll,
                        pitch,
                        infMs,
                        src != null ? src : "On-Device Camera",
                        err != null ? err : ""
                );
            } else {
                String err = data != null ? data.getStringExtra(FaceCaptureActivity.EXTRA_ERROR) : "Cancelled by user";
                nativeOnFaceCaptured(
                        mode,
                        isVerify,
                        emp != null ? emp : "",
                        new short[0],
                        0,
                        0,
                        0,
                        0,
                        0f,
                        0f,
                        0f,
                        0,
                        "On-Device Camera",
                        err != null && !err.isEmpty() ? err : "Face capture cancelled"
                );
            }
        }
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        if (!nativeOnBackPressed()) {
            super.onBackPressed();
        }
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        int resId = getResources().getIdentifier("app_profile", "string", getPackageName());
        String profile = (resId != 0) ? getString(resId) : "full";
        try {
            Os.setenv("BHOJANTRA_APP_PROFILE", profile, true);
            Os.setenv("BHOJANTRA_FILES_DIR", getFilesDir().getAbsolutePath(), true);
        } catch (ErrnoException ignored) {
            // Falls back to default profile if OS blocks environment mutation.
        }
        super.onCreate(savedInstanceState);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        if (Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                    () -> {
                        if (!nativeOnBackPressed()) {
                            finish();
                        }
                    }
            );
        }
        hideSystemBars();
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        if (event.getKeyCode() == KeyEvent.KEYCODE_BACK && event.getAction() == KeyEvent.ACTION_UP) {
            if (nativeOnBackPressed()) {
                return true;
            }
        }
        return super.dispatchKeyEvent(event);
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            hideSystemBars();
        }
    }

    private void hideSystemBars() {
        View decor = getWindow().getDecorView();
        decor.setSystemUiVisibility(
                View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                        | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                        | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                        | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
        );
    }
}
