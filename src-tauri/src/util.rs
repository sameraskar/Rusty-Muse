//! Shared helpers: safe text truncation, atomic file writes, one rate limiter
//! and one Base64 pair, used by `computer_use`, `file_bridge`, `config` and
//! `tunnel`.

use std::path::Path;
use std::time::{Duration, Instant};

/// Returns `s` cut to at most `max` characters (Unicode scalar values, never
/// bytes), so it cannot split a multi-byte character. When the text is cut,
/// `...` is appended, so the result holds at most `max + 3` characters and is
/// a prefix of `s` followed by `...`. Text that already fits is returned
/// unchanged.
pub fn truncate_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((cut, _)) => format!("{}...", &s[..cut]),
        None => s.to_string(),
    }
}

/// Writes `bytes` to `path` so that readers see either the old file or the
/// complete new one.
///
/// The data goes to a fresh sibling named `.<file_name>.<16 hex>.rmtmp`, with
/// the random part from the OS CSPRNG. The temp file is opened with
/// `create_new(true)` (`O_CREAT | O_EXCL` on Linux, `CREATE_NEW` on Windows),
/// so an existing file or symlink at that name is never opened or followed.
/// On Unix the temp file is created with mode `0o600`. A name collision is
/// retried up to 3 times, then reported as an error. The temp file is then
/// renamed over `path`. Every error after the temp file exists removes it
/// before returning.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Write};

    const ATTEMPTS: usize = 3;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let parent = path.parent().unwrap_or_else(|| Path::new("."));

    let mut created = None;
    for _ in 0..ATTEMPTS {
        let suffix = crate::mcp_server::random_hex(8).map_err(Error::other)?;
        let temp = parent.join(format!(".{file_name}.{suffix}.rmtmp"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&temp) {
            Ok(file) => {
                created = Some((temp, file));
                break;
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    let Some((temp, mut file)) = created else {
        return Err(Error::new(
            ErrorKind::AlreadyExists,
            "could not create a unique temp file for the atomic write",
        ));
    };

    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    // Close the handle before the rename: Windows cannot rename an open file.
    drop(file);
    let result = written.and_then(|()| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Sliding-window rate limiter: allows at most `max` events in any `window`.
#[derive(Default)]
pub struct RateLimiter {
    hits: Vec<Instant>,
}

impl RateLimiter {
    /// An empty limiter with no recorded events.
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets events older than `window` before `now`, then records `now`
    /// and returns true if fewer than `max` events remain. Returns false
    /// without recording when the limit is reached. A `now` earlier than a
    /// recorded event (clock went backwards) drops that event.
    pub fn allow(&mut self, now: Instant, max: usize, window: Duration) -> bool {
        self.hits.retain(|at| {
            now.checked_duration_since(*at)
                .is_some_and(|elapsed| elapsed < window)
        });
        if self.hits.len() >= max {
            return false;
        }
        self.hits.push(now);
        true
    }
}

/// RFC 4648 Base64 encoder, standard alphabet with `=` padding.
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// RFC 4648 Base64 decoder, standard alphabet with `=` padding. ASCII
/// whitespace is ignored; an empty input decodes to no bytes. Any other
/// character, a length that is not a multiple of 4 after removing whitespace,
/// or a group padded in its third position but not its fourth returns an
/// error message.
pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    if clean.len() % 4 != 0 {
        return Err("invalid base64 length".to_string());
    }
    let val = |b: u8| -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("invalid base64 character".to_string()),
        }
    };
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.chunks(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return Err("invalid base64 padding".to_string());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limiter_enforces_window() {
        let mut limiter = RateLimiter::new();
        let start = Instant::now();
        assert!(limiter.allow(start, 2, Duration::from_secs(60)));
        assert!(limiter.allow(start + Duration::from_secs(1), 2, Duration::from_secs(60)));
        assert!(!limiter.allow(start + Duration::from_secs(2), 2, Duration::from_secs(60)));
        assert!(limiter.allow(start + Duration::from_secs(61), 2, Duration::from_secs(60)));
    }

    #[test]
    fn base64_encode_matches_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn base64_decode_matches_known_vectors() {
        assert_eq!(base64_decode("").unwrap(), b"");
        assert_eq!(base64_decode("Zg==").unwrap(), b"f");
        assert_eq!(base64_decode("Zm8=").unwrap(), b"fo");
        assert_eq!(base64_decode("Zm9v").unwrap(), b"foo");
        assert_eq!(base64_decode("Zm9vYmFy").unwrap(), b"foobar");
        assert!(base64_decode("abc").is_err());
    }

    #[test]
    fn truncate_chars_cuts_on_characters_not_bytes() {
        assert_eq!(truncate_chars("hello", 5), "hello");
        assert_eq!(truncate_chars("hello", 3), "hel...");
        assert_eq!(truncate_chars("", 0), "");
        assert_eq!(truncate_chars("a", 0), "...");
        // A byte cut at 3 would land inside the second "ü" and panic.
        assert_eq!(truncate_chars("üüüü", 2), "üü...");
        assert_eq!(truncate_chars("€😀x", 2), "€😀...");
        let long = "ü".repeat(200);
        let cut = truncate_chars(&long, 160);
        assert_eq!(cut.chars().count(), 163);
        assert!(cut.starts_with(&"ü".repeat(160)));
    }

    #[test]
    fn truncate_chars_never_panics_on_arbitrary_unicode() {
        // Feature: beta5-audit-fixes, Property 5: Text helpers never panic on arbitrary Unicode
        // **Validates: Requirements 5.3**
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let s = rng.any_string(64);
            let max = rng.int_in(0, 70) as usize;
            let out = truncate_chars(&s, max);
            assert!(out.chars().count() <= max + 3, "{out:?} too long");
            if s.chars().count() <= max {
                assert_eq!(out, s);
            } else {
                let head = out.strip_suffix("...").expect("cut ends in ...");
                assert!(s.starts_with(head), "{head:?} not a prefix");
                assert_eq!(head.chars().count(), max);
            }
        });
    }
}
