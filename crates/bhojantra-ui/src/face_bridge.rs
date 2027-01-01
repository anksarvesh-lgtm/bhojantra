//! Platform bridge for launching real native camera Face ID enrollment, 1:N
//! identification, and 1:1 verification (`FaceCaptureActivity.java` on Android),
//! honoring camera lens, liveness gate, liveness threshold, and head-pose limits.

use bhojantra_core::face_vault::{FaceCaptureEvent, FaceRecognitionConfig};
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone)]
pub struct FaceCaptureRequest {
    pub mode: String, // "enroll" | "identify" | "verify"
    pub emp_code: String,
    pub camera_lens: String, // "front" | "back"
    pub check_liveness: bool,
    pub liveness_threshold_x1000: i32,
    pub max_pose_deg: f32,
}

impl FaceCaptureRequest {
    pub fn from_cfg(mode: &str, emp_code: &str, cfg: &FaceRecognitionConfig) -> Self {
        Self {
            mode: mode.to_owned(),
            emp_code: emp_code.to_owned(),
            camera_lens: cfg.camera_lens.clone(),
            check_liveness: cfg.check_liveness,
            liveness_threshold_x1000: cfg.liveness_threshold_x1000.clamp(0, 1000) as i32,
            max_pose_deg: cfg.max_pose_deg.clamp(10.0, 60.0),
        }
    }
}

type LauncherFn = fn(req: &FaceCaptureRequest) -> Result<(), String>;

static LAUNCHER: OnceLock<LauncherFn> = OnceLock::new();
static EVENT_QUEUE: OnceLock<Mutex<VecDeque<FaceCaptureEvent>>> = OnceLock::new();
static WAKE_CTX: OnceLock<Mutex<Option<egui::Context>>> = OnceLock::new();

pub fn register_face_capture_launcher(f: LauncherFn) {
    let _ = LAUNCHER.set(f);
}

pub fn is_live_camera_supported() -> bool {
    LAUNCHER.get().is_some()
}

pub fn remember_ui_ctx(ctx: &egui::Context) {
    let cell = WAKE_CTX.get_or_init(|| Mutex::new(None));
    let mut g = cell.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        *g = Some(ctx.clone());
    }
}

pub fn launch_live_face_capture(req: &FaceCaptureRequest) -> Result<(), String> {
    let Some(launcher) = LAUNCHER.get() else {
        return Err(
            "Live camera capture is available on the Android Attendance/Staff apps. Use 'Stage Demo Seed (Dev)' on desktop."
                .to_owned(),
        );
    };
    launcher(req)
}

/// Called from Android JNI (`nativeOnFaceCaptured`) after `FaceCaptureActivity` returns.
pub fn submit_face_capture_event(event: FaceCaptureEvent) {
    let q = EVENT_QUEUE.get_or_init(|| Mutex::new(VecDeque::new()));
    q.lock().unwrap_or_else(|e| e.into_inner()).push_back(event);
    if let Some(cell) = WAKE_CTX.get() {
        if let Some(ctx) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            ctx.request_repaint();
        }
    }
}

pub fn poll_face_capture_event() -> Option<FaceCaptureEvent> {
    let q = EVENT_QUEUE.get()?;
    q.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
}
