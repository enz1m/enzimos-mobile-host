//! The bridge's wire types: what it reports (state, windows, notifications, telephony lists) and
//! the commands clients send (newline-delimited JSON)

use std::sync::atomic::Ordering;

use serde::{Deserialize, Serialize};

use super::CUTOUT_TOP_DP;
use crate::battery;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WindowInfo {
    pub id: u32,
    pub title: String,
    pub app_id: String,
    pub active: bool,
    /// Client process id (from SO_PEERCRED) so enzimos-mobile can freeze/thaw background apps
    #[serde(default)]
    pub pid: i32,
    /// Shown on the desktop (desktop mode, forwarded into the nested compositor): in use, never
    /// to be suspended
    #[serde(default)]
    pub on_desktop: bool,
    /// Hibernated app kept as a snapshot card (no live window / process)
    #[serde(default)]
    pub ghost: bool,
    /// Virtual-size factor the app is rendered at (1 = native, >1 = scaled down)
    #[serde(default = "default_scale")]
    pub scale: f32,
    /// Scale was picked automatically (no user override)
    #[serde(default)]
    pub scale_auto: bool,
    /// The app has drawn its first frame (the launch screen can give way)
    #[serde(default = "default_drawn")]
    pub drawn: bool,
}

pub(crate) fn default_scale() -> f32 {
    1.0
}

pub(crate) fn default_drawn() -> bool {
    true
}

fn default_true_intent() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationItem {
    pub app: String,
    pub title: String,
    pub text: String,
    /// Post time (unix seconds); 0 when unknown (dumpsys fallback)
    #[serde(default)]
    pub when: u64,
    /// Android StatusBarNotification key ("" from the dumpsys fallback)
    #[serde(default)]
    pub key: String,
    /// The user can dismiss it on Android (not ongoing / foreground-service)
    #[serde(default)]
    pub clearable: bool,
    /// The Android package ("" from older compositors: see `NotificationItem::package`)
    #[serde(default)]
    pub pkg: String,
    /// The app's label as Android names it ("" from older compositors)
    #[serde(default)]
    pub app_label: String,
    /// Its channel (Android's category for it) and the channel's name
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub channel_name: String,
    /// Android's importance: 1 min, 2 low (silent), 3 default, 4 high; 0 unknown
    #[serde(default)]
    pub importance: i32,
    #[serde(default)]
    pub progress: Option<u8>,
    /// A tap has something to open (its content intent)
    #[serde(default = "default_true_intent")]
    pub has_intent: bool,
    /// Its buttons (Reply, Mark as read …), as the listener sends them
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<NotifAction>,
}

/// One of an Android notification's buttons; `reply` ones take text (RemoteInput)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotifAction {
    pub index: i32,
    pub title: String,
    #[serde(default)]
    pub reply: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CallLogEntry {
    pub number: String,
    pub name: String,
    pub call_type: String,
    pub date: String,
    pub duration: String,
    /// Android's number presentation: 1 allowed, 2 withheld, 3 unknown, 4 payphone
    #[serde(default = "presentation_allowed")]
    pub presentation: i32,
    /// An Android app's call (WhatsApp…): the app's name and package (EnzCallLog), "" otherwise
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_package: String,
}

pub(crate) fn presentation_allowed() -> i32 {
    1
}

