//! Compositor-owned clipboard (what iOS / Android do system-wide, and what clipboard managers
//! like wl-clip-persist do on desktops): when an app copies text, the compositor reads it once
//! while the app is still in front and then offers it itself. Pasting therefore works after the
//! source app was suspended (SIGSTOP), hibernated or closed — a frozen source would otherwise
//! hang every paste.

use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};

/// Text types we capture, best first; we re-offer all of them
pub const TEXT_MIMES: [&str; 5] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "TEXT", "STRING"];
const MAX_BYTES: usize = 4 * 1024 * 1024;

const HTML: &str = "text/html";

/// What the compositor holds: plain text, plus HTML when the app offered it (keeps formatting
/// when pasting into rich editors)
#[derive(Debug)]
pub struct ClipData {
    pub text: Vec<u8>,
    pub html: Option<Vec<u8>>,
}

impl ClipData {
    pub fn text(text: Vec<u8>) -> Self {
        Self { text, html: None }
    }

    /// Mime types we offer for it
    pub fn mimes(&self) -> Vec<String> {
        let mut m: Vec<String> = TEXT_MIMES.iter().map(|m| m.to_string()).collect();
        if self.html.is_some() {
            m.insert(0, HTML.to_owned());
        }
        m
    }

    fn bytes_for(&self, mime: &str) -> &[u8] {
        match (&self.html, mime) {
            (Some(h), HTML) => h,
            _ => &self.text,
        }
    }
}

type Part = (u64, u8, Option<Vec<u8>>);

#[derive(Default)]
pub struct Clipboard {
    /// (text mime, html mime) of a selection a client just set (requested after dispatch,
    /// when it's current)
    pub pending: Option<(String, Option<String>)>,
    generation: u64,
    want_html: bool,
    /// Parts received for the current generation: Some(None) = that part failed
    got_text: Option<Option<Vec<u8>>>,
    got_html: Option<Option<Vec<u8>>>,
    channel: Option<(Sender<Part>, Receiver<Part>)>,
    /// The selection being captured was set on the `forward` seat (an app on the desktop)
    pub from_forward: bool,
    /// What the compositor offers now (handed to the desktop when forwarding starts)
    pub current: Option<Arc<ClipData>>,
}

/// Text (and HTML) mimes to capture from a client selection
pub fn pick_mimes(mimes: &[String]) -> Option<(String, Option<String>)> {
    let text = pick_text_mime(mimes)?;
    let html = mimes.iter().any(|m| m == HTML).then(|| HTML.to_owned());
    Some((text, html))
}

/// Best text mime offered by a client selection — `None` when the copy carries something we
/// can't re-offer faithfully (files from a file manager offer text/uri-list *and* a text/plain
/// path; images may add a text fallback): those stay owned by the app, else pasting files would
/// paste their paths instead
pub fn pick_text_mime(mimes: &[String]) -> Option<String> {
    let non_text = mimes.iter().any(|m| {
        m == "text/uri-list"
            || m.starts_with("image/")
            || m.starts_with("x-special/")
            || m.starts_with("application/x-kde-cutselection")
            || m.starts_with("application/vnd.portal.")
    });
    if non_text {
        return None;
    }
    TEXT_MIMES.iter().find(|m| mimes.iter().any(|x| x == *m)).map(|m| m.to_string())
}

#[cfg(test)]
mod tests {
    use super::pick_text_mime;
    fn v(x: &[&str]) -> Vec<String> {
        x.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn text_is_captured_files_are_not() {
        assert_eq!(pick_text_mime(&v(&["text/plain;charset=utf-8", "UTF8_STRING"])).as_deref(), Some("text/plain;charset=utf-8"));
        assert_eq!(pick_text_mime(&v(&["text/html", "text/plain"])).as_deref(), Some("text/plain"));
        assert_eq!(pick_text_mime(&v(&["text/uri-list", "text/plain;charset=utf-8"])), None);
        assert_eq!(pick_text_mime(&v(&["image/png", "text/plain"])), None);
        assert_eq!(pick_text_mime(&v(&["application/x-foo"])), None);
        assert_eq!(super::pick_mimes(&v(&["text/html", "text/plain"])), Some(("text/plain".into(), Some("text/html".into()))));
        assert_eq!(super::pick_mimes(&v(&["UTF8_STRING"])), Some(("UTF8_STRING".into(), None)));
    }
}

pub(crate) fn pipe() -> Option<(OwnedFd, OwnedFd)> {
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return None;
    }
    Some(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

impl Clipboard {
    fn chan(&mut self) -> &(Sender<Part>, Receiver<Part>) {
        self.channel.get_or_insert_with(unbounded)
    }

    /// Start a new capture (the previous one, if still running, is ignored from now on)
    pub fn start(&mut self, want_html: bool) {
        self.generation += 1;
        self.want_html = want_html;
        self.got_text = None;
        self.got_html = None;
    }

    /// Pipe for one part (0 = text, 1 = html); returns the write end for the source app
    pub fn reader(&mut self, kind: u8) -> Option<OwnedFd> {
        let (r, w) = pipe()?;
        let gen = self.generation;
        let tx = self.chan().0.clone();
        std::thread::Builder::new()
            .name("clipboard-read".into())
            .spawn(move || {
                let data = read_all(r);
                let _ = tx.send((gen, kind, data));
                crate::hardware_bridge::wake_main();
            })
            .ok()?;
        Some(w)
    }

    /// A newer clipboard arrived from elsewhere: drop any capture still in flight
    pub fn invalidate(&mut self) {
        self.pending = None;
        self.start(false);
    }

    /// The newest capture, once its parts are in (HTML is optional: a failed HTML read still
    /// yields the text)
    pub fn take_captured(&mut self) -> Option<Arc<ClipData>> {
        let rx = self.chan().1.clone();
        while let Ok((gen, kind, data)) = rx.try_recv() {
            if gen != self.generation {
                continue;
            }
            if kind == 0 {
                self.got_text = Some(data);
            } else {
                self.got_html = Some(data);
            }
        }
        let html_done = !self.want_html || self.got_html.is_some();
        match &self.got_text {
            Some(Some(_)) if html_done => {
                let text = self.got_text.take().flatten()?;
                let html = self.got_html.take().flatten();
                Some(Arc::new(ClipData { text, html }))
            }
            Some(None) => {
                // The text part failed: nothing to hold
                self.got_text = None;
                self.got_html = None;
                None
            }
            _ => None,
        }
    }
}

/// Read a pipe to EOF; the writer closes its end when done. A hung (e.g. frozen) source gives
/// up after 3 s; empty or > 4 MB → None
pub(crate) fn read_all(r: OwnedFd) -> Option<Vec<u8>> {
    use std::os::fd::AsRawFd;
    let raw = r.as_raw_fd();
    let mut f = std::fs::File::from(r);
    let mut buf = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut chunk = [0u8; 16384];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        let mut pfd = libc::pollfd { fd: raw, events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut pfd, 1, left.as_millis() as i32) } <= 0 {
            return None;
        }
        match f.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_BYTES {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
    (!buf.is_empty()).then_some(buf)
}

/// Serve the stored clip to a pasting app (off the main thread: a slow reader can't stall us)
pub fn serve(data: Arc<ClipData>, mime: String, fd: OwnedFd) {
    let _ = std::thread::Builder::new().name("clipboard-write".into()).spawn(move || {
        use std::io::Write;
        let mut f = std::fs::File::from(fd);
        let _ = f.write_all(data.bytes_for(&mime));
    });
}
