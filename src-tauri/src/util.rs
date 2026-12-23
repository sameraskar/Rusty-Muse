//! Shared helpers for the beta.5 fixes: safe text truncation, atomic file
//! writes, one rate limiter and one Base64 pair. Later tasks implement the
//! bodies test-first and move the duplicated copies in `computer_use`,
//! `file_bridge` and `config` here.

// Nothing calls these helpers yet. This allow is removed in task 13.2 once
// every helper has a caller.
#![allow(dead_code)]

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
    pub fn allow(&mut self, _now: Instant, _max: usize, _window: Duration) -> bool {
        todo!("implemented in task 13.1")
    }
}

/// RFC 4648 Base64 encoder, standard alphabet with `=` padding.
pub fn base64_encode(_input: &[u8]) -> String {
    todo!("implemented in task 13.1")
}

/// RFC 4648 Base64 decoder, standard alphabet with `=` padding. ASCII
/// whitespace is ignored; an empty input decodes to no bytes. Any other
/// character, a length that is not a multiple of 4 after removing whitespace,
/// or misplaced padding returns an error message.
pub fn base64_decode(_input: &str) -> Result<Vec<u8>, String> {
    todo!("implemented in task 13.1")
}

#[cfg(test)]
mod tests {
    use super::*;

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
