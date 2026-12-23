// SPDX-License-Identifier: GPL-3.0-only
//! What the lock and the login screen do before anything is typed in them.

/// No core dump, which would hold what was typed, and no reading of this
/// process's memory by other processes of the same user. A limit of 0 is not
/// enough where the kernel hands the dump to a program: it is the "not
/// dumpable" that stops that one. As lume-polkit-agent does.
pub fn no_dump() {
    let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: two plain system calls; `none` outlives the first.
    let (limit, dumpable) = unsafe {
        (libc::setrlimit(libc::RLIMIT_CORE, &none), libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0))
    };
    if limit != 0 || dumpable != 0 {
        eprintln!("could not keep this process out of core dumps");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn it_leaves_no_dump() {
        super::no_dump();
        // SAFETY: a plain system call, and one that fills `limit`.
        let (dumpable, limit) = unsafe {
            let mut limit = std::mem::zeroed::<libc::rlimit>();
            assert_eq!(libc::getrlimit(libc::RLIMIT_CORE, &mut limit), 0);
            (libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0), limit)
        };
        assert_eq!((dumpable, limit.rlim_cur, limit.rlim_max), (0, 0, 0));
    }
}
