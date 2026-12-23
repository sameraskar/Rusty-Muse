//! Seeded random inputs for property tests.
//!
//! No external crate: a xorshift64 generator with a fixed seed list makes every
//! failure reproducible. Each public generator records what it handed out, and
//! `for_each_case` prints the seed, the iteration and those inputs when a case
//! panics, then lets the panic fail the test.

use std::fmt::Debug;
use std::panic::{self, AssertUnwindSafe};

/// Seeds used by property tests unless a test needs its own list.
pub const SEEDS: [u64; 4] = [1, 0x5EED_CAFE, 0xDEAD_BEEF_0BAD_F00D, 20_261_221];

/// Minimum iterations per seed for a property test.
pub const ITERATIONS: usize = 256;

/// Printable ASCII, space to tilde.
const ASCII: &[(u32, u32)] = &[(0x20, 0x7E)];
/// Printable ASCII plus the printable Latin-1 supplement.
const LATIN1: &[(u32, u32)] = &[(0x20, 0x7E), (0xA0, 0xFF)];
/// Two, three and four byte UTF-8 scalars, surrogates excluded.
const MULTI_BYTE: &[(u32, u32)] = &[
    (0x0100, 0x07FF),
    (0x0800, 0xD7FF),
    (0xE000, 0xFFFD),
    (0x10000, 0x10FFFF),
];
/// Miscellaneous symbols and the main emoji blocks.
const EMOJI: &[(u32, u32)] = &[
    (0x2600, 0x26FF),
    (0x1F300, 0x1F5FF),
    (0x1F600, 0x1F64F),
    (0x1F680, 0x1F6FF),
];
/// C0 controls, DEL and C1 controls.
const CONTROL: &[(u32, u32)] = &[(0x00, 0x1F), (0x7F, 0x7F), (0x80, 0x9F)];
/// Invisible format characters: soft hyphen, zero width, bidi controls, BOM.
const FORMAT: &[(u32, u32)] = &[
    (0x00AD, 0x00AD),
    (0x200B, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x2064),
    (0xFEFF, 0xFEFF),
];

/// Deterministic xorshift64 generator that records the inputs it hands out.
pub struct Rng {
    state: u64,
    trace: Vec<String>,
}

impl Rng {
    /// Creates a generator for `seed`. Every seed, including 0, is valid.
    pub fn new(seed: u64) -> Self {
        // One splitmix64 step spreads small seeds; xorshift needs a non-zero state.
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let state = if z == 0 { 1 } else { z };
        Rng {
            state,
            trace: Vec::new(),
        }
    }

    /// Next raw 64-bit value. Not recorded.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// Inputs recorded since the current case started.
    pub fn inputs(&self) -> &[String] {
        &self.trace
    }

    /// Records a custom input so a failing case prints it.
    pub fn note<T: Debug + ?Sized>(&mut self, label: &str, value: &T) {
        self.trace.push(format!("{label} = {value:?}"));
    }

    /// Integer in `lo..=hi`, recorded.
    pub fn int_in(&mut self, lo: u64, hi: u64) -> u64 {
        let value = self.raw_range(lo, hi);
        self.note("int", &value);
        value
    }

    /// Fair coin, recorded.
    pub fn coin(&mut self) -> bool {
        let value = (self.next_u64() & 1) == 1;
        self.note("bool", &value);
        value
    }

    /// One element of a non-empty slice, recorded.
    pub fn pick<T: Debug + Clone>(&mut self, items: &[T]) -> T {
        assert!(!items.is_empty(), "pick needs a non-empty slice");
        let index = self.below(items.len() as u64) as usize;
        let value = items[index].clone();
        self.note("pick", &value);
        value
    }

    /// Vector of up to `max_len` items made by `item`, length recorded.
    pub fn vec_of<T>(&mut self, max_len: usize, mut item: impl FnMut(&mut Rng) -> T) -> Vec<T> {
        let len = self.raw_range(0, max_len as u64) as usize;
        let value: Vec<T> = (0..len).map(|_| item(self)).collect();
        self.note("vec len", &len);
        value
    }

    /// Up to `max_len` printable ASCII characters.
    pub fn ascii_string(&mut self, max_len: usize) -> String {
        self.string_from("ascii", max_len, ASCII)
    }

    /// Up to `max_len` printable ASCII and Latin-1 characters.
    pub fn latin1_string(&mut self, max_len: usize) -> String {
        self.string_from("latin1", max_len, LATIN1)
    }

    /// Up to `max_len` characters of two to four UTF-8 bytes each.
    pub fn multibyte_string(&mut self, max_len: usize) -> String {
        self.string_from("multibyte", max_len, MULTI_BYTE)
    }

    /// Up to `max_len` symbol and emoji characters.
    pub fn emoji_string(&mut self, max_len: usize) -> String {
        self.string_from("emoji", max_len, EMOJI)
    }

    /// Up to `max_len` C0, DEL and C1 control characters.
    pub fn control_string(&mut self, max_len: usize) -> String {
        self.string_from("control", max_len, CONTROL)
    }

    /// Up to `max_len` invisible format characters.
    pub fn format_string(&mut self, max_len: usize) -> String {
        self.string_from("format", max_len, FORMAT)
    }

    /// Up to `max_len` characters, each drawn from a random class above.
    pub fn any_string(&mut self, max_len: usize) -> String {
        let len = self.raw_range(0, max_len as u64) as usize;
        let mut value = String::new();
        for _ in 0..len {
            let ranges = match self.below(6) {
                0 => ASCII,
                1 => LATIN1,
                2 => MULTI_BYTE,
                3 => EMOJI,
                4 => CONTROL,
                _ => FORMAT,
            };
            value.push(self.char_from(ranges));
        }
        self.note("any", &value);
        value
    }

