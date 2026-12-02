//! Live camera frames for Linux apps (org.enzim.Phone1.Camera.OpenStream).
//!
//! `camera.sock` next to the bridge socket (the chroot sees /androidcache/camera.sock). A client
//! (enzim-phoned, which then hands the connected socket to the app) sends one JSON line —
//! `{"id","width","height","fps","format"}` — and gets one JSON line back (`{"ok":true,"width",
//! "height","format","fps"}` or an error). Then frames follow until either side closes:
//!
//! ```text
//! u32 LE magic "ENZF" (0x465A4E45) · u32 LE payload length · u64 LE timestamp µs · payload
//! ```
//! A zero-length frame is a keep-alive (sent while the camera delivers nothing, so a
//! vanished client is noticed). The payload is I420 (Y, U, V planes, tightly packed) or a
//! JPEG. Frames the client can't keep up with are dropped, never queued up.
//!
//! One stream at a time; the camera is open only while it lasts.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::time::Duration;

use jni::JNIEnv;
use jni::objects::{JByteBuffer, JClass};
use jni::sys::{jint, jlong};

pub const CAMERA_SOCKET_PATH: &str = "/data/user_de/0/com.example.compositorapp/files/shared/camera.sock";
const MAGIC: u32 = 0x465A_4E45; // "ENZF"

/// Where JNI frames go (the current stream's writer), if a stream is on
static SINK: Mutex<Option<SyncSender<Vec<u8>>>> = Mutex::new(None);

pub fn start() {
    let _ = std::thread::Builder::new().name("camera-stream".into()).spawn(|| {
        let _ = std::fs::remove_file(CAMERA_SOCKET_PATH);
        let listener = match UnixListener::bind(CAMERA_SOCKET_PATH) {
            Ok(l) => l,
            Err(e) => {
                log::error!("camera stream socket: {e}");
                return;
            }
        };
        // its clients are root (enzim-phoned): no unprivileged process may watch the camera
        let _ = std::fs::set_permissions(CAMERA_SOCKET_PATH, std::fs::Permissions::from_mode(0o600));
        for conn in listener.incoming().flatten() {
            let _ = std::thread::Builder::new().name("camera-client".into()).spawn(move || serve(conn));
        }
    });
}

fn reply(mut s: &UnixStream, v: serde_json::Value) {
    let mut line = v.to_string();
    line.push('\n');
    let _ = s.write_all(line.as_bytes());
}

fn serve(conn: UnixStream) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(3)));
    let mut line = String::new();
    if BufReader::new(&conn).read_line(&mut line).is_err() {
        return;
    }
    let Ok(mut req) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
        reply(&conn, serde_json::json!({ "ok": false, "error": "bad request" }));
        return;
    };
    let (tx, rx) = sync_channel::<Vec<u8>>(2);
    {
        let Ok(mut sink) = SINK.lock() else { return };
        if sink.is_some() {
            reply(&conn, serde_json::json!({ "ok": false, "error": "the camera is streaming to another app" }));
            return;
        }
        *sink = Some(tx);
    }
    req["op"] = serde_json::json!("camera.stream_start");
    let started = crate::hardware_bridge::service_request(&req.to_string())
        .ok()
        .and_then(|r| serde_json::from_str::<serde_json::Value>(&r).ok())
        .unwrap_or_else(|| serde_json::json!({ "ok": false, "error": "phone side not ready" }));
    let ok = started.get("ok").and_then(|v| v.as_bool()) == Some(true);
    reply(&conn, started);
    if ok {
        let _ = conn.set_write_timeout(Some(Duration::from_secs(2)));
        pump(&conn, rx);
        let _ = crate::hardware_bridge::service_request(r#"{"op":"camera.stream_stop"}"#);
    }
    if let Ok(mut sink) = SINK.lock() {
        *sink = None;
    }
    let _ = conn.shutdown(std::net::Shutdown::Both);
}

/// Frames to the client until it goes away (a write fails)
fn pump(mut conn: &UnixStream, rx: Receiver<Vec<u8>>) {
    loop {
        let frame = match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(f) => f,
            Err(RecvTimeoutError::Timeout) => keepalive(),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if conn.write_all(&frame).is_err() {
            return;
        }
    }
}

fn header(len: u32, ts_us: u64) -> Vec<u8> {
    let mut v = Vec::with_capacity(16 + len as usize);
    v.extend_from_slice(&MAGIC.to_le_bytes());
    v.extend_from_slice(&len.to_le_bytes());
    v.extend_from_slice(&ts_us.to_le_bytes());
    v
}

fn keepalive() -> Vec<u8> {
    header(0, 0)
}

/// JNI: a camera frame (EnzCameraStream). Dropped when the client is behind.
#[no_mangle]
pub extern "C" fn Java_com_example_compositorapp_EnzCameraStream_onFrame(
    env: JNIEnv,
    _class: JClass,
    buf: JByteBuffer,
    len: jint,
    ts_us: jlong,
) {
    let Ok(sink) = SINK.lock() else { return };
    let Some(tx) = sink.as_ref() else { return };
    let Ok(ptr) = env.get_direct_buffer_address(&buf) else { return };
    let cap = env.get_direct_buffer_capacity(&buf).unwrap_or(0);
    let len = (len.max(0) as usize).min(cap);
    // SAFETY: a direct buffer of at least `len` bytes, alive for this call
    let data = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut frame = header(len as u32, ts_us.max(0) as u64);
    frame.extend_from_slice(data);
    match tx.try_send(frame) {
        Ok(()) | Err(TrySendError::Full(_)) => {}
        Err(TrySendError::Disconnected(_)) => {}
    }
}
