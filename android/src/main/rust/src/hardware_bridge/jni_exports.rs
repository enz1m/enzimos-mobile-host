//! Java → Rust: the native methods CompositorActivity and its monitors call

use super::*;

/// JNI push from AndroidSettingsMonitor: volumes, ringer, DND, mobile data, screen timeout
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_AndroidSettingsMonitor_onAndroidSettings(
    mut env: JNIEnv,
    _class: JClass,
    json: jni::objects::JString,
) {
    let Ok(text) = env.get_string(&json).map(String::from) else {
        return;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    LIVE_SETTINGS.store(true, Ordering::Relaxed);
    let (Some(state), Some(clients)) = (BRIDGE_STATE.get(), BRIDGE_CLIENTS.get()) else {
        return;
    };
    if let Ok(mut st) = state.lock() {
        let before = st.clone();
        let int = |k: &str, d: i32| v[k].as_i64().map(|x| x as i32).unwrap_or(d);
        st.media_volume = int("media_volume", st.media_volume);
        st.ring_volume = int("ring_volume", st.ring_volume);
        st.alarm_volume = int("alarm_volume", st.alarm_volume);
        st.notification_volume = int("notification_volume", st.notification_volume);
        st.call_volume = int("call_volume", st.call_volume);
        st.screen_timeout_sec = int("screen_timeout_sec", st.screen_timeout_sec);
        if let Some(r) = v["ringer_mode"].as_str() {
            st.ringer_mode = r.to_owned();
        }
        if let Some(b) = v["dnd_enabled"].as_bool() {
            st.dnd_enabled = b;
        }
        if let Some(b) = v["mobile_data_enabled"].as_bool() {
            st.mobile_data_enabled = b;
        }
        if let Some(b) = v["night_light"].as_bool() {
            st.night_light = b;
        }
        st.night_light_temp = int("night_light_temp", st.night_light_temp);
        st.night_light_min = int("night_light_min", st.night_light_min);
        st.night_light_max = int("night_light_max", st.night_light_max);
        if let Some(b) = v["android_dark"].as_bool() {
            st.android_dark = b;
        }
        if *st != before {
            broadcast_state(&st, clients);
        }
    }
}

/// Java → shell signals (EnzSms): a text arrived / was sent ("sms_received"), another app asked
/// to text someone ("open_messages:<number>"), to dial ("open_phone:<number>") or to open
/// something (EnzOpen: "open_uri:", "open_file:", "open_clock:"). Only these pass.
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onShellGesture(
    mut env: JNIEnv,
    _class: JClass,
    gesture: jni::objects::JString,
) {
    let Ok(g) = env.get_string(&gesture).map(String::from) else { return };
    let ok = g == "sms_received"
        // Clock: the alarm list changed (status-bar alarm icon); an alarm rings / stopped (its id)
        || g == "alarms_changed"
        || g.strip_prefix("alarm_ring:").or_else(|| g.strip_prefix("alarm_stop:"))
            .map(|n| !n.is_empty() && n.len() <= 9 && n.chars().all(|c| c.is_ascii_digit()))
            .unwrap_or(false)
        || g.strip_prefix("open_messages:").or_else(|| g.strip_prefix("open_phone:"))
            .map(|n| n.len() <= 32 && n.chars().all(|c| c.is_ascii_digit() || matches!(c, '+' | '*' | '#')))
            .unwrap_or(false)
        // EnzOpen: what another Android app opened (a web or mail link, a file), the Clock's alarms
        // or timer (the shell checks links and paths again before opening anything)
        || g.strip_prefix("open_clock:").is_some_and(|t| matches!(t, "alarms" | "timer"))
        // EnzAppCalls: an answered app call's own screen ("component notification-key why", why
        // "answer" when the call is answered only there, else "show")
        || g.strip_prefix("open_app_call:").is_some_and(|r| {
            let parts: Vec<&str> = r.split(' ').collect();
            r.len() <= 600
                && !r.chars().any(char::is_control)
                && parts.len() == 3
                && matches!(parts[2], "answer" | "show")
        })
        || g.strip_prefix("open_uri:").is_some_and(|u| {
            let l = u.to_ascii_lowercase();
            u.len() <= 8192
                && !u.chars().any(char::is_control)
                && ["http://", "https://", "mailto:"].iter().any(|s| l.starts_with(s))
        })
        || g.strip_prefix("open_file:").is_some_and(|p| {
            p.len() <= 4096 && p.starts_with('/') && !p.chars().any(char::is_control) && !p.contains("/../")
        })
        // EnzOpen: an Android app shared something with enzUI (its share.json in the shared folder)
        || g.strip_prefix("share_in:").is_some_and(|p| {
            p.len() <= 512 && p.starts_with("/androidcache/opened/") && p.ends_with("/share.json")
                && !p.chars().any(char::is_control) && !p.contains("/../")
        });
    if ok {
        send_gesture(&g);
    }
}

/// JNI callback from CompositorActivity.reportDisplayCutout()
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onTopEdgePull(
    _env: JNIEnv,
    _class: JClass,
) {
    // Waking the screen makes Android show its transient bars by itself (just *before* the
    // Screen ON broadcast): that's not a pull, and it opened Control Center over the lock screen
    let since_wake = WOKE_AT.lock().ok().and_then(|t| *t).map(|t| t.elapsed());
    if is_screen_asleep() || since_wake.map(|d| d < std::time::Duration::from_millis(1500)).unwrap_or(false) {
        log::info!("Top-edge pull ignored (screen waking)");
        return;
    }
    // From the top edge's right half: notifications (the touch-down reached us before Android
    // took the gesture)
    let from_right = LAST_DOWN
        .lock()
        .ok()
        .and_then(|d| *d)
        .map(|(fx, y, at)| fx >= 0.5 && y <= 64.0 && at.elapsed() < std::time::Duration::from_millis(1500))
        .unwrap_or(false);
    log::info!("Top-edge pull intercepted from Android transient status bar (right half: {from_right})");
    send_gesture(if from_right { "shade_tab_notifs" } else { "shade_tab_controls" });
    let _ = wm_send(WmCommand::ShadeOpen);
}

#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onDisplayCutoutChanged(
    env: JNIEnv,
    class: JClass,
    safe_top_px: jint,
    left_px: jint,
    top_px: jint,
    right_px: jint,
    bottom_px: jint,
) {
    cache_activity_class(&env, &class);
    if let Ok(mut c) = super::CUTOUT_PX.lock() {
        *c = [safe_top_px, left_px, top_px, right_px, bottom_px];
    }
    super::apply_cutout();
}

