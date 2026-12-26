//! Calls into Java (CompositorActivity's static helpers) and the JNI handles they need

use super::*;

pub(crate) fn cache_activity_class(env: &JNIEnv, class: &JClass) {
    let _ = ACTIVITY_JVM.get_or_try_init(|| env.get_java_vm());
    let _ = ACTIVITY_CLASS.get_or_try_init(|| env.new_global_ref(class));
}

/// Cache the JVM and CompositorActivity's class from the NativeActivity handles
pub fn init_activity_jni(vm: *mut std::ffi::c_void, activity: *mut std::ffi::c_void) {
    // SAFETY: android-activity's own JavaVM / activity pointers, valid for the process
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(vm as *mut jni::sys::JavaVM) }) else { return };
    let Ok(env) = vm.attach_current_thread_permanently() else { return };
    // SAFETY: the activity object stays alive for the process (a local wrapper, not owned)
    let activity = unsafe { jni::objects::JObject::from_raw(activity as jni::sys::jobject) };
    if let Ok(class) = env.get_object_class(&activity) {
        cache_activity_class(&env, &class);
        log::info!("JNI: CompositorActivity class cached at start");
    }
}

pub(crate) fn call_activity_static_void(method: &str) -> Result<(), String> {
    let jvm = ACTIVITY_JVM
        .get()
        .ok_or_else(|| "CompositorActivity JVM not initialized".to_owned())?;
    let cls = ACTIVITY_CLASS
        .get()
        .ok_or_else(|| "CompositorActivity class not cached".to_owned())?;
    let mut env = jvm
        .attach_current_thread()
        .map_err(|e| format!("JNI attach failed: {e}"))?;
    let class = <&JClass>::from(cls.as_obj());
    env.call_static_method(class, method, "()V", &[])
        .map_err(|e| format!("JNI call {method} failed: {e}"))?;
    Ok(())
}

pub(crate) fn call_activity_static_bool(method: &str, arg: bool) -> Result<(), String> {
    let jvm = ACTIVITY_JVM
        .get()
        .ok_or_else(|| "CompositorActivity JVM not initialized".to_owned())?;
    let cls = ACTIVITY_CLASS
        .get()
        .ok_or_else(|| "CompositorActivity class not cached".to_owned())?;
    let mut env = jvm
        .attach_current_thread()
        .map_err(|e| format!("JNI attach failed: {e}"))?;
    let class = <&JClass>::from(cls.as_obj());
    env.call_static_method(class, method, "(Z)V", &[JValue::Bool(if arg { 1 } else { 0 })])
        .map_err(|e| format!("JNI call {method} failed: {e}"))?;
    Ok(())
}

/// Call a static `void m(String)` method on CompositorActivity
pub(crate) fn call_activity_static_str(method: &str, arg: &str) -> Result<(), String> {
    let jvm = ACTIVITY_JVM
        .get()
        .ok_or_else(|| "CompositorActivity JVM not initialized".to_owned())?;
    let cls = ACTIVITY_CLASS
        .get()
        .ok_or_else(|| "CompositorActivity class not cached".to_owned())?;
    let mut env = jvm
        .attach_current_thread()
        .map_err(|e| format!("JNI attach failed: {e}"))?;
    let class = <&JClass>::from(cls.as_obj());
    let jarg = env.new_string(arg).map_err(|e| format!("JNI string: {e}"))?;
    env.call_static_method(class, method, "(Ljava/lang/String;)V", &[JValue::Object(&jarg)])
        .map_err(|e| format!("JNI call {method} failed: {e}"))?;
    Ok(())
}

/// Call a no-arg static `String` method on CompositorActivity
pub(crate) fn call_activity_static_string(method: &str) -> Result<String, String> {
    let jvm = ACTIVITY_JVM
        .get()
        .ok_or_else(|| "CompositorActivity JVM not initialized".to_owned())?;
    let cls = ACTIVITY_CLASS
        .get()
        .ok_or_else(|| "CompositorActivity class not cached".to_owned())?;
    let mut env = jvm
        .attach_current_thread()
        .map_err(|e| format!("JNI attach failed: {e}"))?;
    let class = <&JClass>::from(cls.as_obj());
    let obj = env
        .call_static_method(class, method, "()Ljava/lang/String;", &[])
        .and_then(|v| v.l())
        .map_err(|e| format!("JNI call {method} failed: {e}"))?;
    let jstr = jni::objects::JString::from(obj);
    let s: String = env
        .get_string(&jstr)
        .map_err(|e| format!("JNI string: {e}"))?
        .into();
    Ok(s)
}

