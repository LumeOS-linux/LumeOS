// SPDX-License-Identifier: GPL-3.0-only
//! `--ready-fd`: one `\n` once the compositor confirmed the lock.

pub struct ReadyFd(i32);

impl ReadyFd {
    /// Takes over `fd` and marks it close-on-exec so nothing this process
    /// starts can hold the pipe open.
    pub fn new(fd: i32) -> Self {
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
        Self(fd)
    }

    pub fn signal(self) {
        let fd = self.0;
        std::mem::forget(self);
        unsafe {
            let buf = b"\n";
            loop {
                let n = libc::write(fd, buf.as_ptr().cast(), 1);
                if n >= 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    break;
                }
            }
            libc::close(fd);
        }
    }
}

impl Drop for ReadyFd {
    /// Never signalled: close without writing, so the waiting side reads EOF
    /// (no confirmation) instead of hanging.
    fn drop(&mut self) {
        unsafe {
            libc::close(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipe() -> (i32, i32) {
        let mut fds = [0i32; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        (fds[0], fds[1])
    }

    fn read_all(fd: i32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = [0u8; 16];
        loop {
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
            out.extend_from_slice(&buf[..n as usize]);
        }
        unsafe { libc::close(fd) };
        out
    }

    #[test]
    fn signal_writes_one_newline_and_closes() {
        let (r, w) = pipe();
        ReadyFd::new(w).signal();
        assert_eq!(read_all(r), b"\n");
    }

    #[test]
    fn drop_closes_without_writing() {
        let (r, w) = pipe();
        drop(ReadyFd::new(w));
        assert_eq!(read_all(r), b"");
    }
}
