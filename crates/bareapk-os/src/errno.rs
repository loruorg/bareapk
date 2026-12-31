//! Linux error numbers, and the way from host errors to them.

use std::fmt;
use std::io;

/// A Linux `errno` value. It is the same number on every host.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Errno(i32);

pub type Result<T, E = Errno> = std::result::Result<T, E>;

macro_rules! errnos {
    ($($name:ident = $number:literal, $text:literal;)*) => {
        impl Errno {
            $(#[doc = $text] pub const $name: Errno = Errno($number);)*

            /// The symbolic name, for example `ENOENT`.
            pub fn name(self) -> &'static str {
                match self.0 { $($number => stringify!($name),)* _ => "EUNKNOWN" }
            }

            /// The text that `strerror` gives on Android.
            pub fn message(self) -> &'static str {
                match self.0 { $($number => $text,)* _ => "Unknown error" }
            }
        }
    };
}

errnos! {
    EPERM = 1, "Operation not permitted";
    ENOENT = 2, "No such file or directory";
    ESRCH = 3, "No such process";
    EINTR = 4, "Interrupted system call";
    EIO = 5, "I/O error";
    ENXIO = 6, "No such device or address";
    E2BIG = 7, "Argument list too long";
    ENOEXEC = 8, "Exec format error";
    EBADF = 9, "Bad file descriptor";
    ECHILD = 10, "No child processes";
    EAGAIN = 11, "Try again";
    ENOMEM = 12, "Out of memory";
    EACCES = 13, "Permission denied";
    EFAULT = 14, "Bad address";
    ENOTBLK = 15, "Block device required";
    EBUSY = 16, "Device or resource busy";
    EEXIST = 17, "File exists";
    EXDEV = 18, "Cross-device link";
    ENODEV = 19, "No such device";
    ENOTDIR = 20, "Not a directory";
    EISDIR = 21, "Is a directory";
    EINVAL = 22, "Invalid argument";
    ENFILE = 23, "File table overflow";
    EMFILE = 24, "Too many open files";
    ENOTTY = 25, "Inappropriate ioctl for device";
    ETXTBSY = 26, "Text file busy";
    EFBIG = 27, "File too large";
    ENOSPC = 28, "No space left on device";
    ESPIPE = 29, "Illegal seek";
    EROFS = 30, "Read-only file system";
    EMLINK = 31, "Too many links";
    EPIPE = 32, "Broken pipe";
    EDOM = 33, "Math argument out of domain of func";
    ERANGE = 34, "Math result not representable";
    EDEADLK = 35, "Resource deadlock would occur";
    ENAMETOOLONG = 36, "File name too long";
    ENOLCK = 37, "No record locks available";
    ENOSYS = 38, "Function not implemented";
    ENOTEMPTY = 39, "Directory not empty";
    ELOOP = 40, "Too many symbolic links encountered";
    ENOMSG = 42, "No message of desired type";
    ENODATA = 61, "No data available";
    ETIME = 62, "Timer expired";
    EPROTO = 71, "Protocol error";
    EBADMSG = 74, "Not a data message";
    EOVERFLOW = 75, "Value too large for defined data type";
    EILSEQ = 84, "Illegal byte sequence";
    ENOTSOCK = 88, "Socket operation on non-socket";
    EDESTADDRREQ = 89, "Destination address required";
    EMSGSIZE = 90, "Message too long";
    EPROTOTYPE = 91, "Protocol wrong type for socket";
    ENOPROTOOPT = 92, "Protocol not available";
    EPROTONOSUPPORT = 93, "Protocol not supported";
    ESOCKTNOSUPPORT = 94, "Socket type not supported";
    EOPNOTSUPP = 95, "Operation not supported on transport endpoint";
    EPFNOSUPPORT = 96, "Protocol family not supported";
    EAFNOSUPPORT = 97, "Address family not supported by protocol";
    EADDRINUSE = 98, "Address already in use";
    EADDRNOTAVAIL = 99, "Cannot assign requested address";
    ENETDOWN = 100, "Network is down";
    ENETUNREACH = 101, "Network is unreachable";
    ENETRESET = 102, "Network dropped connection because of reset";
    ECONNABORTED = 103, "Software caused connection abort";
    ECONNRESET = 104, "Connection reset by peer";
    ENOBUFS = 105, "No buffer space available";
    EISCONN = 106, "Transport endpoint is already connected";
    ENOTCONN = 107, "Transport endpoint is not connected";
    ESHUTDOWN = 108, "Cannot send after transport endpoint shutdown";
    ETIMEDOUT = 110, "Connection timed out";
    ECONNREFUSED = 111, "Connection refused";
    EHOSTDOWN = 112, "Host is down";
    EHOSTUNREACH = 113, "No route to host";
    EALREADY = 114, "Operation already in progress";
    EINPROGRESS = 115, "Operation now in progress";
    ESTALE = 116, "Stale file handle";
    EDQUOT = 122, "Quota exceeded";
    ECANCELED = 125, "Operation canceled";
}

