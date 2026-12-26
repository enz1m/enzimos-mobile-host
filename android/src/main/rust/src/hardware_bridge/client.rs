//! One shell connection: reading BridgeCommands and answering them

use super::*;

pub(crate) fn handle_client(
    mut stream: UnixStream,
    state: Arc<Mutex<HardwareState>>,
    clients: Arc<Mutex<Vec<BridgeClient>>>,
) {
    let Ok(read_clone) = stream.try_clone() else {
        return;
    };
    let reader = BufReader::new(read_clone);

    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        match serde_json::from_str::<BridgeCommand>(trimmed) {
            Ok(BridgeCommand::Subscribe { topics }) => {
                let phone = topics.iter().any(|t| t == "phone");
                log::info!("Hardware bridge: client subscribed ({})", if phone { "phone topic" } else { "all" });
                if let Ok(st) = state.lock() {
                    let json = if phone { Some(phone_lines(&st).concat()) } else { serde_json::to_string(&*st).ok().map(|mut j| { j.push('\n'); j }) };
                    if let Some(json) = json {
                        let _ = stream.write_all(json.as_bytes());
                    }
                }
                let client = stream.try_clone().ok().and_then(BridgeClient::new).map(|mut c| {
                    if phone {
                        c.phone = Some(Mutex::new(state.lock().map(|st| phone_lines(&st)).unwrap_or_default()));
                    }
                    c
                });
                if let Some(client) = client {
                    if let Ok(mut list) = clients.lock() {
                        list.push(client);
                    }
                }
                if !phone {
                    RESEND_EDGE_TINT.store(true, Ordering::Relaxed);
                    wake_main();
                }
            }
            Ok(BridgeCommand::GetState) => {
                if let Ok(mut st) = state.lock() {
                    let bat = battery::read_battery_status();
                    st.battery_level = bat.level;
                    st.battery_charging = bat.charging;
                    if let Ok(mut json) = serde_json::to_string(&*st) {
                        json.push('\n');
                        let _ = stream.write_all(json.as_bytes());
                    }
                }
            }
            Ok(BridgeCommand::GetCallLog) => {
                let resp = DataResponse {
                    msg_type: "data",
                    kind: "call_log",
                    items: if super::demo::active() { super::demo::call_log() } else { query_call_log() },
                };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(BridgeCommand::GetSmsList) => {
                let resp = DataResponse {
                    msg_type: "data",
                    kind: "sms_list",
                    items: if super::demo::active() { super::demo::sms_list() } else { query_sms_list() },
                };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(BridgeCommand::GetMobileInfo) => {
                let items: Vec<serde_json::Value> = call_activity_static_string("mobileInfoJson")
                    .ok()
                    .and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok())
                    .map(with_network_prefs)
                    .map(|mut v| {
                        super::demo::scrub_mobile_info(&mut v);
                        v
                    })
                    .into_iter()
                    .collect();
                let resp = DataResponse { msg_type: "data", kind: "mobile_info", items };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(BridgeCommand::Service { mut request }) => {
                // Settings → Sound: the root parts happen here (the app process can't run su):
                // WRITE_SETTINGS for setting the default sounds, and the hidden ring-vibration keys
                match request.get("op").and_then(|o| o.as_str()) {
                    Some("sound.set") if !SOUND_WRITE_GRANTED.swap(true, Ordering::Relaxed) => {
                        let _ = run_su("appops set dev.enzim.mobile WRITE_SETTINGS allow");
                    }
                    Some("sound.vibrate_calls") => {
                        let on = request.get("on").and_then(|v| v.as_bool()).unwrap_or(true);
                        let _ = run_su(&format!(
                            "settings put system ring_vibration_intensity {}; settings put system vibrate_when_ringing {}",
                            if on { 2 } else { 0 },
                            u8::from(on)
                        ));
                        request = serde_json::json!({ "op": "sound.get" });
                    }
                    _ => {}
                }
                let reply = if request["op"] == "apn" {
                    apn_request(&request)
                } else {
                    service_request(&request.to_string()).ok()
                }
                .and_then(|r| serde_json::from_str::<serde_json::Value>(&r).ok())
                .unwrap_or_else(|| serde_json::json!({ "ok": false, "error": "phone side not ready" }));
                let resp = DataResponse { msg_type: "data", kind: "service", items: vec![reply] };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(BridgeCommand::GetSims) => {
                let mut items: Vec<SimEntry> = call_activity_static_string("querySimsJson")
                    .ok()
                    .and_then(|j| serde_json::from_str(&j).ok())
                    .unwrap_or_default();
                super::demo::scrub_sims(&mut items);
                let resp = DataResponse { msg_type: "data", kind: "sims", items };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(BridgeCommand::GetContacts) => {
                let resp = DataResponse {
                    msg_type: "data",
                    kind: "contacts",
                    items: if super::demo::active() { super::demo::contacts() } else { query_contacts() },
                };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(BridgeCommand::GetWifiDetails) => {
                let mut items = run_su("cmd wifi status 2>/dev/null").map(|o| parse_wifi_status(&o)).unwrap_or_default();
                // its MAC address privacy (a random MAC or the device's own; Settings → Wi-Fi)
                let ssid = BRIDGE_STATE
                    .get()
                    .and_then(|s| s.lock().ok().and_then(|st| st.wifi_ssid.clone()))
                    .filter(|s| !s.is_empty() && s != "<unknown ssid>");
                if let Some(entry) = ssid.as_deref().and_then(super::wifi_info::privacy_entry) {
                    items.push(entry);
                }
                let resp = DataResponse { msg_type: "data", kind: "wifi_details", items };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(BridgeCommand::GetBluetoothDevices) => {
                let items: Vec<BtDeviceEntry> = call_activity_static_string("queryBondedDevicesJson")
                    .ok()
                    .and_then(|j| serde_json::from_str(&j).ok())
                    .unwrap_or_default();
                let resp = DataResponse { msg_type: "data", kind: "bluetooth_devices", items };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(BridgeCommand::GetFingerprints) => {
                let resp = DataResponse { msg_type: "data", kind: "fingerprints", items: super::fingerprint::list() };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(BridgeCommand::GetFingerprintSensor) => {
                let items: Vec<_> = super::fingerprint::sensor().into_iter().collect();
                let resp = DataResponse { msg_type: "data", kind: "fingerprint_sensor", items };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(BridgeCommand::GetAndroidApps) => {
                let mut items: Vec<AndroidAppEntry> = call_activity_static_string("queryLauncherAppsJson")
                    .ok()
                    .and_then(|j| serde_json::from_str(&j).ok())
                    .unwrap_or_default();
                items.sort_by_key(|a| a.label.to_lowercase());
                let resp = DataResponse { msg_type: "data", kind: "android_apps", items };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(BridgeCommand::GetAndroidSettings) => {
                let resp = DataResponse {
                    msg_type: "data",
                    kind: "android_settings",
                    items: system_settings::read_all(),
                };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(BridgeCommand::GetWifiNetworks) => {
                let resp = DataResponse {
                    msg_type: "data",
                    kind: "wifi_networks",
                    items: query_wifi_networks(),
                };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Ok(cmd) => {
                let result = match cmd {
                    BridgeCommand::SetWifi { enabled } => wifi::set_enabled(enabled),
                    BridgeCommand::SetBluetooth { enabled } => bluetooth::set_enabled(enabled),
                    BridgeCommand::SetFlashlight { enabled } => flashlight::set_enabled(enabled),
                    BridgeCommand::SetAutoRotate { enabled } => rotation::set_enabled(enabled),
                    BridgeCommand::SetAirplaneMode { enabled } => airplane::set_enabled(enabled),
                    BridgeCommand::SetBrightness { level } => brightness::set_brightness(level),
                    BridgeCommand::SetAutoBrightness { enabled } => {
                        brightness::set_auto_brightness(enabled)
                    }
                    BridgeCommand::SetVolume { stream: s, level } => {
                        let lvl = level.clamp(0, 100);
                        let (stream_id, max_steps) = match s.as_str() {
                            "ring" => (2, 7),
                            "alarm" => (4, 7),
                            "notification" => (5, 7),
                            "call" => (0, 5),
                            _ => (3, 15), // media
                        };
                        // Its own volume (the user changes it apart from the ringtone): unlink it
                        // from ring, once (LineageOS / AOSP's separate-notification flag)
                        if stream_id == 5 && !NOTIF_UNLINKED.swap(true, Ordering::Relaxed) {
                            let _ = run_su(
                                "settings put secure volume_link_notification 0; device_config put systemui volume_separate_notification true",
                            );
                        }
                        // AudioManager via JNI (instant); su spawn only as a fallback
                        let res = call_activity_static_int("setStreamVolumePct", stream_id * 1000 + lvl)
                            .or_else(|_| {
                                let idx = (lvl * max_steps + 50) / 100;
                                run_su(&format!(
                                    "cmd media_session volume --stream {stream_id} --set {idx}"
                                ))
                                .map(|_| ())
                            });
                        if let Ok(mut st) = state.lock() {
                            match s.as_str() {
                                "ring" => st.ring_volume = lvl,
                                "alarm" => st.alarm_volume = lvl,
                                "notification" => st.notification_volume = lvl,
                                "call" => st.call_volume = lvl,
                                _ => st.media_volume = lvl,
                            }
                            broadcast_state(&st, &clients);
                        }
                        res
                    }
                    BridgeCommand::SetRingerMode { mode } => {
                        let (val, name) = match mode.as_str() {
                            "silent" => (0, "SILENT"),
                            "vibrate" => (1, "VIBRATE"),
                            _ => (2, "NORMAL"),
                        };
                        // the audio service's own command: on Android 16 the audio service ignores
                        // the mode_ringer setting (and its broadcast would put our state back to the
                        // old mode); the setting is the fallback for an Android without the command
                        let res = run_su(&format!(
                            "cmd audio set-ringer-mode {name} 2>/dev/null || settings put global mode_ringer {val}"
                        ))
                        .map(|_| ());
                        if let Ok(mut st) = state.lock() {
                            st.ringer_mode = mode;
                            broadcast_state(&st, &clients);
                        }
                        res
                    }
                    BridgeCommand::SetDnd { enabled } => {
                        // (priority: the Focus mode's policy says who still gets through; "on" is total silence)
                        let arg = if enabled { "priority" } else { "off" };
                        let res =
                            run_su(&format!("cmd notification set_dnd {arg}")).map(|_| ());
                        if let Ok(mut st) = state.lock() {
                            st.dnd_enabled = enabled;
                            broadcast_state(&st, &clients);
                        }
                        res
                    }
                    BridgeCommand::SetNightLight { enabled, temperature } => {
                        let mut cmd = format!(
                            "settings put secure night_display_activated {}",
                            if enabled { 1 } else { 0 }
                        );
                        if let Some(t) = temperature {
                            let t = t.clamp(1600, 6500);
                            cmd.push_str(&format!("; settings put secure night_display_color_temperature {t}"));
                        }
                        let res = run_su(&cmd).map(|_| ());
                        if let Ok(mut st) = state.lock() {
                            st.night_light = enabled;
                            if let Some(t) = temperature {
                                st.night_light_temp = t.clamp(1600, 6500);
                            }
                            broadcast_state(&st, &clients);
                        }
                        res
                    }
                    BridgeCommand::SetMobileData { enabled } => {
                        // no SIM chosen for data yet (a new phone, a changed SIM): Android's data
                        // switch then does nothing, so the SMS SIM (else the first) becomes the data SIM
                        if enabled {
                            ensure_data_sim();
                        }
                        let arg = if enabled { "enable" } else { "disable" };
                        let res = run_su(&format!("svc data {arg}")).map(|_| ());
                        // report what Android did, not what was asked (else the switch can show on
                        // while data stays off)
                        std::thread::sleep(std::time::Duration::from_millis(400));
                        // (Android's telephony answer: Android 16 keeps the switch per SIM,
                        // mobile_data<sub>, and the global mobile_data setting stays 0)
                        let actual = call_activity_static_string("mobileInfoJson")
                            .ok()
                            .and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok())
                            .and_then(|v| v.get("data_enabled").and_then(|d| d.as_bool()))
                            .unwrap_or(enabled);
                        if let Ok(mut st) = state.lock() {
                            st.mobile_data_enabled = actual;
                            broadcast_state(&st, &clients);
                        }
                        if enabled && !actual {
                            res.and(Err("Android didn't turn mobile data on".to_owned()))
                        } else {
                            res
                        }
                    }
                    BridgeCommand::SetScreenTimeout { seconds } => {
                        let sec = seconds.clamp(15, 1800);
                        let ms = sec * 1000;
                        let res = run_su(&format!(
                            "settings put system screen_off_timeout {ms}"
                        ))
                        .map(|_| ());
                        if let Ok(mut st) = state.lock() {
                            st.screen_timeout_sec = sec;
                            broadcast_state(&st, &clients);
                        }
                        res
                    }
                    BridgeCommand::SetAndroidSetting { key, value } => system_settings::set(&key, &value),
                    BridgeCommand::AndroidSystemAction { action, value } => {
                        let res = system_settings::action(&action, &value);
                        // a new time zone reaches the clocks now, not at the next half-minute poll
                        if res.is_ok() && action.contains("time") {
                            if let Ok(mut st) = state.lock() {
                                if poll_time_info(&mut st) {
                                    broadcast_state(&st, &clients);
                                }
                            }
                        }
                        res
                    }
                    BridgeCommand::SetTime24h { enabled } => {
                        let res = run_su(&format!(
                            "settings put system time_12_24 {}",
                            if enabled { 24 } else { 12 }
                        ))
                        .map(|_| ());
                        if res.is_ok() {
                            if let Ok(mut st) = state.lock() {
                                st.time_24h = enabled;
                                broadcast_state(&st, &clients);
                            }
                        }
                        res
                    }
                    BridgeCommand::DismissAndroidNotification { key } => {
                        call_activity_static_str("dismissAndroidNotification", &key)
                    }
                    BridgeCommand::ClearAndroidNotifications => {
                        call_activity_static_void("clearAndroidNotifications")
                    }
                    BridgeCommand::Haptic { ms } => {
                        let dur = ms.clamp(5, 80) as i32;
                        call_activity_static_int("triggerHaptic", dur).or_else(|_| {
                            run_su(&format!(
                                "cmd vibrator_manager synced oneshot {dur} 2>/dev/null || true"
                            ))
                            .map(|_| ())
                        })
                    }
                    // demo mode: nothing real is dialled, sent or marked read
                    BridgeCommand::PlaceCall { .. } | BridgeCommand::SendSms { .. } | BridgeCommand::MarkSmsRead { .. }
                        if super::demo::active() =>
                    {
                        log::info!("demo mode: call / text / mark-read not passed on");
                        Ok(())
                    }
                    BridgeCommand::PlaceCall { number, sub_id } => {
                        let clean = sanitize_phone_number(&number);
                        if clean.is_empty() {
                            Err("Empty phone number".to_owned())
                        } else {
                            // From the chosen SIM through Telecom; the plain CALL intent if that
                            // fails (it may show Android's SIM chooser when calls "ask every time")
                            let placed = sub_id
                                .map(|sub| jni_static_int_str_str("placeCallFromSim", sub, &clean, None))
                                .map(|r| r.map_err(|e| log::warn!("call from SIM {sub_id:?}: {e}")).is_ok())
                                .unwrap_or(false);
                            if placed {
                                Ok(())
                            } else {
                                run_su(&format!("am start -a android.intent.action.CALL -d tel:{clean}")).map(|_| ())
                            }
                        }
                    }
                    BridgeCommand::SetSimSetting { sub_id, key, value } => set_sim_setting(sub_id, &key, &value),
                    BridgeCommand::SetWifiMacRandom { ssid, random } => super::wifi_info::set_wifi_mac_random(&ssid, random),
                    BridgeCommand::MarkSmsRead { address } => {
                        mark_sms_read(&address);
                        Ok(())
                    }
                    BridgeCommand::SendSms { number, body, sub_id } => {
                        // Sent by our app through Android telephony (it used to open the stock
                        // messaging app with the text filled in, which sent nothing)
                        let clean = sanitize_phone_number(&number);
                        if clean.is_empty() {
                            Err("Empty phone number".to_owned())
                        } else if body.trim().is_empty() {
                            Err("Empty message".to_owned())
                        } else {
                            send_sms(sub_id.unwrap_or(-1), &clean, &body)
                        }
                    }
                    BridgeCommand::WmHome => wm_send(WmCommand::Home)
                        .map_err(|e| e.to_string()),
                    BridgeCommand::InputText { text } => wm_send(WmCommand::CommitText(text))
                        .map_err(|e| e.to_string()),
                    BridgeCommand::KeepScreenOn { on } => call_activity_static_bool("setKeepScreenOn", on),
                    BridgeCommand::RequestTextContext => {
                        let ctx = smithay::wayland::text_input::TEXT_CONTEXT.lock().map(|c| c.clone()).unwrap_or_default();
                        super::send_text_context(&ctx);
                        Ok(())
                    }
                    BridgeCommand::InputReplace { delete, text } => {
                        wm_send(WmCommand::ReplaceText { delete: delete.min(64), text }).map_err(|e| e.to_string())
                    }
                    BridgeCommand::Screenshot => {
                        request_screenshot();
                        Ok(())
                    }
                    BridgeCommand::WmBack => wm_send(WmCommand::Back)
                        .map_err(|e| e.to_string()),
                    BridgeCommand::WmFocus { id } => wm_send(WmCommand::Focus(id))
                        .map_err(|e| e.to_string()),
                    BridgeCommand::WmClose { id } => wm_send(WmCommand::Close(id))
                        .map_err(|e| e.to_string()),
                    BridgeCommand::WmCloseActive => wm_send(WmCommand::CloseActive)
                        .map_err(|e| e.to_string()),
                    BridgeCommand::InputKey { keycode, shift } => wm_send(WmCommand::Key { keycode, shift })
                        .map_err(|e| e.to_string()),
                    BridgeCommand::ShadeOpen => wm_send(WmCommand::ShadeOpen)
                        .map_err(|e| e.to_string()),
                    BridgeCommand::ShadeClose => wm_send(WmCommand::ShadeClose)
                        .map_err(|e| e.to_string()),
                    BridgeCommand::DrawerOpen => wm_send(WmCommand::DrawerOpen)
                        .map_err(|e| e.to_string()),
                    BridgeCommand::DrawerClose => wm_send(WmCommand::DrawerClose)
                        .map_err(|e| e.to_string()),
                    BridgeCommand::OskSlide { up } => wm_send(WmCommand::OskSlide(up))
                        .map_err(|e| e.to_string()),
                    BridgeCommand::SetClipboard { text } => wm_send(WmCommand::SetClipboardText(text))
                        .map_err(|e| e.to_string()),
                    BridgeCommand::SetHomeExclusions { rects } => wm_send(WmCommand::SetHomeExclusions(rects))
                        .map_err(|e| e.to_string()),
                    BridgeCommand::BannerGeometry { x, y, height } => wm_send(WmCommand::BannerGeometry(x, y, height)).map_err(|e| e.to_string()),
                    BridgeCommand::SetShadeDismissFrom { y, tabs } => wm_send(WmCommand::SetShadeDismissFrom(y, tabs)).map_err(|e| e.to_string()),
                    BridgeCommand::SetHomeGestures { enabled } => wm_send(WmCommand::SetHomeGestures(enabled))
                        .map_err(|e| e.to_string()),
                    BridgeCommand::SwitcherOpen => wm_send(WmCommand::SwitcherOpen)
                        .map_err(|e| e.to_string()),
                    BridgeCommand::SwitcherClose => wm_send(WmCommand::SwitcherClose)
                        .map_err(|e| e.to_string()),
                    BridgeCommand::LaunchOrigin { x, y, w, h } => {
                        wm_send(WmCommand::LaunchOrigin { x, y, w, h }).map_err(|e| e.to_string())
                    }
                    BridgeCommand::LaunchCard { x, y, w, h, r, g, b } => {
                        wm_send(WmCommand::LaunchCard { x, y, w, h, r, g, b }).map_err(|e| e.to_string())
                    }
                    BridgeCommand::LaunchCardShown => wm_send(WmCommand::LaunchCardShown).map_err(|e| e.to_string()),
                    BridgeCommand::SetDisplayScale { scale } => wm_send(WmCommand::SetDisplayScale(scale)).map_err(|e| e.to_string()),
                    BridgeCommand::SetAppScale { app_id, scale } => {
                        wm_send(WmCommand::SetAppScale { app_id, scale }).map_err(|e| e.to_string())
                    }
                    BridgeCommand::SetGlass { blur, refraction, edge, dispersion, depth } => {
                        GLASS_BLUR_BITS.store(blur.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                        if let Ok(mut g) = GLASS_LENS.lock() {
                            *g = (
                                refraction.clamp(0.0, 2.0),
                                edge.clamp(0.0, 80.0),
                                dispersion.clamp(0.0, 0.5),
                                depth.clamp(0.0, 160.0),
                            );
                        }
                        wm_send(WmCommand::Relayout).map_err(|e| e.to_string())
                    }
                    BridgeCommand::SetScreenAnim { off, on } => {
                        IRIS_OFF_ON.store(off, Ordering::Relaxed);
                        IRIS_ON_ON.store(on, Ordering::Relaxed);
                        if off {
                            spawn_power_key_watcher();
                        } else if let Ok(mut iris) = IRIS.lock() {
                            if matches!(*iris, Iris::Closing { .. }) {
                                *iris = Iris::Open;
                            }
                        }
                        Ok(())
                    }
                    BridgeCommand::Keyguard { locked } => {
                        super::statusbar::keyguard(locked);
                        // a computer asked to debug the phone while it was locked
                        if !locked {
                            let _ = call_activity_static_str("debugConsent", "show");
                        }
                        Ok(())
                    }
                    BridgeCommand::LockFrameReady => {
                        LOCK_VEIL.store(false, Ordering::Relaxed);
                        wake_main();
                        Ok(())
                    }
                    BridgeCommand::HibernateApp { id, key } => {
                        wm_send(WmCommand::Hibernate { id, key }).map_err(|e| e.to_string())
                    }
                    BridgeCommand::SetDesktopMode { enabled } => {
                        crate::desktop::set_enabled(enabled);
                        Ok(())
                    }
                    BridgeCommand::SetAppLink { enabled, reset } => {
                        set_app_link(enabled, reset);
                        Ok(())
                    }
                    BridgeCommand::SetReduceMotion { enabled } => {
                        REDUCE_MOTION.store(enabled, Ordering::Relaxed);
                        Ok(())
                    }
                    BridgeCommand::SetShellStyle { style, top, side, bottom, radius } => {
                        crate::shell_style::set(
                            crate::shell_style::ShellStyle::from_name(&style),
                            crate::shell_style::FrameGeometry {
                                top: top.clamp(0.0, 200.0),
                                side: side.clamp(0.0, 60.0),
                                bottom: bottom.clamp(0.0, 400.0),
                                radius: radius.clamp(0.0, 60.0),
                            },
                        );
                        wake_main();
                        Ok(())
                    }
                    BridgeCommand::SetBatterySaver { enabled } => {
                        run_su(&format!("cmd power set-mode {}", if enabled { 1 } else { 0 })).map(|_| ())
                    }
                    BridgeCommand::PersistSnapshot { id, key } => {
                        wm_send(WmCommand::PersistSnapshot { id, key }).map_err(|e| e.to_string())
                    }
                    BridgeCommand::SwitcherToggle => wm_send(WmCommand::SwitcherToggle)
                        .map_err(|e| e.to_string()),
                    BridgeCommand::AndroidOpen { component, x, y, w, h } => {
                        wm_send(WmCommand::AndroidOpen { component, x, y, w, h }).map_err(|e| e.to_string())
                    }
                    BridgeCommand::OpenMessages { number } => {
                        let n = sanitize_phone_number(&number);
                        if n.len() <= 32 {
                            send_gesture(&format!("open_messages:{n}"));
                            Ok(())
                        } else {
                            Err("number too long".to_owned())
                        }
                    }
                    BridgeCommand::ShellAction { action } => {
                        // plain words, plus what an Android component needs ("android_open:pkg/.Activity");
                        // nothing that could break the JSON gesture line
                        if action.len() < 300 && action.chars().all(|c| c.is_ascii_alphanumeric() || "_:./$".contains(c)) {
                            send_gesture(&format!("shell_action:{action}"));
                        }
                        Ok(())
                    }
                    BridgeCommand::SetNavReserved { reserved } => {
                        if NAV_RESERVED.swap(reserved, Ordering::Relaxed) != reserved {
                            let _ = wm_send(WmCommand::Relayout);
                        }
                        Ok(())
                    }
                    BridgeCommand::SetDrawerAtTop { at_top } => {
                        DRAWER_AT_TOP.store(at_top, Ordering::Relaxed);
                        Ok(())
                    }
                    BridgeCommand::AndroidHide => wm_send(WmCommand::AndroidHide).map_err(|e| e.to_string()),
                    BridgeCommand::AndroidNotifOpen { key } => {
                        wm_send(WmCommand::AndroidNotifOpen { key }).map_err(|e| e.to_string())
                    }
                    BridgeCommand::AndroidOpenUri { package, uri } => {
                        wm_send(WmCommand::AndroidOpenUri { package, uri }).map_err(|e| e.to_string())
                    }
                    BridgeCommand::AndroidShare { package, request } => {
                        wm_send(WmCommand::AndroidShare { package, request }).map_err(|e| e.to_string())
                    }
                    BridgeCommand::OpenAndroidLink { component, uri } => {
                        // (one line to the shell: component, a space, the link; neither has spaces)
                        if crate::android_apps::link_gesture_ok(&component, &uri) {
                            send_gesture(&format!("open_android_link:{component} {uri}"));
                            Ok(())
                        } else {
                            Err("not a link for an Android app".to_owned())
                        }
                    }
                    BridgeCommand::AndroidStop => wm_send(WmCommand::AndroidStop).map_err(|e| e.to_string()),
                    BridgeCommand::AndroidKey { code } => {
                        wm_send(WmCommand::AndroidKey(code)).map_err(|e| e.to_string())
                    }
                    // silently, as Android's lock screen (fingerprint.rs); else Android's prompt
                    BridgeCommand::RequestBiometricAuth => {
                        if super::fingerprint::listen() {
                            Ok(())
                        } else {
                            call_activity_static_void("requestBiometricAuth")
                        }
                    }
                    BridgeCommand::CancelBiometricAuth => {
                        super::fingerprint::cancel();
                        call_activity_static_void("cancelBiometricAuth")
                    }
                    BridgeCommand::FingerprintRename { id, name } => super::fingerprint::rename(id, &name),
                    BridgeCommand::FingerprintRemove { id } => super::fingerprint::remove(id),
                    BridgeCommand::FingerprintEnroll { pin } => super::fingerprint::enroll(&pin.0),
                    BridgeCommand::FingerprintTouch { down, x, y, size } => {
                        // (an app's prompt is up: the finger is for its request)
                        if !super::statusbar::touch(down, x, y, size) {
                            super::fingerprint::touch(down, x, y, size);
                        }
                        Ok(())
                    }
                    // a computer that wants to debug the phone (DebugConsent)
                    BridgeCommand::AndroidPromptAnswer { answer } if answer.0.starts_with("adb ") => {
                        call_activity_static_str("debugConsent", &answer.0["adb ".len()..])
                    }
                    BridgeCommand::AndroidPromptAnswer { answer } => {
                        super::statusbar::answer(&answer.0);
                        Ok(())
                    }
                    BridgeCommand::FingerprintEnrollCancel => {
                        super::fingerprint::enroll_cancel();
                        Ok(())
                    }
                    BridgeCommand::UnlockAndroid { pin } => super::fingerprint::unlock_android(&pin.0),
                    BridgeCommand::AndroidLockStatus => super::fingerprint::android_lock("status", None),
                    BridgeCommand::ClearAndroidPin { pin } => super::fingerprint::android_lock("clear", Some(&pin.0)),
                    BridgeCommand::SetAndroidPin { pin } => super::fingerprint::android_lock("set", Some(&pin.0)),
                    BridgeCommand::ChangeAndroidPin { old, new } => super::fingerprint::android_lock_change(&old.0, &new.0),
                    BridgeCommand::OpenBiometricEnroll => {
                        call_activity_static_void("openBiometricEnroll")
                    }
                    BridgeCommand::CallAnswer => {
                        let _ = call_activity_static_void("callAnswer");
                        if let Ok(mut st) = state.lock() {
                            if st.call_state == "ringing" {
                                st.call_state = "active".to_owned();
                                broadcast_state(&st, &clients);
                            }
                        }
                        Ok(())
                    }
                    BridgeCommand::CallHangup => {
                        let _ = call_activity_static_void("callHangup");
                        // Another call goes on (held / waiting): EnzInCallService reports it;
                        // a moment of "idle" would bounce the screen back to the app
                        let goes_on = |st: &HardwareState| INCALL_LIVE.load(Ordering::Relaxed) && !st.call_other.is_empty();
                        if let Some(mut st) = state.lock().ok().filter(|st| !goes_on(st)) {
                            st.call_state = "idle".to_owned();
                            st.call_other.clear();
                            st.call_held = false;
                            st.call_number.clear();
                            st.call_name.clear();
                            st.call_muted = false;
                            st.call_speaker = false;
                            broadcast_state(&st, &clients);
                        }
                        Ok(())
                    }
                    BridgeCommand::CallSetMute { muted } => {
                        let _ = call_activity_static_bool("callSetMuted", muted);
                        if let Ok(mut st) = state.lock() {
                            st.call_muted = muted;
                            broadcast_state(&st, &clients);
                        }
                        Ok(())
                    }
                    BridgeCommand::CallSetSpeaker { speaker } => {
                        let _ = call_activity_static_bool("callSetSpeaker", speaker);
                        if let Ok(mut st) = state.lock() {
                            st.call_speaker = speaker;
                            broadcast_state(&st, &clients);
                        }
                        Ok(())
                    }
                    BridgeCommand::CallDtmf { digit } => {
                        if let Some(ch) = digit.chars().next() {
                            let _ = call_activity_static_int("callSendDtmf", ch as i32);
                        }
                        Ok(())
                    }
                    BridgeCommand::DemoRefresh if super::demo::active() => {
                        if let Ok(st) = state.lock() {
                            broadcast_state(&st, &clients);
                        }
                        send_gesture("sms_received");
                        Ok(())
                    }
                    BridgeCommand::DemoRefresh => Ok(()),
                    BridgeCommand::SimulateIncomingCall { number, name, label, sim, other, other_state, can_hold } => {
                        SCREEN_ASLEEP.store(false, Ordering::Relaxed);
                        wake_main();
                        wake_poll();
                        if let Ok(mut st) = state.lock() {
                            st.call_state = "ringing".to_owned();
                            st.call_number = number;
                            st.call_name = name;
                            st.call_label = label;
                            st.call_sim = sim;
                            st.call_other = other;
                            st.call_other_state = other_state;
                            st.call_can_hold = can_hold;
                            st.call_can_merge = false;
                            st.call_held = false;
                            st.call_bluetooth = false;
                            st.call_app.clear();
                            st.call_app_package.clear();
                            st.call_app_component.clear();
                            st.call_kind.clear();
                            st.call_notif_key.clear();
                            st.call_connected_ms = 0;
                            st.call_muted = false;
                            st.call_speaker = false;
                            broadcast_state(&st, &clients);
                        }
                        Ok(())
                    }
                    BridgeCommand::Subscribe { .. }
                    | BridgeCommand::Service { .. }
                    | BridgeCommand::GetState
                    | BridgeCommand::GetCallLog
                    | BridgeCommand::GetSmsList
                    | BridgeCommand::GetSims
                    | BridgeCommand::GetMobileInfo
                    | BridgeCommand::GetContacts
                    | BridgeCommand::GetWifiNetworks
                    | BridgeCommand::GetAndroidSettings
                    | BridgeCommand::GetBluetoothDevices
                    | BridgeCommand::GetAndroidApps
                    | BridgeCommand::GetFingerprints
                    | BridgeCommand::GetFingerprintSensor
                    | BridgeCommand::GetWifiDetails => unreachable!(),
                };
                let ack = match result {
                    Ok(()) => AckMessage {
                        msg_type: "ack",
                        ok: true,
                        error: None,
                    },
                    Err(e) => AckMessage {
                        msg_type: "ack",
                        ok: false,
                        error: Some(e),
                    },
                };
                if let Ok(mut json) = serde_json::to_string(&ack) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
            Err(e) => {
                let ack = AckMessage {
                    msg_type: "ack",
                    ok: false,
                    error: Some(format!("Invalid command JSON: {}", e)),
                };
                if let Ok(mut json) = serde_json::to_string(&ack) {
                    json.push('\n');
                    let _ = stream.write_all(json.as_bytes());
                }
            }
        }
    }

    log::debug!("Hardware bridge client disconnected");
}

/// The connecting process's uid (SO_PEERCRED), `None` when the kernel won't say.
pub(crate) fn peer_uid(stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    use std::os::unix::io::AsRawFd;
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: a valid socket fd and a ucred-sized out buffer with its length
    let r = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    (r == 0 && len as usize == std::mem::size_of::<libc::ucred>()).then_some(cred.uid)
}
