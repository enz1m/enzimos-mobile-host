//! The phone side of App Link (`AppStream.java` on the phone): pairing, discovery, the app list
//! and one app's stream connection. Port 47870, JSON lines; the stream is
//! `[u32 length][u8 kind][payload]` packets (kind 1 = H.264, 2 = JSON such as `{"size":[w,h]}`).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const PORT: u16 = 47870;

/// `~/.config/enzim-applink.json`: the paired phone and per-app UI zoom
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub zoom: std::collections::BTreeMap<String, f32>,
}

fn config_path() -> std::path::PathBuf {
    dirs::config_dir().unwrap_or_else(|| ".".into()).join("enzim-applink.json")
}

impl Config {
    pub fn load() -> Self {
        // (the file's name before the app took its enzim- name, until it is saved again)
        let old = dirs::config_dir().unwrap_or_else(|| ".".into()).join("enz-applink.json");
        std::fs::read_to_string(config_path())
            .or_else(|_| std::fs::read_to_string(old))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        use std::os::unix::fs::PermissionsExt;
        let path = config_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if let Ok(json) = serde_json::to_string_pretty(self)
            && std::fs::write(&tmp, json).is_ok()
        {
            // the pairing code: only this user
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    pub fn paired(&self) -> bool {
        !self.host.is_empty() && !self.token.is_empty()
    }
}

/// An app on the phone
#[derive(Debug, Clone, Deserialize)]
pub struct PhoneApp {
    pub label: String,
    pub component: String,
    /// PNG, base64
    #[serde(default)]
    pub icon: String,
}

fn connect(host: &str, timeout: Duration) -> std::io::Result<TcpStream> {
    let addr: SocketAddr = (host, PORT)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::other("no such address"))?;
    let s = TcpStream::connect_timeout(&addr, timeout)?;
    s.set_nodelay(true)?;
    Ok(s)
}

/// One request, one JSON reply
pub fn request(host: &str, req: serde_json::Value, timeout: Duration) -> Result<serde_json::Value, String> {
    let mut s = connect(host, timeout).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(timeout)).ok();
    s.write_all(format!("{req}\n").as_bytes()).map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&line).map_err(|_| "the phone gave no answer".to_owned())?;
    if v.get("ok").and_then(|o| o.as_bool()) == Some(true) {
        Ok(v)
    } else {
        Err(v.get("error").and_then(|e| e.as_str()).unwrap_or("refused").to_owned())
    }
}

/// Check a pairing code; the phone's name
pub fn hello(host: &str, token: &str) -> Result<String, String> {
    let v = request(host, serde_json::json!({"op": "hello", "token": token}), Duration::from_secs(6))?;
    Ok(v.get("name").and_then(|n| n.as_str()).unwrap_or("Phone").to_owned())
}

pub fn list(host: &str, token: &str) -> Result<Vec<PhoneApp>, String> {
    let v = request(host, serde_json::json!({"op": "list", "token": token}), Duration::from_secs(15))?;
    let mut apps: Vec<PhoneApp> = serde_json::from_value(v.get("apps").cloned().unwrap_or_default()).map_err(|e| e.to_string())?;
    apps.sort_by_key(|a| a.label.to_lowercase());
    Ok(apps)
}

/// Phones answering on the LAN (broadcast, and the last known address): (address, model)
pub fn discover(last: &str) -> Vec<(String, String)> {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { return Vec::new() };
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(300)));
    let mut targets = vec!["255.255.255.255".to_owned()];
    if !last.is_empty() {
        targets.push(last.to_owned());
    }
    let mut found: Vec<(String, String)> = Vec::new();
    let end = Instant::now() + Duration::from_millis(1500);
    let mut buf = [0u8; 256];
    while Instant::now() < end {
        for t in &targets {
            let _ = sock.send_to(b"ENZ-APPLINK?", (t.as_str(), PORT));
        }
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            let msg = String::from_utf8_lossy(&buf[..n]).to_string();
            let mut it = msg.splitn(3, ' ');
            if it.next() == Some("ENZ-APPLINK") {
                let _port = it.next();
                let model = it.next().unwrap_or("Phone").to_owned();
                let ip = from.ip().to_string();
                if !found.iter().any(|(a, _)| *a == ip) {
                    found.push((ip, model));
                }
            }
        }
    }
    found
}

/// A packet of an app's stream
pub enum Packet {
    Video(Vec<u8>),
    Size(u32, u32),
}

/// One app's stream: the write half (input, resizes) and a reader of packets
pub struct Stream {
    out: TcpStream,
}

impl Stream {
    /// Open `component` at `w`×`h` pixels, `dpi`: the reader runs `on_packet` until the stream ends
    pub fn open(
        host: &str,
        token: &str,
        component: &str,
        (w, h, dpi): (u32, u32, u32),
        mut on_packet: impl FnMut(Packet) + Send + 'static,
        on_end: impl FnOnce(String) + Send + 'static,
    ) -> Result<Self, String> {
        let mut s = connect(host, Duration::from_secs(8)).map_err(|e| e.to_string())?;
        let req = serde_json::json!({"op": "open", "token": token, "component": component, "w": w, "h": h, "dpi": dpi});
        s.write_all(format!("{req}\n").as_bytes()).map_err(|e| e.to_string())?;
        s.set_read_timeout(Some(Duration::from_secs(15))).ok();
        let mut reader = BufReader::with_capacity(1 << 18, s.try_clone().map_err(|e| e.to_string())?);
        let mut line = String::new();
        reader.read_line(&mut line).map_err(|e| e.to_string())?;
        let v: serde_json::Value = serde_json::from_str(&line).map_err(|_| "the phone gave no answer".to_owned())?;
        if v.get("ok").and_then(|o| o.as_bool()) != Some(true) {
            return Err(v.get("error").and_then(|e| e.as_str()).unwrap_or("refused").to_owned());
        }
        // a quiet app sends nothing for a while: no read timeout on the stream itself
        s.set_read_timeout(None).ok();
        std::thread::Builder::new()
            .name("applink-read".into())
            .spawn(move || {
                let mut hdr = [0u8; 5];
                let why = loop {
                    if let Err(e) = reader.read_exact(&mut hdr) {
                        break if e.kind() == std::io::ErrorKind::UnexpectedEof { "The phone closed the app".to_owned() } else { e.to_string() };
                    }
                    let n = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                    if n > 64 << 20 {
                        break "bad packet".to_owned();
                    }
                    let mut data = vec![0u8; n];
                    if let Err(e) = reader.read_exact(&mut data) {
                        break e.to_string();
                    }
                    match hdr[4] {
                        1 => on_packet(Packet::Video(data)),
                        2 => {
                            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&data)
                                && let Some(sz) = v.get("size").and_then(|s| s.as_array())
                                && sz.len() == 2
                            {
                                on_packet(Packet::Size(
                                    sz[0].as_u64().unwrap_or(0) as u32,
                                    sz[1].as_u64().unwrap_or(0) as u32,
                                ));
                            }
                        }
                        _ => {}
                    }
                };
                on_end(why);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { out: s })
    }

    pub fn send(&mut self, msg: serde_json::Value) {
        let _ = self.out.write_all(format!("{msg}\n").as_bytes());
    }

    pub fn close(&mut self) {
        let _ = self.out.shutdown(std::net::Shutdown::Both);
    }
}
