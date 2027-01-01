package com.bhojantra.app;

import android.Manifest;
import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PointF;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.hardware.Camera;
import android.media.FaceDetector;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.util.TypedValue;
import android.view.HapticFeedbackConstants;
import android.view.Gravity;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.util.Arrays;
import java.util.List;

/**
 * Hands-free, zero-click iOS Face ID–style live camera Enrollment & Auth activity
 * for Campus wali coffee / BHOJANTRA Attendance (pure Java, zero raw photos saved).
 *
 * Enroll mode (0 clicks):
 *  - Opens camera and immediately scans live frames on a background ML thread.
 *  - Detects 5 pose buckets: CENTER, LEFT, RIGHT, UP, DOWN using Android's
 *    `FaceDetector` euler pose when reported PLUS real geometric eye-midpoint /
 *    edge-symmetry yaw & pitch estimation (works even on OEMs that stub pose=0).
 *  - Lights up an Apple-style 36-tick radial ring around the circular face frame
 *    with haptic tick feedback as each angle is captured automatically.
 *  - Runs MobileFaceNet-192 (TFLite XNNPACK 4-thread) at every accepted angle,
 *    checks identity consistency against CENTER, averages all 5 embeddings into
 *    one L2-normalized centroid, plays confirm checkmark, and auto-saves!
 *
 * Identify (1:N) / Verify (1:1) mode (0 clicks):
 *  - Automatically locks a live, sharp face passing liveness & pose gates,
 *    confirms 2 consistent consecutive MobileFaceNet-192 embeddings, averages
 *    them, and returns immediately with inference latency (ms).
 */
@SuppressWarnings("deprecation")
public class FaceCaptureActivity extends Activity implements SurfaceHolder.Callback, Camera.PreviewCallback {
    public static final String EXTRA_MODE = "mode";
    public static final String EXTRA_EMP_CODE = "emp_code";
    public static final String EXTRA_CAMERA_LENS = "camera_lens";
    public static final String EXTRA_CHECK_LIVENESS = "check_liveness";
    public static final String EXTRA_LIVENESS_THR_X1000 = "liveness_threshold_x1000";
    public static final String EXTRA_MAX_POSE_DEG = "max_pose_deg";
    public static final String EXTRA_IS_VERIFY = "is_verify";
    public static final String EXTRA_DIMS = "dims";
    public static final String EXTRA_LIVENESS_X1000 = "liveness_x1000";
    public static final String EXTRA_QUALITY_X1000 = "quality_x1000";
    public static final String EXTRA_SAMPLES = "samples";
    public static final String EXTRA_EYE_DIST_PX = "eye_dist_px";
    public static final String EXTRA_YAW_DEG = "yaw_deg";
    public static final String EXTRA_ROLL_DEG = "roll_deg";
    public static final String EXTRA_PITCH_DEG = "pitch_deg";
    public static final String EXTRA_INFERENCE_MS = "inference_ms";
    public static final String EXTRA_SOURCE = "source";
    public static final String EXTRA_ERROR = "error";

    private static final int REQ_CAMERA_PERM = 7101;
    private static final int DIMS_FALLBACK = 64;

    // 5 iOS-style enrollment pose buckets: CENTER, LEFT, RIGHT, UP, DOWN
    private static final int POSE_CENTER = 0;
    private static final int POSE_LEFT = 1;
    private static final int POSE_RIGHT = 2;
    private static final int POSE_UP = 3;
    private static final int POSE_DOWN = 4;
    private static final int POSE_COUNT = 5;
    private static final String[] POSE_PROMPTS = new String[]{
            "Look straight into the circle to begin",
            "Slowly turn your head LEFT",
            "Slowly turn your head RIGHT",
            "Slowly tilt your head UP",
            "Slowly tilt your head DOWN"
    };

    private String captureMode = "enroll"; // "enroll" | "identify" | "verify"
    private boolean isVerify = false;
    private boolean checkLiveness = true;
    private int livenessThresholdX1000 = 700;
    private float maxPoseDeg = 30.0f;
    private String empCode = "EMP-104";
    private boolean useFrontCamera = true;
    private int cameraOrientation = 90;
    private Camera camera;
    private SurfaceView surfaceView;
    private SurfaceHolder surfaceHolder;
    private FaceIdRingOverlay overlayView;
    private TextView statusView;
    private TextView metricsView;
    private Button permBtn;

    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private HandlerThread mlThread;
    private Handler mlHandler;
    private MobileFaceNetEngine mlEngine;
    private volatile boolean processingFrame = false;
    private volatile boolean finished = false;
    private volatile boolean completing = false;
    private long lastAnalyzeMs = 0L;
    private long lastAngleCapturedMs = 0L;
    private int lastInferenceMs = 0;

    // Live quality & motion-liveness trackers (RAM only)
    private float[] prevLumaSmall = null;
    private int motionHits = 0;
    private int lastMotionX1000 = 0;
    private boolean usedFaceDetector = false;

    // Baseline eye geometry & facial asymmetry captured at CENTER for reliable yaw/pitch
    private boolean hasBaseline = false;
    private float baseMidX = 0.5f;
    private float baseMidY = 0.48f;
    private float baseEyeDist = 0.25f;
    private float baseLrAsym = 0f;
    private float baseTbRatio = 0f;

    // 5-angle enrollment buffers
    private final float[][] poseEmbeddings = new float[POSE_COUNT][];
    private final int[] poseQualities = new int[POSE_COUNT];
    private final int[] poseLiveness = new int[POSE_COUNT];
    private final boolean[] poseDone = new boolean[POSE_COUNT];
    private final boolean[] radialTicks = new boolean[36];
    private int bestEyeDistPx = 0;
    private float centerYaw = 0f;
    private float centerRoll = 0f;
    private float centerPitch = 0f;

