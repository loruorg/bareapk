//! A few megabytes out of a larger file of a server.

use std::io::Read;

use sha2::{Digest, Sha256};

use super::{ATTEMPTS, Http, network, wait};
use crate::progress::report;
use crate::write::hex;
use crate::{Error, Event, Progress, Result};

/// Where some bytes are on a server.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    /// The address of the whole file.
    pub url: &'static str,
    /// The first byte.
    pub from: u64,
    /// The number of bytes.
    pub size: usize,
    /// The checksum of these bytes.
    pub sha256: &'static str,
}

impl Http {
    /// Reads a part of a file into memory, and compares its checksum.
    pub fn part(&self, part: &Part, progress: Progress) -> Result<Vec<u8>> {
        let mut failed = 0;
        let bytes = loop {
            match self.read_part(part, progress) {
                Err(Error::Network { url, detail }) => {
                    failed += 1;
                    if failed >= ATTEMPTS {
                        return Err(Error::Network { url, detail });
                    }
                    wait(self.pause * (1 << failed), progress)?;
                }
                other => break other?,
            }
        };
        let found = hex(&Sha256::digest(&bytes));
        if found == part.sha256 {
            return Ok(bytes);
        }
        let detail = format!("bytes {} to {} of {} have another checksum", part.from, part.end(), part.url);
        Err(Error::malformed("download", detail))
    }

    fn read_part(&self, part: &Part, progress: Progress) -> Result<Vec<u8>> {
        let url = part.url;
        let range = format!("bytes={}-{}", part.from, part.end());
        let mut answer = self.agent.get(url).header("Range", range).call().map_err(|e| network(url, &e))?;
        // A server or a proxy that does not know ranges sends the whole file.
        let before = match answer.status().as_u16() {
            206 => 0,
            200 => part.from,
            status @ (429 | 500..) => return Err(network(url, &format!("the server answered {status}"))),
            status => return Err(Error::Refused { url: url.to_owned(), status }),
        };
        let mut body = answer.body_mut().as_reader();
        std::io::copy(&mut body.by_ref().take(before), &mut std::io::sink()).map_err(|e| network(url, &e))?;
        let mut out = Vec::with_capacity(part.size);
        let mut buffer = vec![0; 1 << 16];
        while out.len() < part.size {
            let most = buffer.len().min(part.size - out.len());
            let count = body.read(&mut buffer[..most]).map_err(|e| network(url, &e))?;
            if count == 0 {
                let detail = format!("the connection ended after {} of {} bytes", out.len(), part.size);
                return Err(network(url, &detail));
            }
            out.extend_from_slice(&buffer[..count]);
            report(progress, Event::Download { done: out.len() as u64, total: part.size as u64 })?;
        }
        Ok(out)
    }
}

impl Part {
    /// The last byte.
    fn end(&self) -> u64 {
        self.from + (self.size as u64).saturating_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    use super::*;

    /// Answers each connection with a text, and gives the address.
    fn serve(answers: Vec<&'static str>) -> &'static str {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a.tar", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(|line| line.ok());
                let head: Vec<_> = lines.take_while(|line| !line.is_empty()).collect();
                assert!(head.iter().any(|line| line.eq_ignore_ascii_case("range: bytes=3-6")), "{head:?}");
                stream.write_all(answer.as_bytes()).unwrap();
            }
        });
        url.leak()
    }

    fn get(answers: Vec<&'static str>) -> Result<Vec<u8>> {
        let sha256 = hex(&Sha256::digest(b"defg")).leak();
        let part = Part { url: serve(answers), from: 3, size: 4, sha256 };
        Http::with(Duration::from_secs(20), Duration::from_millis(5), false).part(&part, &mut |_| true)
    }

    const PART: &str =
        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 3-6/9\r\nContent-Length: 4\r\n\r\ndefg";
    const WHOLE: &str = "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabcdefghi";
    const BROKEN: &str = "HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\n\r\nde";

    #[test]
    fn a_part_comes_with_and_without_ranges() {
        for answers in [vec![PART], vec![WHOLE], vec![BROKEN, PART]] {
            assert_eq!(get(answers).unwrap(), b"defg");
        }
    }

    #[test]
    fn other_bytes_are_refused() {
        let other = "HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\n\r\ndefx";
        assert!(matches!(get(vec![other]), Err(Error::Malformed { .. })));
        assert!(matches!(
            get(vec!["HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n"]),
            Err(Error::Refused { status: 404, .. })
        ));
    }
}
