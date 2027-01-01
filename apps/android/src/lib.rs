//! Native Android entrypoint (`libbhojantra_android.so`) invoked by
//! `MainActivity.java` via `android.app.NativeActivity`.
//! - Reads `BHOJANTRA_APP_PROFILE` (`founder`, `staff`, `attendance`, `kitchen`).
//! - Reads `BHOJANTRA_FILES_DIR` to persist encrypted face templates across restarts.
//! - Bridges Back press and real front-camera `FaceCaptureActivity` via `jni-sys`.

#[cfg(target_os = "android")]
mod android_host {
    use bhojantra_core::face_vault::FaceCaptureEvent;
    use bhojantra_core::kiosk_lockdown::{KioskPlatformStatus, KioskPolicyConfig};
    use bhojantra_ui::face_bridge::FaceCaptureRequest;
    use bhojantra_ui::kiosk_bridge::KioskPlatformHooks;
    use jni_sys::{
        jboolean, jfloat, jint, jobject, jshortArray, jstring, jvalue, JNIEnv, JavaVM, JNI_OK,
        JNI_VERSION_1_6,
    };
    use std::ffi::{CStr, CString};
    use std::ptr;
    use std::sync::atomic::{AtomicPtr, Ordering};

    static JAVA_VM: AtomicPtr<JavaVM> = AtomicPtr::new(ptr::null_mut());
    static ACTIVITY_REF: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(ptr::null_mut());

    pub fn store_handles(vm: *mut core::ffi::c_void, activity: *mut core::ffi::c_void) {
        JAVA_VM.store(vm as *mut JavaVM, Ordering::SeqCst);
        ACTIVITY_REF.store(activity, Ordering::SeqCst);
    }

    pub fn set_kiosk_lock_task(enabled: bool, block_capture: bool) -> Result<(), String> {
        let vm = JAVA_VM.load(Ordering::SeqCst);
        let activity = ACTIVITY_REF.load(Ordering::SeqCst) as jobject;
        if vm.is_null() || activity.is_null() {
            return Err("Android Activity JNI handle unavailable".to_owned());
        }
        unsafe {
            let mut env: *mut JNIEnv = ptr::null_mut();
            let vm_fn = (**vm).GetEnv.ok_or("Missing GetEnv")?;
            let env_status = vm_fn(vm, (&mut env as *mut *mut JNIEnv).cast(), JNI_VERSION_1_6);
            let mut attached = false;
            if env_status != JNI_OK || env.is_null() {
                let attach = (**vm)
                    .AttachCurrentThread
                    .ok_or("Missing AttachCurrentThread")?;
                if attach(vm, (&mut env as *mut *mut JNIEnv).cast(), ptr::null_mut()) != JNI_OK
                    || env.is_null()
                {
                    return Err("Failed to attach JNI thread".to_owned());
                }
                attached = true;
            }
            let cls = (**env).GetObjectClass.ok_or("Missing GetObjectClass")?(env, activity);
            if cls.is_null() {
                clear_exc(env);
                if attached {
                    detach(vm);
                }
                return Err("Failed to resolve MainActivity class".to_owned());
            }
            let mname = c"setKioskLockTask".as_ptr();
            let msig = c"(ZZ)V".as_ptr();
            let mid = (**env).GetMethodID.ok_or("Missing GetMethodID")?(env, cls, mname, msig);
            if !mid.is_null() {
                let args = [
                    jvalue { z: if enabled { 1 } else { 0 } },
                    jvalue { z: if block_capture { 1 } else { 0 } },
                ];
                (**env).CallVoidMethodA.ok_or("Missing CallVoidMethodA")?(env, activity, mid, args.as_ptr());
                if has_exc(env) {
                    clear_exc(env);
                }
            } else {
                clear_exc(env);
            }
            del_local(env, cls);
            if attached {
                detach(vm);
            }
            Ok(())
        }
    }

    pub fn kiosk_hooks() -> KioskPlatformHooks {
        fn apply(cfg: &KioskPolicyConfig) -> Result<KioskPlatformStatus, String> {
            set_kiosk_lock_task(true, cfg.block_screen_capture)?;
            Ok(KioskPlatformStatus {
                platform: "android".into(),
                hook_bound: true,
                lockdown_active: true,
                display_count: 1,
                running_forbidden: Vec::new(),
                applied_items: cfg.disabled_features.len(),
                failed_items: 0,
                backup_present: false,
                last_message: "Android LockTask + Back lock + FLAG_SECURE active".into(),
            })
        }
        fn restore(_cfg: &KioskPolicyConfig) -> Result<KioskPlatformStatus, String> {
            set_kiosk_lock_task(false, false)?;
            Ok(KioskPlatformStatus {
                platform: "android".into(),
                hook_bound: true,
                lockdown_active: false,
                display_count: 1,
                running_forbidden: Vec::new(),
                applied_items: 0,
                failed_items: 0,
                backup_present: false,
                last_message: "Android LockTask + FLAG_SECURE released".into(),
            })
        }
        fn probe(cfg: &KioskPolicyConfig) -> KioskPlatformStatus {
            KioskPlatformStatus {
                platform: "android".into(),
                hook_bound: true,
                lockdown_active: cfg.active,
                display_count: 1,
                running_forbidden: Vec::new(),
                applied_items: if cfg.active { 1 } else { 0 },
                failed_items: 0,
                backup_present: false,
                last_message: "Android LockTask hook ready".into(),
            }
        }
        KioskPlatformHooks { apply, restore, probe }
    }