    // Zero-click Verify/Identify 2-frame consensus buffer
    private float[] pendingVerifyEmb = null;
    private int pendingVerifyQual = 0;
    private int pendingVerifyLive = 0;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);

        Intent in = getIntent();
        String mode = in != null ? in.getStringExtra(EXTRA_MODE) : "enroll";
        captureMode = (mode != null && !mode.trim().isEmpty()) ? mode.trim().toLowerCase() : "enroll";
        isVerify = !"enroll".equals(captureMode);
        String ec = in != null ? in.getStringExtra(EXTRA_EMP_CODE) : "";
        empCode = (ec != null && !ec.trim().isEmpty()) ? ec.trim().toUpperCase() : "EMP-104";
        if (in != null) {
            String lens = in.getStringExtra(EXTRA_CAMERA_LENS);
            useFrontCamera = !"back".equalsIgnoreCase(lens);
            checkLiveness = in.getBooleanExtra(EXTRA_CHECK_LIVENESS, true);
            livenessThresholdX1000 = Math.max(0, Math.min(1000, in.getIntExtra(EXTRA_LIVENESS_THR_X1000, 700)));
            maxPoseDeg = Math.max(10f, Math.min(60f, in.getFloatExtra(EXTRA_MAX_POSE_DEG, 30f)));
        }

        buildUi();

        mlThread = new HandlerThread("face-ml-worker");
        mlThread.start();
        mlHandler = new Handler(mlThread.getLooper());
        mlHandler.post(() -> {
            mlEngine = new MobileFaceNetEngine(getApplicationContext());
            mainHandler.post(() -> {
                if (!finished && metricsView != null) {
                    metricsView.setText(mlEngine.isReady()
                            ? "MobileFaceNet-192 ready · auto-scanning (no click needed)"
                            : "Optical-64 ready · auto-scanning (no click needed)");
                }
            });
        });

        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            permBtn.setVisibility(View.GONE);
        } else {
            statusView.setText("Camera permission needed for Face ID.");
            permBtn.setVisibility(View.VISIBLE);
            requestPermissions(new String[]{Manifest.permission.CAMERA}, REQ_CAMERA_PERM);
        }
    }

    private void buildUi() {
        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.parseColor("#120404"));

        surfaceView = new SurfaceView(this);
        surfaceHolder = surfaceView.getHolder();
        surfaceHolder.addCallback(this);
        root.addView(surfaceView, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
        ));

        overlayView = new FaceIdRingOverlay(this, !isVerify);
        root.addView(overlayView, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
        ));

        // Top header bar
        LinearLayout topBar = new LinearLayout(this);
        topBar.setOrientation(LinearLayout.VERTICAL);
        topBar.setPadding(dp(20), dp(42), dp(20), dp(14));
        topBar.setBackgroundColor(Color.parseColor("#99120404"));

        TextView titleView = new TextView(this);
        if ("identify".equals(captureMode)) {
            titleView.setText("Face ID · Auto Identify (1:N)");
        } else if (isVerify) {
            titleView.setText("Face ID · Auto Verify · " + empCode);
        } else {
            titleView.setText("Set Up Face ID · " + empCode);
        }
        titleView.setTextColor(Color.parseColor("#FFF8F2"));
        titleView.setTextSize(TypedValue.COMPLEX_UNIT_SP, 21);
        titleView.setTypeface(Typeface.DEFAULT_BOLD);
        topBar.addView(titleView);

        TextView sub = new TextView(this);
        sub.setText(isVerify
                ? "Hands-free live scan · zero clicks · zero photos saved"
                : "Move your head gently around the circle · all 5 angles auto-save");
        sub.setTextColor(Color.parseColor("#E2CEC6"));
        sub.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f);
        topBar.addView(sub);

        FrameLayout.LayoutParams topLp = new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT
        );
        topLp.gravity = Gravity.TOP;
        root.addView(topBar, topLp);

        // Bottom controls panel (clean iOS feel: prompt + metrics + Cancel / Flip only!)
        LinearLayout bottomBar = new LinearLayout(this);
        bottomBar.setOrientation(LinearLayout.VERTICAL);
        bottomBar.setGravity(Gravity.CENTER_HORIZONTAL);
        bottomBar.setPadding(dp(20), dp(14), dp(20), dp(34));
        bottomBar.setBackgroundColor(Color.parseColor("#CC1A0707"));

        statusView = new TextView(this);
        statusView.setText(isVerify
                ? "Position your face in the circle — scanning automatically"
                : POSE_PROMPTS[0]);
        statusView.setTextColor(Color.parseColor("#FFF8F2"));
        statusView.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        statusView.setTypeface(Typeface.DEFAULT_BOLD);
        statusView.setGravity(Gravity.CENTER);
        bottomBar.addView(statusView);

        metricsView = new TextView(this);
        metricsView.setText("Starting live camera...");
        metricsView.setTextColor(Color.parseColor("#FFCC88"));
        metricsView.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.2f);
        metricsView.setGravity(Gravity.CENTER);
        metricsView.setPadding(0, dp(5), 0, dp(14));
        bottomBar.addView(metricsView);

        LinearLayout btnRow = new LinearLayout(this);
        btnRow.setOrientation(LinearLayout.HORIZONTAL);
        btnRow.setGravity(Gravity.CENTER);

        Button cancelBtn = makeButton("Cancel", "#33FFF0E4", "#FFF8F2");
        cancelBtn.setOnClickListener(v -> cancelAndFinish("Cancelled by user"));
        LinearLayout.LayoutParams cLp = new LinearLayout.LayoutParams(0, dp(46), 1f);
        cLp.setMarginEnd(dp(10));
        btnRow.addView(cancelBtn, cLp);

        permBtn = makeButton("Grant Camera", "#FF7852", "#FFFFFF");
        permBtn.setOnClickListener(v ->
                requestPermissions(new String[]{Manifest.permission.CAMERA}, REQ_CAMERA_PERM));
        LinearLayout.LayoutParams pLp = new LinearLayout.LayoutParams(0, dp(46), 1.3f);
        pLp.setMarginEnd(dp(10));
        permBtn.setVisibility(View.GONE);
        btnRow.addView(permBtn, pLp);

        Button switchBtn = makeButton("Flip Camera", "#33FFF0E4", "#FFF8F2");
        switchBtn.setOnClickListener(v -> {
            useFrontCamera = !useFrontCamera;
            resetPoseProgress();
            openSelectedCamera();
        });
        LinearLayout.LayoutParams swLp = new LinearLayout.LayoutParams(0, dp(46), 1f);
        btnRow.addView(switchBtn, swLp);

        bottomBar.addView(btnRow, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
        ));

        FrameLayout.LayoutParams botLp = new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT
        );
        botLp.gravity = Gravity.BOTTOM;
        root.addView(bottomBar, botLp);

        setContentView(root);
    }

    private void resetPoseProgress() {
        hasBaseline = false;
        Arrays.fill(poseDone, false);
        Arrays.fill(poseEmbeddings, null);
        Arrays.fill(radialTicks, false);
        pendingVerifyEmb = null;
        bestEyeDistPx = 0;
        if (overlayView != null) {
            overlayView.setProgressState(radialTicks, -1, false, false, 0, null, "");
        }
    }

    private Button makeButton(String text, String bgHex, String fgHex) {
        Button b = new Button(this);
        b.setText(text);
        b.setAllCaps(false);
        b.setTextColor(Color.parseColor(fgHex));
        b.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        b.setTypeface(Typeface.DEFAULT_BOLD);
        b.setBackground(roundRect(bgHex, 12));
        return b;
    }

    private GradientDrawable roundRect(String colorHex, int radiusDp) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(Color.parseColor(colorHex));
        d.setCornerRadius(dp(radiusDp));
        return d;
    }

    private int dp(int v) {
        return Math.round(TypedValue.applyDimension(
                TypedValue.COMPLEX_UNIT_DIP, v, getResources().getDisplayMetrics()
        ));
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == REQ_CAMERA_PERM) {
            if (grantResults.length > 0 && grantResults[0] == PackageManager.PERMISSION_GRANTED) {
                permBtn.setVisibility(View.GONE);
                statusView.setText(isVerify
                        ? "Position your face in the circle — scanning automatically"
                        : POSE_PROMPTS[0]);
                openSelectedCamera();
            } else {
                cancelAndFinish("Camera permission denied. Enable Camera in Settings.");
            }
        }
    }

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            openSelectedCamera();
        }
    }

    @Override
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        if (camera != null) {
            try {
                camera.stopPreview();
                camera.setPreviewDisplay(holder);
                camera.setPreviewCallback(this);
                camera.startPreview();
            } catch (Exception ignored) {
            }
        }
    }

    @Override
    public void surfaceDestroyed(SurfaceHolder holder) {
        releaseCamera();
    }

    @Override
    protected void onPause() {
        super.onPause();
        releaseCamera();
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (camera == null && surfaceHolder != null && surfaceHolder.getSurface() != null
                && surfaceHolder.getSurface().isValid()
                && checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            openSelectedCamera();
        }
    }

    @Override
    protected void onDestroy() {
        finished = true;
        releaseCamera();
        if (mlHandler != null && mlEngine != null) {
            final MobileFaceNetEngine eng = mlEngine;
            mlHandler.post(eng::close);
        }
        if (mlThread != null) {
            mlThread.quitSafely();
            mlThread = null;
        }
        super.onDestroy();
    }

    private void openSelectedCamera() {
        releaseCamera();
        int count = Camera.getNumberOfCameras();
        if (count <= 0) {
            cancelAndFinish("No camera hardware found.");
            return;
        }
        int wanted = useFrontCamera ? Camera.CameraInfo.CAMERA_FACING_FRONT : Camera.CameraInfo.CAMERA_FACING_BACK;
        int chosen = 0;
        Camera.CameraInfo info = new Camera.CameraInfo();
        for (int i = 0; i < count; i++) {
            Camera.getCameraInfo(i, info);
            if (info.facing == wanted) {
                chosen = i;
                break;
            }
        }
        Camera.getCameraInfo(chosen, info);
        useFrontCamera = (info.facing == Camera.CameraInfo.CAMERA_FACING_FRONT);
        cameraOrientation = info.orientation;

        try {
            camera = Camera.open(chosen);
            Camera.Parameters params = camera.getParameters();
            Camera.Size best = pickPreviewSize(params.getSupportedPreviewSizes(), 640, 480);
            if (best != null) {
                params.setPreviewSize(best.width, best.height);
            }
            List<String> focusModes = params.getSupportedFocusModes();
            if (focusModes != null && focusModes.contains(Camera.Parameters.FOCUS_MODE_CONTINUOUS_VIDEO)) {
                params.setFocusMode(Camera.Parameters.FOCUS_MODE_CONTINUOUS_VIDEO);
            }
            camera.setParameters(params);

            Camera.Size chosenSize = camera.getParameters().getPreviewSize();
            if (chosenSize != null) {
                final int pw = chosenSize.width;
                final int ph = chosenSize.height;
                final int rot = info.orientation % 360;
                mainHandler.post(() -> applyAspectFillLayout(pw, ph, rot));
            }
            int displayRot = (info.facing == Camera.CameraInfo.CAMERA_FACING_FRONT)
                    ? (360 - (info.orientation % 360)) % 360
                    : info.orientation % 360;
            camera.setDisplayOrientation(displayRot);
            if (surfaceHolder != null && surfaceHolder.getSurface() != null && surfaceHolder.getSurface().isValid()) {
                camera.setPreviewDisplay(surfaceHolder);
                camera.setPreviewCallback(this);
                camera.startPreview();
            }
        } catch (Exception ex) {
            cancelAndFinish("Unable to open camera: " + ex.getMessage());
        }
    }

    private void applyAspectFillLayout(int previewW, int previewH, int sensorOrient) {
        if (surfaceView == null || previewW <= 0 || previewH <= 0) return;
        View parent = (View) surfaceView.getParent();
        if (parent == null || parent.getWidth() <= 0 || parent.getHeight() <= 0) return;
        boolean swapped = (sensorOrient == 90 || sensorOrient == 270);
        float srcW = swapped ? previewH : previewW;
        float srcH = swapped ? previewW : previewH;
        float scale = Math.max(parent.getWidth() / srcW, parent.getHeight() / srcH);
        FrameLayout.LayoutParams lp = new FrameLayout.LayoutParams(
                Math.round(srcW * scale),
                Math.round(srcH * scale)
        );
        lp.gravity = Gravity.CENTER;
        surfaceView.setLayoutParams(lp);
    }

    private Camera.Size pickPreviewSize(List<Camera.Size> sizes, int targetW, int targetH) {
        if (sizes == null || sizes.isEmpty()) return null;
        Camera.Size best = sizes.get(0);
        int bestDiff = Integer.MAX_VALUE;
        for (Camera.Size s : sizes) {
            int diff = Math.abs(s.width - targetW) + Math.abs(s.height - targetH);
            if (diff < bestDiff) {
                bestDiff = diff;
                best = s;
            }
        }
        return best;
    }

    private void releaseCamera() {
        if (camera != null) {
            try {
                camera.setPreviewCallback(null);
                camera.stopPreview();
            } catch (Exception ignored) {
            }
            try {
                camera.release();
            } catch (Exception ignored) {
            }
            camera = null;
        }
    }

    @Override
    public void onPreviewFrame(byte[] data, Camera cam) {
        if (finished || completing || processingFrame || data == null || cam == null || mlHandler == null) {
            return;
        }
        long now = System.currentTimeMillis();
        // Fast continuous live scanning (~9–10 Hz) on background ML thread
        if (now - lastAnalyzeMs < 105L) return;
        lastAnalyzeMs = now;
        processingFrame = true;

        final int w;
        final int h;
        try {
            Camera.Size sz = cam.getParameters().getPreviewSize();
            w = sz.width;
            h = sz.height;
        } catch (Exception e) {
            processingFrame = false;
            return;
        }
        final byte[] frameCopy = Arrays.copyOf(data, data.length);
        final int orient = cameraOrientation;
        final boolean mirror = useFrontCamera;
        mlHandler.post(() -> analyzeFrameBg(frameCopy, w, h, orient, mirror));
    }

    private void analyzeFrameBg(byte[] data, int w, int h, int orient, boolean mirror) {
        Bitmap upright = null;
        Bitmap crop64 = null;
        try {
            upright = nv21ToUprightGrayBitmap(data, w, h, orient, mirror, 224);
            if (upright == null) return;
            int uw = upright.getWidth();
            int uh = upright.getHeight();

            float meanLum = 0f;
            float[] lumaSmall = new float[16 * 16];
            int idx = 0;
            int stepX = Math.max(1, uw / 16);
            int stepY = Math.max(1, uh / 16);
            for (int gy = 0; gy < 16; gy++) {
                for (int gx = 0; gx < 16; gx++) {
                    float lum = Color.red(upright.getPixel(Math.min(uw - 1, gx * stepX), Math.min(uh - 1, gy * stepY)));
                    lumaSmall[idx++] = lum;
                    meanLum += lum;
                }
            }
            meanLum /= 256f;

            if (prevLumaSmall != null) {
                float deltaSum = 0f;
                for (int i = 0; i < 256; i++) deltaSum += Math.abs(lumaSmall[i] - prevLumaSmall[i]);
                float meanDelta = deltaSum / 256f;
                if (meanDelta >= 1.8f && meanDelta <= 68f) {
                    motionHits = Math.min(motionHits + 1, 10);
                } else {
                    motionHits = Math.max(0, motionHits - 1);
                }
                lastMotionX1000 = Math.min(1000, Math.round(meanDelta * 90f) + motionHits * 65);
            }
            prevLumaSmall = lumaSmall;

            FaceDetector detector = new FaceDetector(uw, uh, 2);
            FaceDetector.Face[] faces = new FaceDetector.Face[2];
            int found = detector.findFaces(upright, faces);

            boolean faceFound = false;
            int eyeDistPx = 0;
            int confX1000 = 0;
            float rawYaw = 0f, rawRoll = 0f, rawPitch = 0f;
            float midNx = 0.5f, midNy = 0.48f, eyeNd = 0.25f;
            RectF faceRect = new RectF(uw * 0.2f, uh * 0.16f, uw * 0.8f, uh * 0.84f);
            RectF normFaceBox = null;

            if (found >= 1 && faces[0] != null) {
                PointF mid = new PointF();
                faces[0].getMidPoint(mid);
                float ed = faces[0].eyesDistance();
                if (ed >= uw * 0.12f) {
                    faceFound = true;
                    usedFaceDetector = true;
                    eyeDistPx = Math.round(ed);
                    confX1000 = Math.min(1000, Math.round(faces[0].confidence() * 1000f));
                    rawYaw = finiteOrZero(faces[0].pose(FaceDetector.Face.EULER_Y));
                    rawRoll = finiteOrZero(faces[0].pose(FaceDetector.Face.EULER_Z));
                    rawPitch = finiteOrZero(faces[0].pose(FaceDetector.Face.EULER_X));
                    midNx = mid.x / uw;
                    midNy = mid.y / uh;
                    eyeNd = ed / uw;
                    float halfW = ed * 1.15f;
                    faceRect = new RectF(
                            Math.max(0, mid.x - halfW),
                            Math.max(0, mid.y - ed * 1.05f),
                            Math.min(uw, mid.x + halfW),
                            Math.min(uh, mid.y + ed * 1.55f)
                    );
                    normFaceBox = new RectF(
                            faceRect.left / uw,
                            faceRect.top / uh,
                            faceRect.right / uw,
                            faceRect.bottom / uh
                    );
                }
            }

            if (!faceFound) {
                motionHits = Math.max(0, motionHits - 2);
                final int fFound = found;
                final String engBadge = (mlEngine != null && mlEngine.isReady()) ? "Neural192" : "Opt64";
                mainHandler.post(() -> {
                    if (finished || completing) return;
                    overlayView.setProgressState(
                            radialTicks, nextPendingPose(), false, false, completedPoseCount(), null, ""
                    );
                    statusView.setText(fFound > 1
                            ? "Only 1 person inside the circle"
                            : (isVerify ? "Look into the circle — auto-scanning" : POSE_PROMPTS[nextPendingPose()]));
                    metricsView.setText(String.format("%s · Searching face... · L:%d/%d",
                            engBadge, Math.min(240, motionHits * 30), livenessThresholdX1000));
                });
                return;
            }

            // Quality + Sobel sharpness + Left/Right & Top/Bottom symmetry for rock-solid angle tracking
            int rx = Math.max(0, (int) faceRect.left);
            int ry = Math.max(0, (int) faceRect.top);
            int rw = Math.max(16, Math.min(uw - rx, (int) faceRect.width()));
            int rh = Math.max(16, Math.min(uh - ry, (int) faceRect.height()));
            Bitmap sub = Bitmap.createBitmap(upright, rx, ry, rw, rh);
            crop64 = Bitmap.createScaledBitmap(sub, 64, 64, true);
            sub.recycle();

            float[] gray = new float[4096];
            double sum = 0.0, sumSq = 0.0;
            for (int y = 0; y < 64; y++) {
                for (int x = 0; x < 64; x++) {
                    float g = Color.red(crop64.getPixel(x, y));
                    gray[y * 64 + x] = g;
                    sum += g;
                    sumSq += g * g;
                }
            }
            double mean = sum / 4096.0;
            double stdDev = Math.sqrt(Math.max(0.0, (sumSq / 4096.0) - mean * mean));

            double lapSum = 0.0;
            double leftEdge = 0.0, rightEdge = 0.0, topEdge = 0.0, botEdge = 0.0;
            int lapCnt = 0;
            for (int y = 2; y < 62; y += 2) {
                for (int x = 2; x < 62; x += 2) {
                    int c = y * 64 + x;
                    double lap = Math.abs(4.0 * gray[c] - gray[c - 1] - gray[c + 1] - gray[c - 64] - gray[c + 64]);
                    lapSum += lap;
                    lapCnt++;
                    if (x < 32) leftEdge += lap; else rightEdge += lap;
                    if (y < 32) topEdge += lap; else botEdge += lap;
                }
            }
            double sharpness = lapCnt > 0 ? lapSum / lapCnt : 0.0;
            float lrAsym = (float) ((leftEdge - rightEdge) / Math.max(1.0, leftEdge + rightEdge));
            float tbRatio = (float) ((topEdge - botEdge) / Math.max(1.0, topEdge + botEdge));

            boolean lightOk = meanLum >= 42f && meanLum <= 228f;
            boolean sharpOk = sharpness >= 4.8 && stdDev >= 16.0;
            boolean singleOk = found == 1;

            int qualScore = Math.min(1000,
                    (lightOk ? 280 : Math.max(0, Math.round(meanLum * 3f)))
                            + Math.min(260, Math.round((float) (stdDev * 5.2)))
                            + Math.min(220, Math.round((float) (sharpness * 14.0)))
                            + 240);
            int liveScore = Math.min(1000,
                    430 + Math.min(350, motionHits * 105 + (lastMotionX1000 / 5))
                            + (confX1000 / 5) + (sharpOk ? 120 : 0));

            // Hybrid angle estimator: uses OS euler pose when non-zero, paired with real
            // eye-midpoint shift + facial edge symmetry so it works on EVERY Android OEM!
            float yawEst = Math.abs(rawYaw) > 1.5f
                    ? rawYaw
                    : (hasBaseline
                    ? ((midNx - baseMidX) / Math.max(0.12f, baseEyeDist)) * 28f + (lrAsym - baseLrAsym) * 65f
                    : 0f);
            float pitchEst = Math.abs(rawPitch) > 1.5f
                    ? rawPitch
                    : (hasBaseline
                    ? ((midNy - baseMidY) / Math.max(0.12f, baseEyeDist)) * 26f + (tbRatio - baseTbRatio) * 58f
                    : 0f);
            float rollEst = rawRoll;

            boolean liveGateOk = !checkLiveness || liveScore >= livenessThresholdX1000;
            boolean frameReady = singleOk && lightOk && sharpOk && liveGateOk;

            // Always run MobileFaceNet-192 automatically when frame passes quality!
            float[] emb = null;
            int infMs = lastInferenceMs;
            boolean usedNeural = false;
            if (frameReady) {
                if (mlEngine != null && mlEngine.isReady() && normFaceBox != null) {
                    Bitmap rgb112 = MobileFaceNetEngine.extractAlignedRgbCrop(
                            data, w, h, orient, mirror, normFaceBox, rollEst
                    );
                    if (rgb112 != null) {
                        emb = mlEngine.extractEmbedding(rgb112);
                        rgb112.recycle();
                        infMs = (int) mlEngine.getLastInferenceMs();
                        lastInferenceMs = infMs;
                        usedNeural = (emb != null && emb.length == MobileFaceNetEngine.EMBEDDING_DIMS);
                    }
                }
                if (emb == null) {
                    emb = extractDescriptor64(gray);
                }
            }

            final int fQual = qualScore;
            final int fLive = liveScore;
            final int fEye = eyeDistPx;
            final float fYaw = yawEst, fRoll = rollEst, fPitch = pitchEst;
            final float fMidNx = midNx, fMidNy = midNy, fEyeNd = eyeNd;
            final float fLrAsym = lrAsym, fTbRatio = tbRatio;
            final int fInfMs = infMs;
            final boolean fUsedNeural = usedNeural;
            final float[] fEmb = emb;
            final RectF fBox = normFaceBox;
            final String engBadge = (mlEngine != null && mlEngine.isReady()) ? "Neural192" : "Opt64";

            mainHandler.post(() -> {
                if (finished || completing) return;
                String tag = (liveGateOk ? "REAL " : "SPOOF ") + fLive;

                if (!frameReady || fEmb == null) {
                    overlayView.setProgressState(radialTicks, nextPendingPose(), false, liveGateOk, completedPoseCount(), fBox, tag);
                    statusView.setText(!singleOk ? "Only 1 person allowed"
                            : (!lightOk ? "Move to brighter, even light"
                            : (!sharpOk ? "Hold slightly steadier..."
                            : "Blink or move gently for liveness")));
                    metricsView.setText(String.format("%s · Q:%d · L:%d/%d · Y%.0f P%.0f",
                            engBadge, fQual, fLive, livenessThresholdX1000, fYaw, fPitch));
                    return;
                }

                if (isVerify) {
                    handleAutoVerifyFrame(fEmb, fQual, fLive, fEye, fYaw, fRoll, fPitch, fInfMs, fUsedNeural, fBox, tag, engBadge);
                } else {
                    handleAutoEnrollFrame(fEmb, fQual, fLive, fEye, fYaw, fRoll, fPitch,
                            fMidNx, fMidNy, fEyeNd, fLrAsym, fTbRatio, fInfMs, fUsedNeural, fBox, tag, engBadge);
                }
            });
        } catch (Throwable ignored) {
        } finally {
            if (crop64 != null && !crop64.isRecycled()) crop64.recycle();
            if (upright != null && !upright.isRecycled()) upright.recycle();
            processingFrame = false;
        }
    }

    private void handleAutoVerifyFrame(
            float[] emb, int qual, int live, int eyePx, float yaw, float roll, float pitch,
            int infMs, boolean usedNeural, RectF box, String tag, String engBadge
    ) {
        boolean poseOk = Math.abs(yaw) <= maxPoseDeg && Math.abs(roll) <= maxPoseDeg && Math.abs(pitch) <= maxPoseDeg;
        if (!poseOk) {
            pendingVerifyEmb = null;
            overlayView.setProgressState(radialTicks, -1, false, true, 0, box, tag);
            statusView.setText(String.format("Face camera straight (max %.0f°)", maxPoseDeg));
            return;
        }
        // Light half ring on frame 1, full ring + instant auto-return on agreeing frame 2!
        if (pendingVerifyEmb == null || pendingVerifyEmb.length != emb.length) {
            pendingVerifyEmb = emb;
            pendingVerifyQual = qual;
            pendingVerifyLive = live;
            for (int i = 0; i < 18; i++) radialTicks[i] = true;
            overlayView.setProgressState(radialTicks, -1, true, true, 1, box, tag);
            statusView.setText("Locking Face ID...");
            metricsView.setText(String.format("%s %dms · Confirming frame 1/2 · L:%d", engBadge, infMs, live));
            return;
        }
        float agree = cosineFloat(pendingVerifyEmb, emb);
        if (agree < (usedNeural ? 0.68f : 0.60f)) {
            pendingVerifyEmb = emb;
            return;
        }
        // Average 2 agreeing frames for even higher accuracy & speed!
        float[] avg = new float[emb.length];
        for (int i = 0; i < emb.length; i++) avg[i] = 0.5f * (pendingVerifyEmb[i] + emb[i]);
        Arrays.fill(radialTicks, true);
        overlayView.setProgressState(radialTicks, -1, true, true, 5, box, "LOCKED");
        overlayView.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
        statusView.setText("Face ID Verified!");
        metricsView.setText(String.format("%s %dms · Consistency %.0f%%", engBadge, infMs, agree * 100f));
        completing = true;
        final short[] packed = quantizeNormalized(avg);
        final int avgLive = (pendingVerifyLive + live) / 2;
        final int avgQual = (pendingVerifyQual + qual) / 2;
        mainHandler.postDelayed(() ->
                finishWithSuccess(packed, avgLive, avgQual, 2, eyePx, yaw, roll, pitch, infMs, usedNeural, 0),
                240L
        );
    }

    private void handleAutoEnrollFrame(
            float[] emb, int qual, int live, int eyePx, float yaw, float roll, float pitch,
            float midNx, float midNy, float eyeNd, float lrAsym, float tbRatio,
            int infMs, boolean usedNeural, RectF box, String tag, String engBadge
    ) {
        long now = System.currentTimeMillis();
        if (now - lastAngleCapturedMs < 280L) {
            overlayView.setProgressState(radialTicks, nextPendingPose(), true, true, completedPoseCount(), box, tag);
            return;
        }

        // First accepted pose MUST be CENTER so we establish accurate baseline eye/symmetry anchors
        int targetBucket = -1;
        if (!poseDone[POSE_CENTER]) {
            boolean centered = midNx >= 0.30f && midNx <= 0.70f && midNy >= 0.25f && midNy <= 0.70f;
            if (centered && Math.abs(roll) <= 22f) {
                hasBaseline = true;
                baseMidX = midNx;
                baseMidY = midNy;
                baseEyeDist = eyeNd;
                baseLrAsym = lrAsym;
                baseTbRatio = tbRatio;
                centerYaw = yaw;
                centerRoll = roll;
                centerPitch = pitch;
                targetBucket = POSE_CENTER;
            }
        } else {
            // Check identity consistency against CENTER (prevents face swap mid-scan!)
            float[] centerEmb = poseEmbeddings[POSE_CENTER];
            if (centerEmb != null && centerEmb.length == emb.length) {
                float sim = cosineFloat(centerEmb, emb);
                if (sim < (usedNeural ? 0.50f : 0.48f)) {
                    statusView.setText("Keep the same face inside the circle");
                    overlayView.setProgressState(radialTicks, nextPendingPose(), false, true, completedPoseCount(), box, tag);
                    return;
                }
            }
            // Classify which angle the head is currently turned toward!
            if (!poseDone[POSE_LEFT] && yaw <= -8.5f) {
                targetBucket = POSE_LEFT;
            } else if (!poseDone[POSE_RIGHT] && yaw >= 8.5f) {
                targetBucket = POSE_RIGHT;
            } else if (!poseDone[POSE_UP] && pitch <= -7.5f) {
                targetBucket = POSE_UP;
            } else if (!poseDone[POSE_DOWN] && pitch >= 7.5f) {
                targetBucket = POSE_DOWN;
            }
            // Also sweep radial tick arcs smoothly around the circle matching actual head vector!
            if (Math.hypot(yaw, pitch) >= 6.0) {
                double ang = Math.atan2(pitch, yaw); // -PI..PI
                int sector = (int) Math.round(((ang + Math.PI) / (2.0 * Math.PI)) * 36.0) % 36;
                radialTicks[sector] = true;
                radialTicks[(sector + 1) % 36] = true;
            }
        }

        if (targetBucket >= 0 && !poseDone[targetBucket]) {
            poseDone[targetBucket] = true;
            poseEmbeddings[targetBucket] = emb;
            poseQualities[targetBucket] = qual;
            poseLiveness[targetBucket] = live;
            if (eyePx > bestEyeDistPx) bestEyeDistPx = eyePx;
            lastAngleCapturedMs = now;
            lightArcForPose(targetBucket);
            overlayView.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
        }

        int doneCnt = completedPoseCount();
        int nextPose = nextPendingPose();
        overlayView.setProgressState(radialTicks, nextPose, true, true, doneCnt, box, tag);
        metricsView.setText(String.format("%s %dms · %d/%d angles · Y%.0f P%.0f · Q:%d",
                engBadge, infMs, doneCnt, POSE_COUNT, yaw, pitch, qual));

        if (doneCnt < POSE_COUNT) {
            statusView.setText(POSE_PROMPTS[nextPose]);
            return;
        }

        // ALL 5 ANGLES CAPTURED — complete hands-free enrollment!
        Arrays.fill(radialTicks, true);
        overlayView.setProgressState(radialTicks, -1, true, true, POSE_COUNT, box, "DONE");
        overlayView.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
        statusView.setText("Face ID Enrolled (All 5 Angles)!");
        completing = true;

        int dimsLen = poseEmbeddings[POSE_CENTER].length;
        float[] avg = new float[dimsLen];
        int qSum = 0, lSum = 0;
        for (int b = 0; b < POSE_COUNT; b++) {
            float[] e = poseEmbeddings[b];
            for (int i = 0; i < dimsLen; i++) avg[i] += e[i];
            qSum += poseQualities[b];
            lSum += poseLiveness[b];
        }
        for (int i = 0; i < dimsLen; i++) avg[i] /= POSE_COUNT;
        final short[] packed = quantizeNormalized(avg);
        final int avgLive = lSum / POSE_COUNT;
        final int avgQual = qSum / POSE_COUNT;

        mainHandler.postDelayed(() ->
                finishWithSuccess(packed, avgLive, avgQual, POSE_COUNT, bestEyeDistPx,
                        centerYaw, centerRoll, centerPitch, infMs, usedNeural, POSE_COUNT),
                420L
        );
    }

    private void lightArcForPose(int bucket) {
        switch (bucket) {
            case POSE_CENTER:
                for (int i = 0; i < 4; i++) radialTicks[i * 9] = true;
                break;
            case POSE_RIGHT:
                for (int i = 31; i <= 35; i++) radialTicks[i] = true;
                for (int i = 0; i <= 4; i++) radialTicks[i] = true;
                break;
            case POSE_DOWN:
                for (int i = 5; i <= 13; i++) radialTicks[i] = true;
                break;
            case POSE_LEFT:
                for (int i = 14; i <= 22; i++) radialTicks[i] = true;
                break;
            case POSE_UP:
                for (int i = 23; i <= 30; i++) radialTicks[i] = true;
                break;
            default:
                break;
        }
    }

    private int completedPoseCount() {
        int c = 0;
        for (boolean d : poseDone) if (d) c++;
        return c;
    }

    private int nextPendingPose() {
        for (int i = 0; i < POSE_COUNT; i++) if (!poseDone[i]) return i;
        return 0;
    }

    private float finiteOrZero(float v) {
        return Float.isFinite(v) ? v : 0f;
    }

    private void finishWithSuccess(
            short[] dims, int liveness, int quality, int samples, int eyePx,
            float yaw, float roll, float pitch, int infMs, boolean usedNeural, int angleCount
    ) {
        if (finished) return;
        finished = true;
        releaseCamera();
        Intent out = new Intent();
        out.putExtra(EXTRA_MODE, captureMode);
        out.putExtra(EXTRA_IS_VERIFY, isVerify);
        out.putExtra(EXTRA_EMP_CODE, empCode);
        out.putExtra(EXTRA_DIMS, dims);
        out.putExtra(EXTRA_LIVENESS_X1000, liveness);
        out.putExtra(EXTRA_QUALITY_X1000, quality);
        out.putExtra(EXTRA_SAMPLES, samples);
        out.putExtra(EXTRA_EYE_DIST_PX, eyePx);
        out.putExtra(EXTRA_YAW_DEG, yaw);
        out.putExtra(EXTRA_ROLL_DEG, roll);
        out.putExtra(EXTRA_PITCH_DEG, pitch);
        out.putExtra(EXTRA_INFERENCE_MS, infMs);
        String detail = angleCount > 0 ? (angleCount + " angles auto") : (samples + " frames auto");
        out.putExtra(EXTRA_SOURCE, usedNeural
                ? "On-Device Camera (MobileFaceNet-192 · " + detail + ")"
                : (usedFaceDetector ? "On-Device Camera (FaceDetector · " + detail + ")" : "On-Device Camera (Optical)"));
        out.putExtra(EXTRA_ERROR, "");
        setResult(RESULT_OK, out);
        finish();
    }

    private void cancelAndFinish(String reason) {
        if (finished) return;
        finished = true;
        releaseCamera();
        Intent out = new Intent();
        out.putExtra(EXTRA_MODE, captureMode);
        out.putExtra(EXTRA_IS_VERIFY, isVerify);
        out.putExtra(EXTRA_EMP_CODE, empCode);
        out.putExtra(EXTRA_ERROR, reason != null ? reason : "Cancelled");
        setResult(RESULT_CANCELED, out);
        finish();
    }

    private Bitmap nv21ToUprightGrayBitmap(
            byte[] nv21, int width, int height, int sensorOrient, boolean mirrorFront, int targetSize
    ) {
        if (width <= 0 || height <= 0 || nv21.length < width * height) return null;
        int minSide = Math.min(width, height);
        int startX = (width - minSide) / 2;
        int startY = (height - minSide) / 2;
        int[] pixels = new int[targetSize * targetSize];
        for (int ty = 0; ty < targetSize; ty++) {
            int sy = startY + (ty * minSide) / targetSize;
            int rowOff = sy * width;
            for (int tx = 0; tx < targetSize; tx++) {
                int sx = startX + (tx * minSide) / targetSize;
                int yVal = nv21[rowOff + sx] & 0xFF;
                pixels[ty * targetSize + tx] = Color.rgb(yVal, yVal, yVal);
            }
        }
        Bitmap raw = Bitmap.createBitmap(pixels, targetSize, targetSize, Bitmap.Config.RGB_565);
        Matrix m = new Matrix();
        if (sensorOrient != 0) m.postRotate(sensorOrient);
        if (mirrorFront) m.postScale(-1f, 1f);
        if (m.isIdentity()) return raw;
        Bitmap rotated = Bitmap.createBitmap(raw, 0, 0, raw.getWidth(), raw.getHeight(), m, true);
        raw.recycle();
        if (rotated.getConfig() != Bitmap.Config.RGB_565) {
            Bitmap rgb565 = rotated.copy(Bitmap.Config.RGB_565, false);
            if (rgb565 != null) {
                rotated.recycle();
                return rgb565;
            }
        }
        return rotated;
    }

    private float[] extractDescriptor64(float[] gray64) {
        double mean = 0.0, sq = 0.0;
        for (float v : gray64) { mean += v; sq += v * v; }
        mean /= 4096.0;
        double std = Math.sqrt(Math.max(1.0, (sq / 4096.0) - mean * mean));
        float[] norm = new float[4096];
        for (int i = 0; i < 4096; i++) norm[i] = (float) ((gray64[i] - mean) / std);

        float[] desc = new float[DIMS_FALLBACK];
        for (int by = 0; by < 4; by++) {
            for (int bx = 0; bx < 4; bx++) {
                int cell = by * 4 + bx;
                float intenSum = 0f, magSum = 0f, gxSum = 0f, gySum = 0f;
                int cnt = 0;
                for (int y = by * 16; y < (by + 1) * 16; y++) {
                    if (y == 0 || y == 63) continue;
                    for (int x = bx * 16; x < (bx + 1) * 16; x++) {
                        if (x == 0 || x == 63) continue;
                        int c = y * 64 + x;
                        float gx = (norm[c - 63] + 2f * norm[c + 1] + norm[c + 65])
                                - (norm[c - 65] + 2f * norm[c - 1] + norm[c + 63]);
                        float gy = (norm[c + 63] + 2f * norm[c + 64] + norm[c + 65])
                                - (norm[c - 65] + 2f * norm[c - 64] + norm[c - 63]);
                        intenSum += norm[c];
                        magSum += (float) Math.sqrt(gx * gx + gy * gy);
                        gxSum += gx;
                        gySum += gy;
                        cnt++;
                    }
                }
                if (cnt > 0) {
                    desc[cell] = intenSum / cnt;
                    desc[16 + cell] = magSum / cnt;
                    desc[32 + cell] = gxSum / cnt;
                    desc[48 + cell] = gySum / cnt;
                }
            }
        }
        return l2Normalize(desc);
    }

    private float[] l2Normalize(float[] v) {
        double sum = 0.0;
        for (float x : v) sum += x * x;
        float inv = sum > 1e-9 ? (float) (1.0 / Math.sqrt(sum)) : 0f;
        float[] out = Arrays.copyOf(v, v.length);
        for (int i = 0; i < out.length; i++) out[i] *= inv;
        return out;
    }

    private float cosineFloat(float[] a, float[] b) {
        int len = Math.min(a.length, b.length);
        double dot = 0.0, na = 0.0, nb = 0.0;
        for (int i = 0; i < len; i++) {
            dot += a[i] * b[i];
            na += a[i] * a[i];
            nb += b[i] * b[i];
        }
        double denom = Math.sqrt(na) * Math.sqrt(nb);
        return denom > 1e-9 ? (float) (dot / denom) : 0f;
    }

    private short[] quantizeNormalized(float[] v) {
        float[] n = l2Normalize(v);
        short[] out = new short[n.length];
        for (int i = 0; i < n.length; i++) {
            int val = Math.round(n[i] * 16000f);
            if (val > 32000) val = 32000;
            if (val < -32000) val = -32000;
            out[i] = (short) (val == 0 ? 1 : val);
        }
        return out;
    }

    /** iOS Face ID–style circular window + 36-tick radial progress ring + REAL/SPOOF box + completion checkmark. */
    private static final class FaceIdRingOverlay extends View {
        private final boolean enrollMode;
        private final Paint scrimPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint tickDonePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint tickIdlePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint tickGuidePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint boxPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint textPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint badgeBgPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint checkPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Path clipPath = new Path();
        private final RectF drawBox = new RectF();

        private boolean[] ticks = new boolean[36];
        private int targetPose = 0;
        private boolean ready = false;
        private boolean liveOk = false;
        private int doneCount = 0;
        private RectF normFaceBox = null;
        private String faceLabel = "";

        FaceIdRingOverlay(Context ctx, boolean enrollMode) {
            super(ctx);
            this.enrollMode = enrollMode;
            scrimPaint.setColor(Color.parseColor("#B5120404"));
            tickDonePaint.setColor(Color.parseColor("#3DBE70"));
            tickDonePaint.setStrokeWidth(9f);
            tickDonePaint.setStrokeCap(Paint.Cap.ROUND);
            tickIdlePaint.setColor(Color.parseColor("#4DFFF0E4"));
            tickIdlePaint.setStrokeWidth(6f);
            tickIdlePaint.setStrokeCap(Paint.Cap.ROUND);
            tickGuidePaint.setColor(Color.parseColor("#FF7852"));
            tickGuidePaint.setStrokeWidth(11f);
            tickGuidePaint.setStrokeCap(Paint.Cap.ROUND);
            boxPaint.setStyle(Paint.Style.STROKE);
            boxPaint.setStrokeWidth(4f);
            textPaint.setColor(Color.WHITE);
            textPaint.setTextSize(32f);
            textPaint.setTypeface(Typeface.DEFAULT_BOLD);
            checkPaint.setColor(Color.parseColor("#3DBE70"));
            checkPaint.setStyle(Paint.Style.STROKE);
            checkPaint.setStrokeWidth(18f);
            checkPaint.setStrokeCap(Paint.Cap.ROUND);
            checkPaint.setStrokeJoin(Paint.Join.ROUND);
        }

        void setProgressState(boolean[] t, int nextPose, boolean ok, boolean isReal, int done, RectF box, String label) {
            this.ticks = t != null ? Arrays.copyOf(t, 36) : new boolean[36];
            this.targetPose = nextPose;
            this.ready = ok;
            this.liveOk = isReal;
            this.doneCount = done;
            this.normFaceBox = box;
            this.faceLabel = label != null ? label : "";
            invalidate();
        }

        @Override
        protected void onDraw(Canvas canvas) {
            super.onDraw(canvas);
            float w = getWidth();
            float h = getHeight();
            float radius = w * 0.36f;
            float cx = w * 0.5f;
            float cy = h * 0.44f;

            // Circular aperture scrim (iOS Face ID style!)
            clipPath.reset();
            clipPath.addRect(0, 0, w, h, Path.Direction.CW);
            clipPath.addCircle(cx, cy, radius, Path.Direction.CCW);
            clipPath.setFillType(Path.FillType.EVEN_ODD);
            canvas.drawPath(clipPath, scrimPaint);

            // 36 radial progress ticks ringing the circle
            float innerR = radius + 22f;
            float outerIdle = radius + 44f;
            float outerDone = radius + 58f;
            long pulse = (System.currentTimeMillis() / 160L) % 2;

            for (int i = 0; i < 36; i++) {
                double rad = Math.toRadians(i * 10.0);
                float cos = (float) Math.cos(rad);
                float sin = (float) Math.sin(rad);
                boolean isDone = ticks[i];
                boolean isGuide = enrollMode && !isDone && isInTargetArc(i, targetPose);
                Paint paint = isDone ? tickDonePaint : (isGuide ? tickGuidePaint : tickIdlePaint);
                float outer = isDone ? outerDone : (isGuide ? outerIdle + (pulse == 0 ? 12f : 4f) : outerIdle);
                canvas.drawLine(cx + cos * innerR, cy + sin * innerR, cx + cos * outer, cy + sin * outer, paint);
            }

            // Live REAL/SPOOF box badge when face locked
            if (normFaceBox != null && doneCount < 5) {
                float side = Math.min(w, h) * 0.78f;
                float offX = (w - side) * 0.5f;
                float offY = cy - side * 0.5f;
                drawBox.set(
                        offX + normFaceBox.left * side,
                        offY + normFaceBox.top * side,
                        offX + normFaceBox.right * side,
                        offY + normFaceBox.bottom * side
                );
                int c = liveOk ? (ready ? Color.parseColor("#3DBE70") : Color.parseColor("#FFCC44")) : Color.parseColor("#E5484D");
                boxPaint.setColor(c);
                canvas.drawRoundRect(drawBox, 20f, 20f, boxPaint);
                if (!faceLabel.isEmpty()) {
                    float tw = textPaint.measureText(faceLabel);
                    float bx = cx - (tw + 28f) * 0.5f;
                    float by = cy - radius - 118f;
                    badgeBgPaint.setColor(c);
                    canvas.drawRoundRect(bx, by, bx + tw + 28f, by + 44f, 12f, 12f, badgeBgPaint);
                    canvas.drawText(faceLabel, bx + 14f, by + 31f, textPaint);
                }
            }

            // Checkmark badge on completion
            if (doneCount >= 5) {
                canvas.drawCircle(cx, cy, radius * 0.42f, new Paint(Paint.ANTI_ALIAS_FLAG) {{
                    setColor(Color.parseColor("#CC120404"));
                }});
                Path ck = new Path();
                ck.moveTo(cx - radius * 0.16f, cy + radius * 0.01f);
                ck.lineTo(cx - radius * 0.04f, cy + radius * 0.14f);
                ck.lineTo(cx + radius * 0.18f, cy - radius * 0.12f);
                canvas.drawPath(ck, checkPaint);
            }
        }

        private boolean isInTargetArc(int tick, int pose) {
            switch (pose) {
                case POSE_CENTER: return tick % 9 == 0;
                case POSE_RIGHT: return tick >= 31 || tick <= 4;
                case POSE_DOWN: return tick >= 5 && tick <= 13;
                case POSE_LEFT: return tick >= 14 && tick <= 22;
                case POSE_UP: return tick >= 23 && tick <= 30;
                default: return false;
            }
        }
    }
}