/// JNI: a phone services event (location fix, sensor reading, call list, …) → only the
/// "phone" topic (enzimos-phoned); the bridge doesn't look inside
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onServiceEvent(
    mut env: JNIEnv,
    _class: JClass,
    json: JString,
) {
    let Ok(j) = env.get_string(&json).map(String::from) else { return };
    if !j.starts_with('{') || j.contains('\n') || j.len() > 256 * 1024 {
        return;
    }
    if let Some(clients) = BRIDGE_CLIENTS.get() {
        let mut line = j;
        line.push('\n');
        broadcast_phone_event(clients, line.as_bytes());
    }
}

/// JNI: a one-line message for the shell (DebugConsent's question)
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onShellEvent(mut env: JNIEnv, _class: JClass, json: JString) {
    let Ok(mut line) = env.get_string(&json).map(String::from) else { return };
    if !line.starts_with('{') || line.contains('\n') || line.len() > 4096 {
        return;
    }
    if let Some(clients) = BRIDGE_CLIENTS.get() {
        line.push('\n');
        super::broadcast(clients, line.as_bytes());
    }
}

#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_VdBridge_nativeFrameAvailable(_env: JNIEnv, _class: JClass, slot: jni::sys::jint) {
    if (0..32).contains(&slot) {
        VD_FRAME.fetch_or(1 << slot, Ordering::AcqRel);
    }
    wake_main();
}