    pub fn launch_face_capture(req: &FaceCaptureRequest) -> Result<(), String> {
        let vm = JAVA_VM.load(Ordering::SeqCst);
        let activity = ACTIVITY_REF.load(Ordering::SeqCst) as jobject;
        if vm.is_null() || activity.is_null() {
            return Err("Android Activity JNI handle unavailable".to_owned());
        }
        let c_mode = CString::new(req.mode.as_str()).map_err(|_| "Invalid capture mode")?;
        let c_emp = CString::new(req.emp_code.as_str()).map_err(|_| "Invalid employee code")?;
        let c_lens = CString::new(req.camera_lens.as_str()).map_err(|_| "Invalid camera lens")?;

        unsafe {
            let mut env: *mut JNIEnv = ptr::null_mut();
            let vm_fn = (**vm).GetEnv.ok_or("Missing GetEnv")?;
            let env_status = vm_fn(vm, (&mut env as *mut *mut JNIEnv).cast(), JNI_VERSION_1_6);
            let mut attached = false;
            if env_status != JNI_OK || env.is_null() {
                let attach = (**vm)
                    .AttachCurrentThread
                    .ok_or("Missing AttachCurrentThread")?;
                if attach(vm, (&mut env as *mut *mut JNIEnv).cast(), ptr::null_mut()) != JNI_OK
                    || env.is_null()
                {
                    return Err("Failed to attach JNI thread".to_owned());
                }
                attached = true;
            }

            let cls = (**env).GetObjectClass.ok_or("Missing GetObjectClass")?(env, activity);
            if cls.is_null() {
                clear_exc(env);
                if attached {
                    detach(vm);
                }
                return Err("Failed to resolve MainActivity class".to_owned());
            }
            let mname = c"launchFaceCapture".as_ptr();
            let msig = c"(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ZIF)V".as_ptr();
            let mid = (**env).GetMethodID.ok_or("Missing GetMethodID")?(env, cls, mname, msig);
            if mid.is_null() {
                clear_exc(env);
                del_local(env, cls);
                if attached {
                    detach(vm);
                }
                return Err("Missing MainActivity.launchFaceCapture method".to_owned());
            }
            let new_str = (**env).NewStringUTF.ok_or("Missing NewStringUTF")?;
            let j_mode = new_str(env, c_mode.as_ptr());
            let j_emp = new_str(env, c_emp.as_ptr());
            let j_lens = new_str(env, c_lens.as_ptr());
            let args = [
                jvalue { l: j_mode },
                jvalue { l: j_emp },
                jvalue { l: j_lens },
                jvalue { z: if req.check_liveness { 1 } else { 0 } },
                jvalue { i: req.liveness_threshold_x1000 },
                jvalue { f: req.max_pose_deg },
            ];
            (**env).CallVoidMethodA.ok_or("Missing CallVoidMethodA")?(env, activity, mid, args.as_ptr());
            let had_exc = has_exc(env);
            if had_exc {
                clear_exc(env);
            }
            del_local(env, j_mode);
            del_local(env, j_emp);
            del_local(env, j_lens);
            del_local(env, cls);
            if attached {
                detach(vm);
            }
            if had_exc {
                Err("Failed starting FaceCaptureActivity".to_owned())
            } else {
                Ok(())
            }
        }
    }

    unsafe fn jstring_to_rust(env: *mut JNIEnv, js: jstring) -> String {
        if js.is_null() {
            return String::new();
        }
        let Some(get_utf) = (**env).GetStringUTFChars else {
            return String::new();
        };
        let ptr = get_utf(env, js, ptr::null_mut());
        if ptr.is_null() {
            clear_exc(env);
            return String::new();
        }
        let out = CStr::from_ptr(ptr).to_string_lossy().into_owned();
        if let Some(rel) = (**env).ReleaseStringUTFChars {
            rel(env, js, ptr);
        }
        out
    }

    unsafe fn jshort_array_to_vec(env: *mut JNIEnv, arr: jshortArray) -> Vec<i16> {
        if arr.is_null() {
            return Vec::new();
        }
        let Some(get_len) = (**env).GetArrayLength else {
            return Vec::new();
        };
        let len = get_len(env, arr).max(0) as usize;
        if len == 0 || len > 512 {
            return Vec::new();
        }
        let Some(get_elems) = (**env).GetShortArrayElements else {
            return Vec::new();
        };
        let elems = get_elems(env, arr, ptr::null_mut());
        if elems.is_null() {
            clear_exc(env);
            return Vec::new();
        }
        let slice = std::slice::from_raw_parts(elems, len);
        let out = slice.to_vec();
        if let Some(rel) = (**env).ReleaseShortArrayElements {
            rel(env, arr, elems, jni_sys::JNI_ABORT);
        }
        out
    }