/// An active SIM (for picking which one sends a text)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SimEntry {
    pub sub_id: i32,
    pub name: String,
    pub slot: i32,
    pub default_sms: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SmsEntry {
    pub address: String,
    pub body: String,
    pub date: String,
    pub incoming: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContactEntry {
    pub name: String,
    pub number: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DetailEntry {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BtDeviceEntry {
    pub name: String,
    pub kind: String,
    pub connected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WifiNetworkEntry {
    pub ssid: String,
    pub rssi: i32,
    pub secured: bool,
}

#[derive(Debug, Clone)]
pub enum WmCommand {
    /// Text copied on the Android side: becomes the Wayland clipboard
    SetClipboardText(String),
    Home,
    Back,
    Focus(u32),
    Close(u32),
    CloseActive,
    Key { keycode: u32, shift: bool },
    /// Text the keyboard types as text (emoji, accented letters): committed to the focused
    /// app's active text field (text-input-v3), which key codes cannot spell
    CommitText(String),
    /// The keyboard replaces the word before the cursor (autocorrect, a suggestion): `delete`
    /// characters back with Backspace (every toolkit takes it), then `text` committed
    ReplaceText { delete: u32, text: String },
    ShadeOpen,
    ShadeClose,
    DrawerOpen,
    DrawerClose,
    /// Keyboard slide target: up (true) / away (false)
    OskSlide(bool),
    SetHomeGestures(bool),
    BannerGeometry(i32, i32, i32),
    /// Drags up closing the shade start below this y (logical px)
    /// (dismiss-from y, the shade has Control / Notifications tabs)
    SetShadeDismissFrom(f32, bool),
    /// Rects (dp) on the Home Screen where vertical swipes belong to the shell (Smart Stacks)
    SetHomeExclusions(Vec<(f32, f32, f32, f32)>),
    Relayout,
    /// Take a screenshot on the next frame (`SCREENSHOT_REQUESTED` is already set)
    Screenshot,
    SwitcherOpen,
    SwitcherClose,
    SwitcherToggle,
    Hibernate { id: u32, key: String },
    /// Save the window's last screen to disk (it stays a live window)
    PersistSnapshot { id: u32, key: String },
    SetAppScale { app_id: String, scale: f32 },
    /// The phone's output scale: 0 Auto (Android's density), 2–4 (display_scale.rs)
    SetDisplayScale(i32),
    LaunchOrigin { x: f32, y: f32, w: f32, h: f32 },
    /// A cold start: grow a launch screen of this colour out of the icon (`AppState::launch_card`)
    LaunchCard { x: f32, y: f32, w: f32, h: f32, r: f32, g: f32, b: f32 },
    /// The shell's own launch screen is on screen (or it was dropped): the card can go
    LaunchCardShown,
    /// Show an Android app in the shell's frame (content rect, Home-local dp); starts it if needed
    AndroidOpen { component: String, x: f32, y: f32, w: f32, h: f32 },
    /// The frame is gone from screen (the app keeps running)
    AndroidHide,
    /// A tapped Android notification: open it on its app's display (`android_apps::open_notification`)
    AndroidNotifOpen { key: String },
    /// A link for the Android app the shell's frame is opening (`android_apps::open_uri`)
    AndroidOpenUri { package: String, uri: String },
    /// Something shared with the Android app the shell's frame is opening (`android_apps::share`):
    /// EnzShare's `share.send` request, without its display
    AndroidShare { package: String, request: String },
    /// Close the Android app (its virtual display goes away)
    AndroidStop,
    AndroidEmpty { display: i32 },
    /// Android key (KEYCODE_*) to the app, e.g. 4 = Back
    AndroidKey(i32),
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HardwareState {
    /// DST-aware UTC offset in seconds, Android zone id, 24h preference, locale tag
    #[serde(default)]
    pub utc_offset_sec: i32,
    #[serde(default)]
    #[serde(serialize_with = "super::demo::serialize_timezone")]
    pub timezone: String,
    pub time_24h: bool,
    #[serde(default)]
    pub locale: String,
    #[serde(rename = "type")]
    pub msg_type: &'static str,
    pub battery_level: i32,
    pub battery_charging: bool,
    pub wifi_enabled: bool,
    pub wifi_connected: bool,
    #[serde(serialize_with = "super::demo::serialize_ssid")]
    pub wifi_ssid: Option<String>,
    pub wifi_rssi: Option<i32>,
    pub bluetooth_enabled: bool,
    pub bluetooth_connected: bool,
    #[serde(serialize_with = "super::demo::serialize_bt_device")]
    pub bluetooth_device: Option<String>,
    pub flashlight_on: bool,
    pub flashlight_available: bool,
    pub auto_rotate: bool,
    pub airplane_mode: bool,
    pub brightness: f32,
    pub auto_brightness: bool,
    pub cutout_top: i32,
    pub cutout_rect: [i32; 4],
    pub media_volume: i32,
    pub ring_volume: i32,
    pub alarm_volume: i32,
    pub notification_volume: i32,
    /// The voice call's volume (in a call)
    pub call_volume: i32,
    /// The stream the volume keys changed last ("media", "ring", "call", "silenced"): the HUD's
    pub volume_stream: String,
    pub ringer_mode: String,
    pub dnd_enabled: bool,
    pub night_light: bool,
    pub night_light_temp: i32,
    pub night_light_min: i32,
    pub night_light_max: i32,
    /// Android's own dark theme (Configuration.uiMode night)
    pub android_dark: bool,
    pub mobile_data_enabled: bool,
    pub screen_timeout_sec: i32,
    pub android_version: String,
    pub device_model: String,
    pub call_state: String,
    pub call_number: String,
    pub call_name: String,
    pub call_muted: bool,
    pub call_speaker: bool,
    /// The foreground call is on hold; hold / merge offered; audio on a Bluetooth headset
    #[serde(default)]
    pub call_held: bool,
    #[serde(default)]
    pub call_can_hold: bool,
    #[serde(default)]
    pub call_can_merge: bool,
    #[serde(default)]
    pub call_bluetooth: bool,
    /// An Android app's call (not the phone's): the app's name and package, its launcher
    /// component (its frame), how it rings ("telecom_app": through Telecom, self-managed;
    /// "notification": a call notification only) and that notification's key
    #[serde(default)]
    pub call_app: String,
    #[serde(default)]
    pub call_app_package: String,
    #[serde(default)]
    pub call_app_component: String,
    #[serde(default)]
    pub call_kind: String,
    #[serde(default)]
    pub call_notif_key: String,
    /// The other call (held, or waiting): its name / number and state ("" = none)
    #[serde(default)]
    pub call_other: String,
    #[serde(default)]
    pub call_other_state: String,
    /// When the foreground call connected (Unix ms; 0 = not yet / unknown)
    #[serde(default)]
    pub call_connected_ms: i64,
    /// The number's type for a contact ("Mobile", "Work"…) and the SIM it's on (dual SIM only)
    #[serde(default)]
    pub call_label: String,
    #[serde(default)]
    pub call_sim: String,
    /// (demo mode shows made-up ones: demo.rs)
    #[serde(serialize_with = "super::demo::serialize_notifications")]
    pub notifications: Vec<NotificationItem>,
    pub windows: Vec<WindowInfo>,
    pub biometric_available: bool,
    /// Android's user is still locked after a reboot (its credential storage closed): the shell's
    /// lock screen asks for Android's PIN (`UnlockAndroid`)
    #[serde(default)]
    pub android_user_locked: bool,
    /// Android apps using the camera / microphone / location right now (privacy indicators)
    #[serde(default)]
    pub privacy: Vec<PrivacyUse>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrivacyUse {
    /// "camera" | "mic" | "location"
    pub kind: String,
    pub package: String,
    pub app: String,
}

impl Default for HardwareState {
    fn default() -> Self {
        let bat = battery::read_battery_status();
        Self {
            utc_offset_sec: 0,
            timezone: String::new(),
            time_24h: true,
            locale: String::new(),
            msg_type: "state",
            battery_level: bat.level,
            battery_charging: bat.charging,
            wifi_enabled: false,
            wifi_connected: false,
            wifi_ssid: None,
            wifi_rssi: None,
            bluetooth_enabled: false,
            bluetooth_connected: false,
            bluetooth_device: None,
            flashlight_on: false,
            flashlight_available: true,
            auto_rotate: false,
            airplane_mode: false,
            brightness: 0.5,
            auto_brightness: false,
            cutout_top: CUTOUT_TOP_DP.load(Ordering::Relaxed),
            cutout_rect: [0, 0, 0, 0],
            media_volume: 60,
            ring_volume: 70,
            alarm_volume: 80,
            notification_volume: 70,
            call_volume: 70,
            volume_stream: "media".to_owned(),
            ringer_mode: "normal".to_owned(),
            dnd_enabled: false,
            night_light: false,
            night_light_temp: 2850,
            night_light_min: 2596,
            night_light_max: 4082,
            android_dark: true,
            mobile_data_enabled: true,
            screen_timeout_sec: 60,
            android_version: "15".to_owned(),
            device_model: String::new(),
            call_state: "idle".to_owned(),
            call_number: String::new(),
            call_name: String::new(),
            call_muted: false,
            call_speaker: false,
            call_held: false,
            call_can_hold: false,
            call_can_merge: false,
            call_bluetooth: false,
            call_app: String::new(),
            call_app_package: String::new(),
            call_app_component: String::new(),
            call_kind: String::new(),
            call_notif_key: String::new(),
            call_other: String::new(),
            call_other_state: String::new(),
            call_connected_ms: 0,
            call_label: String::new(),
            call_sim: String::new(),
            notifications: Vec::new(),
            windows: Vec::new(),
            biometric_available: false,
            android_user_locked: false,
            privacy: Vec::new(),
        }
    }
}

/// A secret from the shell (Android's PIN): never printed, not even in debug logs
#[derive(Deserialize)]
#[serde(transparent)]
pub(crate) struct Secret(pub(crate) String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub(crate) enum BridgeCommand {
    /// Opt in to broadcasts. `topics: ["phone"]` (the enzimos-phoned service layer): only the
    /// call state when it changes and the "sms_received" event, nothing else (no window /
    /// gesture / full-state traffic, so the service stays asleep while the phone is used)
    Subscribe {
        #[serde(default)]
        topics: Vec<String>,
    },
    GetState,
    SetWifi { enabled: bool },
    SetBluetooth { enabled: bool },
    SetFlashlight { enabled: bool },
    SetAutoRotate { enabled: bool },
    SetAirplaneMode { enabled: bool },
    SetBrightness { level: f32 },
    SetAutoBrightness { enabled: bool },
    SetVolume { stream: String, level: i32 },
    SetRingerMode { mode: String },
    SetDnd { enabled: bool },
    /// Android Night Light (night display): on/off + colour temperature in kelvin
    SetNightLight { enabled: bool, temperature: Option<i32> },
    SetMobileData { enabled: bool },
    /// Settings → Wi-Fi → the connected network → Privacy: a random MAC (Android's default) or the
    /// device's own on this saved network (Android reconnects to it)
    SetWifiMacRandom { ssid: String, random: bool },
    SetScreenTimeout { seconds: i32 },
    /// Settings → Display → 24-hour time: Android's time format (`time_12_24`), which the shell's
    /// clocks follow (`time_24h`)
    SetTime24h { enabled: bool },
    Haptic { ms: i32 },
    PlaceCall {
        number: String,
        /// SIM to call from (None: Android's default / the plain CALL intent)
        #[serde(default)]
        sub_id: Option<i32>,
    },
    /// SIMs & mobile network page: everything in one JSON object
    GetMobileInfo,
    /// Change one SIM / mobile setting (keys: see EnzPhone.set)
    SetSimSetting { sub_id: i32, key: String, value: String },
    SendSms {
        number: String,
        body: String,
        /// SIM subscription to send from (None: Android's default SMS SIM)
        #[serde(default)]
        sub_id: Option<i32>,
    },
    GetSims,
    /// Messages opened a conversation: its texts are read, its notification goes
    MarkSmsRead { address: String },
    GetCallLog,
    GetSmsList,
    GetContacts,
    GetWifiNetworks,
    /// Settings: the Android settings its pages show (`system_settings::KEYS`), build properties
    /// and NFC / Data Saver / refresh-rate states, answered as data items
    GetAndroidSettings,
    /// Settings: change one of those settings ("table/name"; checked against the list and kind)
    SetAndroidSetting { key: String, value: String },
    /// Settings: nfc / data_saver (on|off), location / auto_time / auto_time_zone (true|false),
    /// time_zone, notif_block / notif_allow (a package): `system_settings::action`
    AndroidSystemAction { action: String, value: String },
    GetBluetoothDevices,
    GetWifiDetails,
    WmHome,
    WmBack,
    /// The shell asks for a screenshot (its Control Center tile)
    Screenshot,
    WmFocus { id: u32 },
    WmClose { id: u32 },
    WmCloseActive,
    InputKey { keycode: u32, #[serde(default)] shift: bool },
    /// Type `text` into the focused app's text field (see `WmCommand::CommitText`)
    InputText { text: String },
    /// Replace the `delete` characters before the cursor with `text` (see `WmCommand::ReplaceText`)
    InputReplace { delete: u32, text: String },
    /// The keyboard opened: send the focused field's `text_context` now
    RequestTextContext,
    /// Keep the screen on (an app playing a video asked the shell), or let it time out again
    KeepScreenOn { on: bool },
    ShadeOpen,
    ShadeClose,
    DrawerOpen,
    DrawerClose,
    SetHomeGestures { enabled: bool },
    BannerGeometry { x: i32, y: i32, height: i32 },
    SetShadeDismissFrom {
        y: f32,
        #[serde(default)]
        tabs: bool,
    },
    SetHomeExclusions { rects: Vec<(f32, f32, f32, f32)> },
    SwitcherOpen,
    SwitcherClose,
    SwitcherToggle,
    HibernateApp { id: u32, key: String },
    PersistSnapshot { id: u32, key: String },
    /// Cancel one Android notification (by StatusBarNotification key)
    DismissAndroidNotification { key: String },
    /// Clear all clearable Android notifications
    ClearAndroidNotifications,
    /// Android battery saver (only takes effect when unplugged)
    SetBatterySaver { enabled: bool },
    SetReduceMotion { enabled: bool },
    /// The shell's style (Classic, Frame) and the Frame style's bands (logical px)
    SetShellStyle { style: String, top: f64, side: f64, bottom: f64, radius: f64 },
    SetGlass {
        blur: f32,
        #[serde(default)]
        refraction: f32,
        #[serde(default)]
        edge: f32,
        #[serde(default)]
        dispersion: f32,
        #[serde(default)]
        depth: f32,
    },
    SetAppScale { app_id: String, scale: f32 },
    /// The phone's output scale: 0 Auto, 2–4
    SetDisplayScale { scale: i32 },
    LaunchOrigin { x: f32, y: f32, w: f32, h: f32 },
    LaunchCard { x: f32, y: f32, w: f32, h: f32, r: f32, g: f32, b: f32 },
    LaunchCardShown,
    /// App Link (Android apps in windows on a PC, `AppStream.java`) on / off; `reset` makes a new
    /// pairing code (the server restarts with it)
    SetAppLink { enabled: bool, #[serde(default)] reset: bool },
    /// Desktop mode on a DisplayLink dock (on by default)
    SetDesktopMode { enabled: bool },
    /// The shell has drawn its lock screen after `screen_locked`: lift the black veil
    LockFrameReady,
    Keyguard { locked: bool },
    /// Slide the keyboard away (the shell closes it after) / back up
    OskSlide { up: bool },
    /// Text the shell copies (a notification's one-time code): the compositor's clipboard, as a
    /// copy in an app would be (the shell's panels hold no keyboard focus to set it themselves)
    SetClipboard { text: String },
    /// Screen off / on iris animations
    SetScreenAnim { off: bool, on: bool },
    RequestBiometricAuth,
    /// Stop listening for a fingerprint (unlocked by PIN)
    CancelBiometricAuth,
    OpenBiometricEnroll,
    /// Settings → Fingerprints: the enrolled prints (data reply, kind "fingerprints")
    GetFingerprints,
    /// The fingerprint sensor's type and place (data reply, kind "fingerprint_sensor": none or one)
    GetFingerprintSensor,
    /// A finger on (`down`) or off an under-display sensor, in the panel's pixels
    FingerprintTouch { down: bool, x: f32, y: f32, size: f32 },
    /// The answer to an Android app's BiometricPrompt (the shell draws it): cancel | negative |
    /// confirm | usepin | pin <digits>
    AndroidPromptAnswer { answer: Secret },
    FingerprintRename { id: i32, name: String },
    FingerprintRemove { id: i32 },
    /// Add a print; `pin` is Android's own lock PIN (it guards enrollment). Progress comes back as
    /// `fp_enroll:*` gestures
    FingerprintEnroll { pin: Secret },
    FingerprintEnrollCancel,
    /// Unlock Android's user with its PIN (after a reboot); the answer comes back as an
    /// `android_unlock:<ok | wrongpin <ms> | err …>` gesture
    UnlockAndroid { pin: Secret },
    /// Settings → Security → Android screen lock: what Android's lock is, as an
    /// `android_lock:status <none | pin | pattern | password>` gesture
    AndroidLockStatus,
    /// Remove Android's screen-lock PIN (checked first); the answer comes back as an
    /// `android_lock:<ok | wrongpin <ms> | notpin | err …>` gesture
    ClearAndroidPin { pin: Secret },
    /// Set Android's screen-lock PIN (only while it has none); answered by an
    /// `android_lock:<ok | notnone | err …>` gesture
    SetAndroidPin { pin: Secret },
    /// Change Android's screen-lock PIN in place (the current one checked first; fingerprints
    /// stay); answered by an `android_lock:<ok | wrongpin <ms> | notpin | err …>` gesture
    ChangeAndroidPin { old: Secret, new: Secret },
    CallAnswer,
    CallHangup,
    CallSetMute { muted: bool },
    CallSetSpeaker { speaker: bool },
    CallDtmf { digit: String },
    /// Demo mode (`tools/dev/demo.sh data`): the made-up data changed; texts and notifications are
    /// announced again as if a text had come in
    DemoRefresh,
    /// Dev: the call screen with no real call (`tools/dev/bridge.sh`); the optional fields preview
    /// a second call, the number type, the SIM and Hold
    SimulateIncomingCall {
        number: String,
        name: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        sim: String,
        #[serde(default)]
        other: String,
        #[serde(default)]
        other_state: String,
        #[serde(default)]
        can_hold: bool,
    },
    /// Android apps with a launcher icon (label, component, icon path in the chroot)
    GetAndroidApps,
    /// App Library list scrolled to its very top (or not)
    SetDrawerAtTop { at_top: bool },
    /// Apps stop above the nav bar (3-button navigation) or run to the bottom edge (gestures)
    SetNavReserved { reserved: bool },
    /// Settings app → shell: relayed to every client as gesture `shell_action:<action>`
    /// Open the Messages app at a conversation ("": a new message); from the phone service
    OpenMessages { number: String },
    /// Phone services request for Android (EnzServices); reply kind "service"
    Service { request: serde_json::Value },
    ShellAction { action: String },
    AndroidOpen { component: String, x: f32, y: f32, w: f32, h: f32 },
    AndroidHide,
    /// A tapped Android notification: open it on its app's display (`android_apps::open_notification`)
    AndroidNotifOpen { key: String },
    /// A link for the Android app the shell's frame is opening (`android_apps::open_uri`)
    AndroidOpenUri { package: String, uri: String },
    /// Something shared with the Android app the shell's frame is opening (`android_apps::share`)
    AndroidShare { package: String, request: String },
    /// A Linux app opened a link an Android app takes (phone service `dev.enzim.Phone1.AndroidApps`):
    /// the shell opens that app's frame and hands the link on (`AndroidOpenUri`)
    OpenAndroidLink { component: String, uri: String },
    AndroidStop,
    AndroidKey { code: i32 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AndroidAppEntry {
    pub label: String,
    pub component: String,
    pub icon: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct AckMessage {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct DataResponse<T: Serialize> {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) kind: &'static str,
    pub(crate) items: Vec<T>,
}
