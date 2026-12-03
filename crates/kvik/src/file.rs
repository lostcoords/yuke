//! The facts of file errors that `kvik:fs` gives, for a host that adds its own file natives with the same texts.

use std::fs;
use std::io;

use rustix::io::Errno;

/// The stable code and the description of `error`. The codes are the POSIX names that most runtimes give.
pub fn describe(error: &io::Error) -> (&'static str, String) {
    const CODES: &[(Errno, &str, &str)] = &[
        (Errno::NOENT, "ENOENT", "the path does not exist"),
        (Errno::EXIST, "EEXIST", "the path exists already"),
        (Errno::ACCESS, "EACCES", "the file system denied access to the path"),
        (
            Errno::PERM,
            "EPERM",
            "the file system does not permit the operation on the path",
        ),
        (Errno::NOTDIR, "ENOTDIR", "a part of the path is not a directory"),
        (Errno::ISDIR, "EISDIR", "the path is a directory"),
        (Errno::NOTEMPTY, "ENOTEMPTY", "the directory is not empty"),
        (Errno::XDEV, "EXDEV", "the paths are on different file systems"),
        (Errno::NOSPC, "ENOSPC", "the disk is full"),
        (Errno::ROFS, "EROFS", "the file system is read-only"),
        (Errno::LOOP, "ELOOP", "the path has too many symbolic links"),
        (Errno::NAMETOOLONG, "ENAMETOOLONG", "the path is too long"),
        (Errno::ILSEQ, "EILSEQ", "the bytes are not valid UTF-8"),
        (Errno::INVAL, "EINVAL", "the path names a special file"),
        (Errno::MFILE, "EMFILE", "the process has too many open files"),
        (Errno::NFILE, "ENFILE", "the system has too many open files"),
        (
            Errno::BUSY,
            "EBUSY",
            "a device or a resource that the path needs is busy",
        ),
        (
            Errno::TXTBSY,
            "ETXTBSY",
            "the system uses the file, for example as a running program",
        ),
        (Errno::FBIG, "EFBIG", "the file is too large"),
        (Errno::DQUOT, "EDQUOT", "the quota of the user on the disk is full"),
        (Errno::AGAIN, "EAGAIN", "the resource is not available now; try again"),
    ];
    let errno = Errno::from_io_error(error);
    match CODES.iter().find(|(known, _, _)| Some(*known) == errno) {
        Some((_, code, description)) => (code, (*description).to_owned()),
        None => ("EIO", format!("the file system reported a failure ({error})")),
    }
}

/// Refuse a directory with `EISDIR` and a special file with `EINVAL`. An open of a FIFO waits for its other end, so
/// the check comes before each open.
///
/// # Errors
///
/// Returns `EISDIR` for a directory and `EINVAL` for another kind that is not a file.
pub fn check_kind(kind: fs::FileType) -> io::Result<()> {
    if kind.is_dir() {
        Err(io::Error::from(Errno::ISDIR))
    } else if kind.is_file() {
        Ok(())
    } else {
        Err(io::Error::from(Errno::INVAL))
    }
}
