//! Files that several processes use at the same moment.

use std::io;
use std::time::{Duration, Instant};

/// How long a file is waited for. Longer than a file needs to get its name, also on a busy computer, and short enough for a start.
const PATIENCE: Duration = Duration::from_millis(500);
const LONGEST_PAUSE: Duration = Duration::from_millis(16);

/// Does something with a file or folder that other processes can use or replace right now. Windows refuses that for a moment, for
/// example to open a file that gets its new name. Then this does it again until it works, for a short time. The last answer
/// counts. `f` should say yes at once when somebody else has done the same work.
pub fn patiently<R>(f: impl FnMut() -> io::Result<R>) -> io::Result<R> {
    again(PATIENCE, is_brief, f)
}

/// Windows says that access is denied while a file goes away or another one takes its name, and that a file is in use while
/// somebody has it for himself, such as a scanner for viruses.
fn is_brief(error: &io::Error) -> bool {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    cfg!(windows) && matches!(error.raw_os_error(), Some(ACCESS_DENIED | SHARING_VIOLATION))
}

fn again<R>(
    patience: Duration,
    is_brief: impl Fn(&io::Error) -> bool,
    mut f: impl FnMut() -> io::Result<R>,
) -> io::Result<R> {
    let (end, mut pause) = (Instant::now() + patience, Duration::from_millis(1));
    loop {
        match f() {
            Err(error) if is_brief(&error) && Instant::now() < end => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(LONGEST_PAUSE);
            }
            done => return done,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brief_errors_pass() {
        let long = Duration::from_secs(60);
        let is_brief = |error: &io::Error| error.kind() == io::ErrorKind::PermissionDenied;
        let mut left = 3;
        let mut get = || {
            left -= 1;
            if left > 0 { Err(io::ErrorKind::PermissionDenied.into()) } else { Ok(left) }
        };
        assert_eq!(again(long, is_brief, &mut get).unwrap(), 0);
        let mut tries = 0;
        let missing = again(long, is_brief, || {
            tries += 1;
            Err::<(), _>(io::ErrorKind::NotFound.into())
        });
        assert_eq!((missing.unwrap_err().kind(), tries), (io::ErrorKind::NotFound, 1));
        let refused = || Err::<(), _>(io::ErrorKind::PermissionDenied.into());
        let end = again(Duration::from_millis(5), is_brief, refused);
        assert_eq!(end.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }
}