pub(crate) fn call_activity_static_int(method: &str, arg: i32) -> Result<(), String> {
    let jvm = ACTIVITY_JVM
        .get()
        .ok_or_else(|| "CompositorActivity JVM not initialized".to_owned())?;
    let cls = ACTIVITY_CLASS
        .get()
        .ok_or_else(|| "CompositorActivity class not cached".to_owned())?;
    let mut env = jvm
        .attach_current_thread()
        .map_err(|e| format!("JNI attach failed: {e}"))?;
    let class = <&JClass>::from(cls.as_obj());
    env.call_static_method(class, method, "(I)V", &[JValue::Int(arg)])
        .map_err(|e| format!("JNI call {method} failed: {e}"))?;
    Ok(())
}

/// Call a static CompositorActivity method with JNI signature `sig`, returning its JValue
pub(crate) fn call_activity_static_ret(method: &str, sig: &str, args: &[JValue]) -> Result<jni::objects::JValueOwned<'static>, String> {
    let jvm = ACTIVITY_JVM
        .get()
        .ok_or_else(|| "CompositorActivity JVM not initialized".to_owned())?;
    let cls = ACTIVITY_CLASS
        .get()
        .ok_or_else(|| "CompositorActivity class not cached".to_owned())?;
    let mut env = jvm
        .attach_current_thread()
        .map_err(|e| format!("JNI attach failed: {e}"))?;
    let class = <&JClass>::from(cls.as_obj());
    let v = env
        .call_static_method(class, method, sig, args)
        .map_err(|e| format!("JNI call {method} failed: {e}"))?;
    // primitives only: safe to detach from the local frame
    Ok(match v {
        jni::objects::JValueGen::Int(i) => jni::objects::JValueGen::Int(i),
        jni::objects::JValueGen::Bool(b) => jni::objects::JValueGen::Bool(b),
        _ => jni::objects::JValueGen::Void,
    })
}

/// CompositorActivity static `String f(int, String[, String])`: Ok when it returns ""
pub(crate) fn jni_static_int_str_str(method: &str, n: i32, a: &str, b: Option<&str>) -> Result<(), String> {
    let jvm = ACTIVITY_JVM.get().ok_or("no JVM")?;
    let cls = ACTIVITY_CLASS.get().ok_or("no class")?;
    let mut env = jvm.attach_current_thread().map_err(|e| e.to_string())?;
    let class = <&JClass>::from(cls.as_obj());
    let ja = env.new_string(a).map_err(|e| e.to_string())?;
    let obj = match b {
        Some(b) => {
            let jb = env.new_string(b).map_err(|e| e.to_string())?;
            env.call_static_method(
                class,
                method,
                "(ILjava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Int(n), JValue::Object(&ja), JValue::Object(&jb)],
            )
        }
        None => env.call_static_method(
            class,
            method,
            "(ILjava/lang/String;)Ljava/lang/String;",
            &[JValue::Int(n), JValue::Object(&ja)],
        ),
    }
    .and_then(|v| v.l())
    .map_err(|e| e.to_string())?;
    let err: String = env.get_string(&jni::objects::JString::from(obj)).map_err(|e| e.to_string())?.into();
    if err.is_empty() { Ok(()) } else { Err(err) }
}

/// User-visible name of an Android package (the package itself if unknown)
pub fn app_label(pkg: &str) -> String {
    (|| -> Result<String, String> {
        let jvm = ACTIVITY_JVM.get().ok_or("no JVM")?;
        let cls = ACTIVITY_CLASS.get().ok_or("no class")?;
        let mut env = jvm.attach_current_thread().map_err(|e| e.to_string())?;
        let class = <&JClass>::from(cls.as_obj());
        let jarg = env.new_string(pkg).map_err(|e| e.to_string())?;
        let obj = env
            .call_static_method(class, "appLabel", "(Ljava/lang/String;)Ljava/lang/String;", &[JValue::Object(&jarg)])
            .and_then(|v| v.l())
            .map_err(|e| e.to_string())?;
        let s: String = env.get_string(&jni::objects::JString::from(obj)).map_err(|e| e.to_string())?.into();
        Ok(s)
    })()
    .unwrap_or_else(|_| pkg.to_owned())
}

