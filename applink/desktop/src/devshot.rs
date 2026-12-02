//! Developer self-test (not used normally): with `ENZ_APPLINK_SHOT=<dir>` the windows run a short
//! script and save their own window contents as `<dir>/<name>-<w>x<h>.rgba` (iced screenshots: the
//! rest of the desktop is never captured), then quit.

use std::time::Instant;

pub fn dir() -> Option<std::path::PathBuf> {
    std::env::var_os("ENZ_APPLINK_SHOT").map(Into::into)
}

/// Save this window's contents now
pub fn shot<M: Send + 'static>(name: &'static str) -> iced::Task<M> {
    let Some(dir) = dir() else { return iced::Task::none() };
    iced::window::latest()
        .then(|id| id.map_or_else(iced::Task::none, iced::window::screenshot))
        .then(move |s| {
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join(format!("{name}-{}x{}.rgba", s.size.width, s.size.height));
            let _ = std::fs::write(&path, &s.rgba[..]);
            eprintln!("applink: shot {}", path.display());
            iced::Task::none()
        })
}

/// Seconds since the script started
pub struct Clock(pub Instant, pub usize);

impl Clock {
    pub fn new() -> Self {
        Self(Instant::now(), 0)
    }
    /// The next step's index once its time (in seconds) has come
    pub fn due(&mut self, times: &[f32]) -> Option<usize> {
        let t = self.0.elapsed().as_secs_f32();
        let i = self.1;
        (i < times.len() && t >= times[i]).then(|| {
            self.1 += 1;
            i
        })
    }
}