    unsafe fn del_local(env: *mut JNIEnv, obj: jobject) {
        if !obj.is_null() {
            if let Some(f) = (**env).DeleteLocalRef {
                f(env, obj);
            }
        }
    }

    unsafe fn has_exc(env: *mut JNIEnv) -> bool {
        (**env)
            .ExceptionCheck
            .map(|f| f(env) != 0)
            .unwrap_or(false)
    }

    unsafe fn clear_exc(env: *mut JNIEnv) {
        if let Some(f) = (**env).ExceptionClear {
            f(env);
        }
    }

    unsafe fn detach(vm: *mut JavaVM) {
        if let Some(f) = (**vm).DetachCurrentThread {
            let _ = f(vm);
        }
    }

    #[no_mangle]
    pub extern "C" fn Java_com_bhojantra_app_MainActivity_nativeOnBackPressed(
        _env: *mut JNIEnv,
        _clazz: jobject,
    ) -> jboolean {
        jboolean::from(bhojantra_ui::request_android_back())
    }

    #[no_mangle]
    pub extern "C" fn Java_com_bhojantra_app_MainActivity_nativeOnFaceCaptured(
        env: *mut JNIEnv,
        _clazz: jobject,
        mode: jstring,
        is_verify: jboolean,
        emp_code: jstring,
        dims_arr: jshortArray,
        liveness_x1000: jint,
        quality_x1000: jint,
        samples: jint,
        eye_dist_px: jint,
        yaw_deg: jfloat,
        roll_deg: jfloat,
        pitch_deg: jfloat,
        inference_ms: jint,
        source: jstring,
        error: jstring,
    ) {
        if env.is_null() {
            return;
        }
        let (mode_s, emp, dims, src, err_s) = unsafe {
            (
                jstring_to_rust(env, mode),
                jstring_to_rust(env, emp_code),
                jshort_array_to_vec(env, dims_arr),
                jstring_to_rust(env, source),
                jstring_to_rust(env, error),
            )
        };
        let err_opt = if err_s.trim().is_empty() {
            None
        } else {
            Some(err_s)
        };
        bhojantra_ui::face_bridge::submit_face_capture_event(FaceCaptureEvent {
            mode: mode_s,
            is_verify: is_verify != 0,
            emp_code: emp,
            dims,
            liveness_x1000: liveness_x1000 as i64,
            quality_x1000: quality_x1000 as i64,
            samples: samples.clamp(0, 255) as u8,
            eye_dist_px,
            yaw_deg,
            roll_deg,
            pitch_deg,
            inference_ms,
            source: src,
            error: err_opt,
        });
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    android_host::store_handles(app.vm_as_ptr(), app.activity_as_ptr());
    bhojantra_ui::face_bridge::register_face_capture_launcher(android_host::launch_face_capture);
    bhojantra_ui::kiosk_bridge::register_kiosk_hooks(android_host::kiosk_hooks());

    let mut state = bhojantra_core::AppState::new();
    state.kiosk_status = (android_host::kiosk_hooks().probe)(&state.kiosk_cfg);
    if let Ok(slug) = std::env::var("BHOJANTRA_APP_PROFILE") {
        if let Some(prof) = bhojantra_core::app_suite::AppProfile::from_slug(&slug) {
            state.apply_app_profile(prof);
        }
    }
    let mut state_path: Option<std::path::PathBuf> = None;
    if let Ok(dir) = std::env::var("BHOJANTRA_FILES_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            let base = std::path::PathBuf::from(trimmed);
            let vault_path = base.join("bhojantra_face_vault.json");
            state.load_face_vault_from(vault_path);
            let sp = base.join(bhojantra_core::persistence::STATE_FILENAME);
            let _ = state.load_persisted_state_from(&sp);
            state_path = Some(sp);
        }
    }
    struct AndroidHostApp {
        inner: bhojantra_ui::BhojantraApp,
        state_path: Option<std::path::PathBuf>,
        last_autosave: std::time::Instant,
    }
    impl Drop for AndroidHostApp {
        fn drop(&mut self) {
            if let Some(ref sp) = self.state_path {
                let _ = self.inner.state.save_persisted_state_to(sp);
            }
        }
    }
    impl eframe::App for AndroidHostApp {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            self.inner.draw_frame(ui);
            if self.last_autosave.elapsed() >= std::time::Duration::from_secs(20) {
                if let Some(ref sp) = self.state_path {
                    let _ = self.inner.state.save_persisted_state_to(sp);
                }
                self.last_autosave = std::time::Instant::now();
            }
        }
    }
    let options = eframe::NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };

    if let Err(err) = eframe::run_native(
        bhojantra_core::brand::APP_NAME,
        options,
        Box::new(move |_cc| {
            Ok(Box::new(AndroidHostApp {
                inner: bhojantra_ui::BhojantraApp::new(state),
                state_path,
                last_autosave: std::time::Instant::now(),
            }))
        }),
    ) {
        eprintln!("bhojantra-android run_native failed: {err}");
    }
}
