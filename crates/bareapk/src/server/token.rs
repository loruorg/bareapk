use std::{
    fs::OpenOptions,
    io::{ErrorKind, Read, Write},
    path::Path,
};

use bareapk_control::{Failure, FailureKind};

use crate::Result;

const FILE: &str = "api-token";

/// The secret that clients of the API send. It is made at the first use and kept in the data folder, where only the
/// current user can read it.
pub fn token(data: &Path) -> Result<String> {
    let path = data.join(FILE);
    let failed = |error: std::io::Error| {
        Failure::new(FailureKind::Internal, format!("cannot use `{}`: {error}", path.display()))
    };
    match std::fs::read_to_string(&path) {
        Ok(token) if token.trim().len() >= 32 => return Ok(token.trim().to_owned()),
        Ok(_) => std::fs::remove_file(&path).map_err(failed)?,
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(failed(error)),
    }
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)
        .map_err(|error| Failure::new(FailureKind::Internal, format!("no random numbers: {error}")))?;
    let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    std::fs::create_dir_all(data).map_err(failed)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(&path) {
        Ok(mut file) => file.write_all(token.as_bytes()).map_err(failed)?,
        // Another process made it at the same moment.
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            let mut other = String::new();
            std::fs::File::open(&path)
                .and_then(|mut file| file.read_to_string(&mut other))
                .map_err(failed)?;
            return Ok(other.trim().to_owned());
        }
        Err(error) => return Err(failed(error)),
    }
    Ok(token)
}

/// Compares in a time that does not depend on where the first difference is.
pub(crate) fn same(given: &str, token: &str) -> bool {
    given.len() == token.len()
        && given.bytes().zip(token.bytes()).fold(0, |difference, (a, b)| difference | (a ^ b)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_stays() {
        let folder = tempfile::tempdir().unwrap();
        let first = token(folder.path()).unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(token(folder.path()).unwrap(), first);
        assert!(same(&first, &first) && !same("x", &first) && !same(&"0".repeat(64), &first));
    }
}
