//! Root commands (`su -c …`) started with `posix_spawnp` instead of `std::process::Command`.
//!
//! On Android, std's `Command` forks; in this many-threaded process a fork taken while another
//! thread held a lock (allocator, logging) left the child blocked on that lock before it could
//! `exec`, and the caller waited on it forever: the desktop-mode watcher froze that way. Bionic's
//! `posix_spawn` vforks (no fork handlers, nothing to deadlock on) only when asked to with
//! `POSIX_SPAWN_USEVFORK` once there are file actions: without it, it forked too, and the watcher
//! froze once more (2026-11-25, right after a compositor start).

use std::ffi::CString;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

// bionic's posix_spawn (the libc crate has no Android bindings): its file-actions and
// attribute types are opaque pointers
type FileActions = *mut libc::c_void;
type SpawnAttr = *mut libc::c_void;
/// bionic's <spawn.h>
const POSIX_SPAWN_USEVFORK: libc::c_short = 64;
extern "C" {
    static environ: *const *mut libc::c_char;
    fn posix_spawn_file_actions_init(fa: *mut FileActions) -> libc::c_int;
    fn posix_spawn_file_actions_destroy(fa: *mut FileActions) -> libc::c_int;
    fn posix_spawn_file_actions_addopen(
        fa: *mut FileActions,
        fd: libc::c_int,
        path: *const libc::c_char,
        flags: libc::c_int,
        mode: libc::mode_t,
    ) -> libc::c_int;
    fn posix_spawn_file_actions_adddup2(fa: *mut FileActions, fd: libc::c_int, new_fd: libc::c_int) -> libc::c_int;
    fn posix_spawnattr_init(attr: *mut SpawnAttr) -> libc::c_int;
    fn posix_spawnattr_setflags(attr: *mut SpawnAttr, flags: libc::c_short) -> libc::c_int;
    fn posix_spawnattr_destroy(attr: *mut SpawnAttr) -> libc::c_int;
    fn posix_spawnp(
        pid: *mut libc::pid_t,
        file: *const libc::c_char,
        fa: *const FileActions,
        attr: *const SpawnAttr,
        argv: *const *mut libc::c_char,
        envp: *const *mut libc::c_char,
    ) -> libc::c_int;
}

/// Start `su -c cmd` (vfork spawn): stdout into a pipe, stdin from a pipe when `stdin` (else
/// /dev/null), stderr discarded; the pid, stdin's write end and stdout's read end
fn spawn(cmd: &str, stdin: bool) -> Option<(libc::pid_t, Option<OwnedFd>, OwnedFd)> {
    let pipe = || -> Option<(OwnedFd, OwnedFd)> {
        let mut fds = [0i32; 2];
        // SAFETY: a fresh pipe; both ends are owned below
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return None;
        }
        // SAFETY: fresh descriptors from pipe2
        Some(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
    };
    let (out_read, out_write) = pipe()?;
    let input = if stdin { Some(pipe()?) } else { None };
    let prog = CString::new("su").ok()?;
    let args = [CString::new("su").ok()?, CString::new("-c").ok()?, CString::new(cmd).ok()?];
    let mut argv: Vec<*mut libc::c_char> = args.iter().map(|a| a.as_ptr() as *mut _).collect();
    argv.push(std::ptr::null_mut());
    let devnull = CString::new("/dev/null").ok()?;
    let mut pid: libc::pid_t = 0;
    // SAFETY: plain posix_spawn file actions on descriptors we own; destroyed below (the pipes are
    // close-on-exec: the child keeps only the ends dup'ed onto 0 / 1)
    let rc = unsafe {
        let mut fa: FileActions = std::ptr::null_mut();
        posix_spawn_file_actions_init(&mut fa);
        match &input {
            Some((read, _)) => posix_spawn_file_actions_adddup2(&mut fa, read.as_raw_fd(), 0),
            None => posix_spawn_file_actions_addopen(&mut fa, 0, devnull.as_ptr(), libc::O_RDONLY, 0),
        };
        posix_spawn_file_actions_adddup2(&mut fa, out_write.as_raw_fd(), 1);
        posix_spawn_file_actions_addopen(&mut fa, 2, devnull.as_ptr(), libc::O_WRONLY, 0);
        let mut attr: SpawnAttr = std::ptr::null_mut();
        posix_spawnattr_init(&mut attr);
        posix_spawnattr_setflags(&mut attr, POSIX_SPAWN_USEVFORK);
        let rc = posix_spawnp(&mut pid, prog.as_ptr(), &fa, &attr, argv.as_ptr(), environ);
        posix_spawnattr_destroy(&mut attr);
        posix_spawn_file_actions_destroy(&mut fa);
        rc
    };
    drop(out_write);
    if rc != 0 {
        log::warn!("su: posix_spawnp failed ({rc})");
        return None;
    }
    Some((pid, input.map(|(_, write)| write), out_read))
}

/// Run `cmd` as root and return its standard output (stderr discarded); None if it couldn't start
pub fn output(cmd: &str) -> Option<String> {
    let (pid, _, stdout) = spawn(cmd, false)?;
    let mut out = Vec::new();
    let _ = std::fs::File::from(stdout).read_to_end(&mut out);
    let mut status = 0;
    // SAFETY: reaping our own child
    unsafe { libc::waitpid(pid, &mut status, 0) };
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// A long-running root command with its stdin and stdout piped (for helpers that talk to us)
pub struct Child {
    pid: libc::pid_t,
    pub stdin: Option<std::fs::File>,
    pub stdout: Option<std::fs::File>,
}

impl Child {
    pub fn kill(&mut self) {
        // SAFETY: signalling our own child
        unsafe { libc::kill(self.pid, libc::SIGKILL) };
    }

    /// Whether it has exited (reaped then), without waiting
    pub fn try_wait(&mut self) -> bool {
        let mut status = 0;
        // SAFETY: reaping our own child, never blocking
        unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) == self.pid }
    }

    pub fn wait(&mut self) {
        let mut status = 0;
        // SAFETY: reaping our own child
        unsafe { libc::waitpid(self.pid, &mut status, 0) };
    }
}

/// Start `cmd` as root with piped stdin / stdout (stderr discarded)
pub fn spawn_piped(cmd: &str) -> Option<Child> {
    let (pid, stdin, stdout) = spawn(cmd, true)?;
    Some(Child { pid, stdin: stdin.map(std::fs::File::from), stdout: Some(std::fs::File::from(stdout)) })
}