/// JNI callback from CompositorActivity when screen turns off -> pause render/poll & lock UI
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onScreenLocked(
    env: JNIEnv,
    class: JClass,
) {
    cache_activity_class(&env, &class);
    // the sensor stops with the screen (the shell asks again when it wakes)
    super::fingerprint::cancel();
    if let Ok(mut t) = ASLEEP_AT.lock() {
        *t = Some(std::time::Instant::now());
    }
    SCREEN_ASLEEP.store(true, Ordering::Relaxed);
    // Only with a shell connected to lift it again
    let shell_connected = BRIDGE_CLIENTS.get().and_then(|c| c.lock().ok().map(|c| !c.is_empty())).unwrap_or(false);
    LOCK_VEIL.store(shell_connected, Ordering::Relaxed);
    if let Ok(mut iris) = IRIS.lock() {
        *iris = Iris::OpenPending;
    }
    log::info!("Android screen OFF -> pausing compositor/poll & broadcasting screen_locked");
    send_gesture("screen_locked");
}

/// JNI callback from CompositorActivity when screen wakes -> resume render/poll & biometrics
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onScreenWoke(
    env: JNIEnv,
    class: JClass,
) {
    cache_activity_class(&env, &class);
    SCREEN_ASLEEP.store(false, Ordering::Relaxed);
    wake_main();
    crate::desktop::wake_watcher();
    FORCE_REFRESH.store(true, Ordering::Relaxed);
    wake_poll();
    if let Ok(mut t) = WOKE_AT.lock() {
        *t = Some(std::time::Instant::now());
    }
    log::info!("Android screen ON -> resuming compositor/poll & broadcasting screen_woke");
    send_gesture("screen_woke");
}

/// JNI callback from EnzNotificationListener -> 0%-polling live Android notifications!
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onNotificationsJsonUpdated(
    mut env: JNIEnv,
    class: JClass,
    json_j: JString,
) {
    cache_activity_class(&env, &class);
    let Ok(json_str) = env.get_string(&json_j).map(String::from) else {
        return;
    };
    if let Ok(items) = serde_json::from_str::<Vec<NotificationItem>>(&json_str) {
        LIVE_NOTIF_LISTENER.store(true, Ordering::Relaxed);
        if let (Some(state), Some(clients)) = (BRIDGE_STATE.get(), BRIDGE_CLIENTS.get()) {
            if let Ok(mut st) = state.lock() {
                if st.notifications != items {
                    st.notifications = items;
                    broadcast_state(&st, clients);
                }
            }
        }
    }
}

