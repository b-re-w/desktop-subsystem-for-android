//! Downloading what a signed list names: a file is taken only when its size and its SHA-256 are
//! the ones the list gives. Who fetches is behind [`Fetch`]; [`crate::web::Web`] fetches what is
//! on the web.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

use super::{from_hex, to_hex};

/// Downloads a URL.
pub trait Fetch {
    /// Writes the body of `url` to `out`, returning how many bytes were written.
    fn fetch(&self, url: &str, out: &mut dyn Write) -> Result<u64, String>;

    /// As [`Fetch::fetch`], asking with `user_agent` when one is given, for a server that
    /// serves a file to some browsers only. A fetcher that cannot set one fetches as usual.
    fn fetch_as(
        &self,
        url: &str,
        user_agent: Option<&str>,
        out: &mut dyn Write,
    ) -> Result<u64, String> {
        let _ = user_agent;
        self.fetch(url, out)
    }
}

/// Fetches `file:` URLs and plain paths, for a local mirror and for tests.
pub struct FileFetch;

impl Fetch for FileFetch {
    fn fetch(&self, url: &str, out: &mut dyn Write) -> Result<u64, String> {
        let path = url.strip_prefix("file://").unwrap_or(url);
        let mut file = fs::File::open(path).map_err(|e| format!("opening {path}: {e}"))?;
        io::copy(&mut file, out).map_err(|e| format!("reading {path}: {e}"))
    }
}

/// A writer that hashes and counts what passes through it.
struct Hashing<'a, W> {
    inner: W,
    hash: Sha256,
    written: u64,
    limit: u64,
    /// The list the expected size comes from, for the error.
    list: &'a str,
    /// Told the bytes written so far, after every write.
    progress: &'a mut dyn FnMut(u64),
}

impl<W: Write> Write for Hashing<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written + buf.len() as u64 > self.limit {
            return Err(io::Error::other(format!(
                "longer than the {} says",
                self.list
            )));
        }
        let n = self.inner.write(buf)?;
        self.hash.update(&buf[..n]);
        self.written += n as u64;
        (self.progress)(self.written);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Why [`download_checked`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadFailure {
    /// The download failed, or what arrived is not what the list describes.
    Download(String),
    /// Writing the file failed.
    Store(String),
}

/// What a signed list says about one file: where it is, its size and its SHA-256.
pub struct Expected<'a> {
    /// The file's name in messages.
    pub name: &'a str,
    pub url: &'a str,
    pub size: u64,
    /// SHA-256 in hexadecimal.
    pub sha256: &'a str,
    /// The list that describes the file, for messages: "release list", "program list".
    pub list: &'a str,
}

/// Downloads `file` to `path`, refusing it as soon as it is longer than the list says and
/// at the end when its size or SHA-256 differs. The file is left behind on failure; the
/// caller removes it.
pub fn download_checked(
    file: &Expected,
    path: &Path,
    fetch: &dyn Fetch,
    progress: &mut dyn FnMut(u64),
) -> Result<(), DownloadFailure> {
    let stored = |what: &str, e: &dyn std::fmt::Display| {
        DownloadFailure::Store(format!("{what} {}: {e}", path.display()))
    };
    let expected = from_hex::<32>(file.sha256).ok_or_else(|| {
        DownloadFailure::Download(format!(
            "the {} gives no SHA-256 in hexadecimal for {}",
            file.list, file.name
        ))
    })?;
    let out = fs::File::create(path).map_err(|e| stored("creating", &e))?;
    let mut writer = Hashing {
        inner: io::BufWriter::new(out),
        hash: Sha256::new(),
        written: 0,
        limit: file.size,
        list: file.list,
        progress,
    };
    fetch
        .fetch(file.url, &mut writer)
        .map_err(|e| DownloadFailure::Download(format!("{}: {e}", file.name)))?;
    writer.flush().map_err(|e| stored("writing", &e))?;
    let written = writer.written;
    let actual: [u8; 32] = writer.hash.finalize().into();
    let file_handle = writer
        .inner
        .into_inner()
        .map_err(|e| stored("writing", &e.into_error()))?;
    file_handle.sync_all().map_err(|e| stored("writing", &e))?;
    if written != file.size {
        return Err(DownloadFailure::Download(format!(
            "{} is {written} bytes; the {} says {}",
            file.name, file.list, file.size
        )));
    }
    if actual != expected {
        return Err(DownloadFailure::Download(format!(
            "{} has SHA-256 {}; the {} says {}",
            file.name,
            to_hex(&actual),
            file.list,
            file.sha256
        )));
    }
    Ok(())
}