/// Desktop mode on / off on the Android side (screen kept on and dimmed); on: the panel's
/// "Desktop mode" card as RGBA pixels (`pw`×`ph`), for a `mw`×`mh` monitor
pub fn desktop_mode_card(on: bool, pw: i32, ph: i32, mw: i32, mh: i32) -> Option<Vec<u8>> {
    let jvm = ACTIVITY_JVM.get()?;
    let cls = ACTIVITY_CLASS.get()?;
    let mut env = jvm.attach_current_thread().ok()?;
    let class = <&JClass>::from(cls.as_obj());
    let r = env.call_static_method(
        class,
        "desktopMode",
        "(ZIIII)[B",
        &[JValue::Bool(on as u8), JValue::Int(pw), JValue::Int(ph), JValue::Int(mw), JValue::Int(mh)],
    );
    let obj = match r.and_then(|v| v.l()) {
        Ok(o) => o,
        Err(e) => {
            let _ = env.exception_clear();
            log::warn!("desktopMode: {e}");
            return None;
        }
    };
    if obj.is_null() {
        return None;
    }
    let arr = jni::objects::JByteArray::from(obj);
    let px = env.convert_byte_array(&arr).ok()?;
    (px.len() == (pw as usize) * (ph as usize) * 4).then_some(px)
}

/// A USB device of `vendor` is attached (Android's UsbManager: sysfs is closed to apps)
pub fn usb_vendor_present(vendor: i32) -> bool {
    match call_activity_static_ret("usbVendorPresent", "(I)Z", &[JValue::Int(vendor)]) {
        Ok(jni::objects::JValueGen::Bool(b)) => b != 0,
        Ok(_) => false,
        Err(e) => {
            log::debug!("usbVendorPresent: {e}");
            false
        }
    }
}

/// Our APK's path (the Android-app helper runs from it)
pub fn apk_path() -> Option<String> {
    call_activity_static_string("apkPath").ok().filter(|p| !p.is_empty())
}

/// Generation of Android app surface `slot`'s SurfaceTexture (0 = none)
pub fn vd_generation(slot: u32) -> i32 {
    call_activity_static_ret("vdGeneration", "(I)I", &[JValue::Int(slot as i32)]).ok().and_then(|v| v.i().ok()).unwrap_or(0)
}

/// Attach surface `slot`'s SurfaceTexture to GL texture `tex` (render thread, context current)
pub fn vd_attach(slot: u32, tex: u32) -> bool {
    call_activity_static_ret("vdAttach", "(II)Z", &[JValue::Int(slot as i32), JValue::Int(tex as i32)])
        .ok()
        .and_then(|v| v.z().ok())
        .unwrap_or(false)
}

/// Latch surface `slot`'s newest frame (render thread); true if it changed
pub fn vd_update(slot: u32) -> bool {
    call_activity_static_ret("vdUpdate", "(I)Z", &[JValue::Int(slot as i32)]).ok().and_then(|v| v.z().ok()).unwrap_or(false)
}

/// Our window takes focus on touch (false while an Android app is on screen, see Java)
pub fn set_window_focusable(focusable: bool) {
    let _ = call_activity_static_bool("setWindowFocusable", focusable);
}

/// Surface `slot`'s frames at a new size (its display is being resized)
pub fn vd_resize(slot: u32, w: i32, h: i32) {
    let _ = call_activity_static_ret("vdResize", "(III)V", &[JValue::Int(slot as i32), JValue::Int(w), JValue::Int(h)]);
}

/// Free surface `slot`'s SurfaceTexture (render thread, after its GL texture was deleted)
pub fn vd_release(slot: u32) {
    let _ = call_activity_static_ret("vdRelease", "(I)V", &[JValue::Int(slot as i32)]);
}

/// Phone services (EnzServices.svc): JSON request in, JSON reply out
pub(crate) fn service_request(request: &str) -> Result<String, String> {
    let jvm = ACTIVITY_JVM.get().ok_or_else(|| "CompositorActivity JVM not initialized".to_owned())?;
    let cls = ACTIVITY_CLASS.get().ok_or_else(|| "CompositorActivity class not cached".to_owned())?;
    let mut env = jvm.attach_current_thread().map_err(|e| format!("JNI attach failed: {e}"))?;
    let class = <&JClass>::from(cls.as_obj());
    let jarg = env.new_string(request).map_err(|e| format!("JNI string: {e}"))?;
    let obj = env
        .call_static_method(class, "serviceRequest", "(Ljava/lang/String;)Ljava/lang/String;", &[JValue::Object(&jarg)])
        .and_then(|v| v.l())
        .map_err(|e| format!("JNI call serviceRequest failed: {e}"))?;
    let jstr = jni::objects::JString::from(obj);
    let s: String = env.get_string(&jstr).map_err(|e| format!("JNI string: {e}"))?.into();
    Ok(s)
}

/// The battery from Android's battery service (CompositorActivity.batteryState)
pub(crate) fn android_battery() -> Option<i32> {
    call_activity_static_ret("batteryState", "()I", &[]).ok()?.i().ok()
}