/// JNI callback from EnzInCallService -> updates live call state above Lockscreen
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onCallStateChanged(
    mut env: JNIEnv,
    class: JClass,
    state_j: JString,
    number_j: JString,
    name_j: JString,
    muted: jboolean,
    speaker: jboolean,
    extras_j: JString,
) {
    cache_activity_class(&env, &class);
    let call_state: String = env
        .get_string(&state_j)
        .map(|s| s.into())
        .unwrap_or_else(|_| "idle".to_owned());
    let call_number: String = env
        .get_string(&number_j)
        .map(|s| s.into())
        .unwrap_or_default();
    let call_name: String = env
        .get_string(&name_j)
        .map(|s| s.into())
        .unwrap_or_default();
    let extras: serde_json::Value = env
        .get_string(&extras_j)
        .ok()
        .and_then(|s| serde_json::from_str(&String::from(s)).ok())
        .unwrap_or_default();
    INCALL_LIVE.store(call_state != "idle", Ordering::Relaxed);
    if call_state != "idle" {
        SCREEN_ASLEEP.store(false, Ordering::Relaxed);
        wake_main();
        wake_poll();
    }
    if let (Some(state), Some(clients)) = (BRIDGE_STATE.get(), BRIDGE_CLIENTS.get()) {
        if let Ok(mut st) = state.lock() {
            st.call_state = call_state;
            st.call_number = call_number;
            st.call_name = call_name;
            st.call_muted = muted != 0;
            st.call_speaker = speaker != 0;
            let b = |k: &str| extras[k].as_bool().unwrap_or(false);
            let s = |k: &str| extras[k].as_str().unwrap_or("").chars().take(80).collect::<String>();
            st.call_held = b("held");
            st.call_can_hold = b("can_hold");
            st.call_can_merge = b("can_merge");
            st.call_bluetooth = b("bluetooth");
            st.call_other = s("other");
            st.call_other_state = s("other_state");
            st.call_label = s("label");
            st.call_sim = s("sim");
            st.call_connected_ms = extras["connected_ms"].as_i64().unwrap_or(0);
            st.call_app = s("app");
            st.call_app_package = s("app_package");
            st.call_kind = s("kind");
            st.call_app_component = extras["app_component"].as_str().unwrap_or("").chars().take(300).collect();
            st.call_notif_key = extras["notif_key"].as_str().unwrap_or("").chars().take(300).collect();
            broadcast_state(&st, clients);
        }
    }
}

/// JNI: hardware / gesture BACK reached the activity -> compositor Back action
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onHardwareBack(
    _env: JNIEnv,
    _class: JClass,
) {
    let _ = wm_send(WmCommand::Back);
}

/// Volume up + volume down together (the power key never reaches us): a screenshot
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onHardwareScreenshot(
    _env: JNIEnv,
    _class: JClass,
) {
    request_screenshot();
}

#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onAndroidClipboardText(
    mut env: JNIEnv,
    _class: JClass,
    text: JString,
) {
    if let Ok(t) = env.get_string(&text).map(String::from) {
        let _ = wm_send(WmCommand::SetClipboardText(t));
    }
}

#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onHardwareVolumeKey(
    env: JNIEnv,
    class: JClass,
    delta_percent: jint,
) {
    cache_activity_class(&env, &class);
    volume_key(delta_percent);
}

/// JNI callback from CompositorActivity BiometricPrompt result
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onBiometricResult(
    env: JNIEnv,
    class: JClass,
    success: jboolean,
) {
    cache_activity_class(&env, &class);
    let ok = success != 0;
    log::info!("Biometric result: {}", ok);
    send_gesture(if ok { "biometric_ok" } else { "biometric_fail" });
}

/// JNI callback from CompositorActivity reporting whether strong biometrics are enrolled
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onBiometricAvailabilityChanged(
    env: JNIEnv,
    class: JClass,
    available: jboolean,
) {
    cache_activity_class(&env, &class);
    let avail = available != 0;
    if let (Some(state), Some(clients)) = (BRIDGE_STATE.get(), BRIDGE_CLIENTS.get()) {
        if let Ok(mut st) = state.lock() {
            if st.biometric_available != avail {
                st.biometric_available = avail;
                broadcast_state(&st, clients);
            }
        }
    }
}

/// JNI callback from CompositorActivity: Android's user is (still) locked after a reboot, or
/// was just unlocked
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onUserLockChanged(
    env: JNIEnv,
    class: JClass,
    locked: jboolean,
) {
    cache_activity_class(&env, &class);
    let locked = locked != 0;
    log::info!("Android user locked: {locked}");
    // (called from the activity's onCreate, before the bridge has started: the state is made here
    // then, and start() takes it as it is)
    let state = BRIDGE_STATE.get_or_init(|| Arc::new(Mutex::new(HardwareState::default())));
    if let Ok(mut st) = state.lock() {
        if st.android_user_locked != locked {
            st.android_user_locked = locked;
            if let Some(clients) = BRIDGE_CLIENTS.get() {
                broadcast_state(&st, clients);
            }
        }
    }
}