impl Errno {
    /// The same number as `EAGAIN` on Linux.
    pub const EWOULDBLOCK: Errno = Errno::EAGAIN;
    /// The same number as `EOPNOTSUPP` on Linux.
    pub const ENOTSUP: Errno = Errno::EOPNOTSUPP;

    pub const fn from_raw(number: i32) -> Errno {
        Errno(number)
    }

    pub const fn raw(self) -> i32 {
        self.0
    }

    /// The value that a system call returns for this error.
    pub const fn as_syscall(self) -> i64 {
        -(self.0 as i64)
    }

    /// The error of the last host call.
    pub(crate) fn last() -> Errno {
        Errno::from(io::Error::last_os_error())
    }
}

impl fmt::Debug for Errno {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", self.name(), self.0)
    }
}

impl fmt::Display for Errno {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.name(), self.message())
    }
}

impl std::error::Error for Errno {}

impl From<Errno> for io::Error {
    fn from(e: Errno) -> io::Error {
        io::Error::other(e)
    }
}

impl From<io::Error> for Errno {
    fn from(e: io::Error) -> Errno {
        if let Some(code) = e.raw_os_error() {
            return host_code(code);
        }
        use io::ErrorKind as K;
        match e.kind() {
            K::NotFound => Errno::ENOENT,
            K::PermissionDenied => Errno::EACCES,
            K::ConnectionRefused => Errno::ECONNREFUSED,
            K::ConnectionReset => Errno::ECONNRESET,
            K::ConnectionAborted => Errno::ECONNABORTED,
            K::NotConnected => Errno::ENOTCONN,
            K::AddrInUse => Errno::EADDRINUSE,
            K::AddrNotAvailable => Errno::EADDRNOTAVAIL,
            K::BrokenPipe => Errno::EPIPE,
            K::AlreadyExists => Errno::EEXIST,
            K::WouldBlock => Errno::EAGAIN,
            K::InvalidInput | K::InvalidData | K::InvalidFilename => Errno::EINVAL,
            K::TimedOut => Errno::ETIMEDOUT,
            K::Interrupted => Errno::EINTR,
            K::Unsupported => Errno::EOPNOTSUPP,
            K::OutOfMemory => Errno::ENOMEM,
            K::StorageFull => Errno::ENOSPC,
            K::NotADirectory => Errno::ENOTDIR,
            K::IsADirectory => Errno::EISDIR,
            K::DirectoryNotEmpty => Errno::ENOTEMPTY,
            K::ReadOnlyFilesystem => Errno::EROFS,
            _ => Errno::EIO,
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn host_code(code: i32) -> Errno {
    Errno(code)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn host_code(code: i32) -> Errno {
    macro_rules! same {
        ($($name:ident)*) => {
            match code { $(libc::$name => Errno::$name,)* _ => Errno::EIO }
        };
    }
    // The first 34 numbers are the same on every Unix, except EDEADLK and EAGAIN.
    same!(EPERM ENOENT ESRCH EINTR EIO ENXIO E2BIG ENOEXEC EBADF ECHILD EAGAIN ENOMEM EACCES EFAULT ENOTBLK EBUSY
        EEXIST EXDEV ENODEV ENOTDIR EISDIR EINVAL ENFILE EMFILE ENOTTY ETXTBSY EFBIG ENOSPC ESPIPE EROFS EMLINK
        EPIPE EDOM ERANGE EDEADLK ENAMETOOLONG ENOLCK ENOSYS ENOTEMPTY ELOOP ENOMSG EPROTO EBADMSG EOVERFLOW EILSEQ
        ENOTSOCK EDESTADDRREQ EMSGSIZE EPROTOTYPE ENOPROTOOPT EPROTONOSUPPORT ESOCKTNOSUPPORT EOPNOTSUPP
        EPFNOSUPPORT EAFNOSUPPORT EADDRINUSE EADDRNOTAVAIL ENETDOWN ENETUNREACH ENETRESET ECONNABORTED ECONNRESET
        ENOBUFS EISCONN ENOTCONN ESHUTDOWN ETIMEDOUT ECONNREFUSED EHOSTDOWN EHOSTUNREACH EALREADY EINPROGRESS ESTALE
        EDQUOT ECANCELED)
}

/// WASI has numbers of its own.
#[cfg(target_os = "wasi")]
fn host_code(code: i32) -> Errno {
    macro_rules! same {
        ($($name:ident)*) => {
            match code { $(libc::$name => Errno::$name,)* _ => Errno::EIO }
        };
    }
    same!(EPERM ENOENT ESRCH EINTR EIO ENXIO E2BIG ENOEXEC EBADF ECHILD EAGAIN ENOMEM EACCES EFAULT EBUSY EEXIST EXDEV ENODEV
        ENOTDIR EISDIR EINVAL ENFILE EMFILE ENOTTY ETXTBSY EFBIG ENOSPC ESPIPE EROFS EMLINK EPIPE EDOM ERANGE EDEADLK
        ENAMETOOLONG ENOLCK ENOSYS ENOTEMPTY ELOOP ENOMSG EPROTO EBADMSG EOVERFLOW EILSEQ ENOTSOCK EDESTADDRREQ EMSGSIZE
        EPROTOTYPE ENOPROTOOPT EPROTONOSUPPORT EOPNOTSUPP EAFNOSUPPORT EADDRINUSE EADDRNOTAVAIL ENETDOWN ENETUNREACH
        ENETRESET ECONNABORTED ECONNRESET ENOBUFS EISCONN ENOTCONN ETIMEDOUT ECONNREFUSED EHOSTUNREACH EALREADY EINPROGRESS
        ESTALE EDQUOT ECANCELED)
}

#[cfg(windows)]
fn host_code(code: i32) -> Errno {
    use windows_sys::Win32::Foundation as f;
    use windows_sys::Win32::Networking::WinSock as w;
    match code as u32 {
        f::ERROR_FILE_NOT_FOUND | f::ERROR_PATH_NOT_FOUND | f::ERROR_BAD_NETPATH | f::ERROR_BAD_NET_NAME => {
            return Errno::ENOENT;
        }
        f::ERROR_INVALID_NAME | f::ERROR_BAD_PATHNAME => return Errno::ENOENT,
        f::ERROR_ACCESS_DENIED | f::ERROR_SHARING_VIOLATION | f::ERROR_LOCK_VIOLATION => {
            return Errno::EACCES;
        }
        f::ERROR_USER_MAPPED_FILE => return Errno::ETXTBSY,
        f::ERROR_INVALID_HANDLE => return Errno::EBADF,
        f::ERROR_NOT_ENOUGH_MEMORY | f::ERROR_OUTOFMEMORY | f::ERROR_COMMITMENT_LIMIT => {
            return Errno::ENOMEM;
        }
        f::ERROR_INVALID_ADDRESS | f::ERROR_NOACCESS => return Errno::EFAULT,
        f::ERROR_FILE_EXISTS | f::ERROR_ALREADY_EXISTS => return Errno::EEXIST,
        f::ERROR_NOT_SAME_DEVICE => return Errno::EXDEV,
        f::ERROR_DIRECTORY => return Errno::ENOTDIR,
        f::ERROR_DIR_NOT_EMPTY => return Errno::ENOTEMPTY,
        f::ERROR_TOO_MANY_OPEN_FILES => return Errno::EMFILE,
        f::ERROR_DISK_FULL | f::ERROR_HANDLE_DISK_FULL => return Errno::ENOSPC,
        f::ERROR_WRITE_PROTECT => return Errno::EROFS,
        f::ERROR_BROKEN_PIPE | f::ERROR_NO_DATA => return Errno::EPIPE,
        f::ERROR_FILENAME_EXCED_RANGE => return Errno::ENAMETOOLONG,
        f::ERROR_INVALID_PARAMETER | f::ERROR_NEGATIVE_SEEK | f::ERROR_MAPPED_ALIGNMENT => {
            return Errno::EINVAL;
        }
        f::ERROR_BUSY => return Errno::EBUSY,
        f::ERROR_NOT_SUPPORTED | f::ERROR_CALL_NOT_IMPLEMENTED => return Errno::EOPNOTSUPP,
        f::ERROR_SEM_TIMEOUT => return Errno::ETIMEDOUT,
        f::ERROR_CONNECTION_REFUSED => return Errno::ECONNREFUSED,
        f::ERROR_NETNAME_DELETED => return Errno::ECONNRESET,
        f::ERROR_PRIVILEGE_NOT_HELD => return Errno::EPERM,
        _ => {}
    }
    match code {
        w::WSAEINTR => Errno::EINTR,
        w::WSAEBADF => Errno::EBADF,
        w::WSAEACCES => Errno::EACCES,
        w::WSAEFAULT => Errno::EFAULT,
        w::WSAEINVAL => Errno::EINVAL,
        w::WSAEMFILE => Errno::EMFILE,
        w::WSAEWOULDBLOCK => Errno::EAGAIN,
        w::WSAEINPROGRESS => Errno::EINPROGRESS,
        w::WSAEALREADY => Errno::EALREADY,
        w::WSAENOTSOCK => Errno::ENOTSOCK,
        w::WSAEDESTADDRREQ => Errno::EDESTADDRREQ,
        w::WSAEMSGSIZE => Errno::EMSGSIZE,
        w::WSAEPROTOTYPE => Errno::EPROTOTYPE,
        w::WSAENOPROTOOPT => Errno::ENOPROTOOPT,
        w::WSAEPROTONOSUPPORT => Errno::EPROTONOSUPPORT,
        w::WSAESOCKTNOSUPPORT => Errno::ESOCKTNOSUPPORT,
        w::WSAEOPNOTSUPP => Errno::EOPNOTSUPP,
        w::WSAEPFNOSUPPORT => Errno::EPFNOSUPPORT,
        w::WSAEAFNOSUPPORT => Errno::EAFNOSUPPORT,
        w::WSAEADDRINUSE => Errno::EADDRINUSE,
        w::WSAEADDRNOTAVAIL => Errno::EADDRNOTAVAIL,
        w::WSAENETDOWN => Errno::ENETDOWN,
        w::WSAENETUNREACH => Errno::ENETUNREACH,
        w::WSAENETRESET => Errno::ENETRESET,
        w::WSAECONNABORTED => Errno::ECONNABORTED,
        w::WSAECONNRESET => Errno::ECONNRESET,
        w::WSAENOBUFS => Errno::ENOBUFS,
        w::WSAEISCONN => Errno::EISCONN,
        w::WSAENOTCONN => Errno::ENOTCONN,
        w::WSAESHUTDOWN => Errno::ESHUTDOWN,
        w::WSAETIMEDOUT => Errno::ETIMEDOUT,
        w::WSAECONNREFUSED => Errno::ECONNREFUSED,
        w::WSAEHOSTDOWN => Errno::EHOSTDOWN,
        w::WSAEHOSTUNREACH => Errno::EHOSTUNREACH,
        _ => Errno::EIO,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_errors_become_linux_numbers() {
        let missing = std::fs::File::open("no such file here").unwrap_err();
        assert_eq!(Errno::from(missing), Errno::ENOENT);
        assert_eq!(Errno::ENOTEMPTY.raw(), 39);
        assert_eq!(Errno::EAGAIN.as_syscall(), -11);
        assert_eq!(Errno::ECONNREFUSED.name(), "ECONNREFUSED");
    }
}
