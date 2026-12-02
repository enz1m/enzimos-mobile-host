//! On-disk app snapshots ("last screen" of background apps), so the app switcher keeps its
//! cards across a compositor restart / reboot like iOS. One file per app launch key:
//! `ENZS1\n` + JSON meta line + `\n` + raw RGBA pixels.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

const DIR: &str = "/data/user_de/0/com.example.compositorapp/files/shared/snapshots";
const MAGIC: &[u8] = b"ENZS1\n";
const KEEP: usize = 6;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotMeta {
    pub key: String,
    pub app_id: String,
    pub title: String,
    /// Logical window size
    pub w: f64,
    pub h: f64,
    /// Pixel size of the stored image
    pub px_w: i32,
    pub px_h: i32,
    pub flipped: bool,
    pub ts: u64,
}

fn file_for(key: &str) -> PathBuf {
    let safe: String = key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
        .collect();
    PathBuf::from(DIR).join(format!("{safe}.snap"))
}

pub fn save(meta: &SnapshotMeta, rgba: &[u8]) {
    let _ = std::fs::create_dir_all(DIR);
    let Ok(json) = serde_json::to_vec(meta) else { return };
    let mut buf = Vec::with_capacity(MAGIC.len() + json.len() + 1 + rgba.len());
    buf.extend_from_slice(MAGIC);
    buf.extend_from_slice(&json);
    buf.push(b'\n');
    buf.extend_from_slice(rgba);
    let path = file_for(&meta.key);
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, &buf).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
        log::info!("Snapshot persisted for {} ({}x{})", meta.key, meta.px_w, meta.px_h);
    }
    prune();
}

pub fn delete(key: &str) {
    let _ = std::fs::remove_file(file_for(key));
}

/// Forget the saved last screen(s) of an app that was closed (by the user or by itself)
pub fn delete_by_app_id(app_id: &str) {
    if app_id.is_empty() {
        return;
    }
    let Ok(rd) = std::fs::read_dir(DIR) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().map(|x| x != "snap").unwrap_or(true) {
            continue;
        }
        // Only the header is needed: MAGIC + one JSON line
        let Ok(f) = std::fs::File::open(&p) else { continue };
        let mut head = Vec::new();
        use std::io::Read;
        let _ = f.take(4096).read_to_end(&mut head);
        if !head.starts_with(MAGIC) {
            continue;
        }
        let rest = &head[MAGIC.len()..];
        let Some(nl) = rest.iter().position(|b| *b == b'\n') else { continue };
        if let Ok(meta) = serde_json::from_slice::<SnapshotMeta>(&rest[..nl]) {
            if meta.app_id == app_id {
                let _ = std::fs::remove_file(&p);
                log::info!("Snapshot of closed app {} removed", meta.key);
            }
        }
    }
}

/// Keep only the newest KEEP files
fn prune() {
    let Ok(rd) = std::fs::read_dir(DIR) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().extension().map(|x| x == "snap").unwrap_or(false))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in files.into_iter().skip(KEEP) {
        let _ = std::fs::remove_file(p);
    }
}

/// All stored snapshots, newest first
pub fn load_all() -> Vec<(SnapshotMeta, Vec<u8>)> {
    let Ok(rd) = std::fs::read_dir(DIR) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().map(|x| x != "snap").unwrap_or(true) {
            continue;
        }
        let Ok(data) = std::fs::read(&p) else { continue };
        if !data.starts_with(MAGIC) {
            continue;
        }
        let rest = &data[MAGIC.len()..];
        let Some(nl) = rest.iter().position(|b| *b == b'\n') else { continue };
        let Ok(meta) = serde_json::from_slice::<SnapshotMeta>(&rest[..nl]) else { continue };
        let pixels = rest[nl + 1..].to_vec();
        if pixels.len() != (meta.px_w as usize) * (meta.px_h as usize) * 4 {
            continue;
        }
        out.push((meta, pixels));
    }
    out.sort_by(|a, b| b.0.ts.cmp(&a.0.ts));
    out.truncate(KEEP);
    out
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