    fn below(&mut self, n: u64) -> u64 {
        assert!(n > 0, "below needs a positive bound");
        self.next_u64() % n
    }

    fn raw_range(&mut self, lo: u64, hi: u64) -> u64 {
        assert!(lo <= hi, "empty range");
        let span = hi - lo;
        if span == u64::MAX {
            return self.next_u64();
        }
        lo + self.below(span + 1)
    }

    fn char_from(&mut self, ranges: &[(u32, u32)]) -> char {
        loop {
            let (lo, hi) = ranges[self.below(ranges.len() as u64) as usize];
            let code = self.raw_range(u64::from(lo), u64::from(hi)) as u32;
            if let Some(c) = char::from_u32(code) {
                return c;
            }
        }
    }

    fn string_from(&mut self, label: &str, max_len: usize, ranges: &[(u32, u32)]) -> String {
        let len = self.raw_range(0, max_len as u64) as usize;
        let value: String = (0..len).map(|_| self.char_from(ranges)).collect();
        self.note(label, &value);
        value
    }
}

/// Runs `case` `iterations` times for every seed. When a case panics, prints the
/// seed, the iteration and every recorded input, then lets the panic continue.
pub fn for_each_case<F>(seeds: &[u64], iterations: usize, mut case: F)
where
    F: FnMut(&mut Rng),
{
    for &seed in seeds {
        let mut rng = Rng::new(seed);
        for iteration in 0..iterations {
            rng.trace.clear();
            let outcome = panic::catch_unwind(AssertUnwindSafe(|| case(&mut rng)));
            if let Err(payload) = outcome {
                eprintln!(
                    "property failed: seed {seed:#x}, iteration {iteration}, inputs: {:?}",
                    rng.trace
                );
                panic::resume_unwind(payload);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_ranges(c: char, ranges: &[(u32, u32)]) -> bool {
        let code = u32::from(c);
        ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&code))
    }

    #[test]
    fn same_seed_gives_same_sequence_and_seeds_differ() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..1000 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        assert_eq!(a.any_string(64), b.any_string(64));
        let mut c = Rng::new(8);
        let mut d = Rng::new(7);
        let first: Vec<u64> = (0..8).map(|_| c.next_u64()).collect();
        let second: Vec<u64> = (0..8).map(|_| d.next_u64()).collect();
        assert_ne!(first, second);
    }

    #[test]
    fn zero_seed_is_not_stuck() {
        let mut rng = Rng::new(0);
        let a = rng.next_u64();
        let b = rng.next_u64();
        assert_ne!(a, 0);
        assert_ne!(a, b);
    }

    #[test]
    fn string_classes_stay_in_their_ranges() {
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let ascii = rng.ascii_string(32);
            assert!(ascii.chars().count() <= 32);
            assert!(ascii.chars().all(|c| c.is_ascii() && !c.is_control()));
            let latin1 = rng.latin1_string(32);
            assert!(latin1.chars().all(|c| in_ranges(c, LATIN1)));
            assert!(latin1.chars().all(|c| !c.is_control()));
            let multi = rng.multibyte_string(32);
            assert!(multi.chars().all(|c| c.len_utf8() >= 2));
            let emoji = rng.emoji_string(8);
            assert!(emoji.chars().all(|c| in_ranges(c, EMOJI)));
            let control = rng.control_string(8);
            assert!(control.chars().all(char::is_control));
            let format = rng.format_string(8);
            assert!(format.chars().all(|c| in_ranges(c, FORMAT)));
            assert!(format.chars().all(|c| !c.is_control()));
        });
    }

    #[test]
    fn many_draws_mix_every_character_class() {
        let mut rng = Rng::new(SEEDS[0]);
        let mut joined = String::new();
        for _ in 0..ITERATIONS {
            joined.push_str(&rng.any_string(16));
        }
        assert!(joined.chars().any(|c| c.is_ascii_graphic()));
        assert!(joined.chars().any(|c| c.len_utf8() == 2));
        assert!(joined.chars().any(|c| c.len_utf8() == 3));
        assert!(joined.chars().any(|c| c.len_utf8() == 4));
        assert!(joined.chars().any(|c| in_ranges(c, EMOJI)));
        assert!(joined.chars().any(char::is_control));
        assert!(joined.chars().any(|c| in_ranges(c, FORMAT)));
    }

    #[test]
    fn int_pick_and_vec_stay_in_bounds() {
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let n = rng.int_in(3, 9);
            assert!((3..=9).contains(&n));
            let picked = rng.pick(&["a", "b", "c"]);
            assert!(["a", "b", "c"].contains(&picked));
            let flags = rng.vec_of(5, Rng::coin);
            assert!(flags.len() <= 5);
        });
        let mut rng = Rng::new(1);
        assert_eq!(rng.int_in(4, 4), 4);
        let _ = rng.int_in(0, u64::MAX);
    }

    #[test]
    fn inputs_are_recorded_and_cleared_per_case() {
        let mut rng = Rng::new(3);
        let s = rng.ascii_string(5);
        let shown = format!("{s:?}");
        assert!(rng.inputs().iter().any(|line| line.contains(&shown)));
        for_each_case(&[1], 3, |rng| {
            assert!(rng.inputs().is_empty());
            let _ = rng.int_in(0, 1);
        });
    }

    #[test]
    #[should_panic(expected = "deliberate failure")]
    fn failing_case_still_fails_the_test() {
        for_each_case(&[42], 10, |rng| {
            let n = rng.int_in(0, 100);
            rng.note("label", &n);
            assert!(n > 1000, "deliberate failure");
        });
    }
}
