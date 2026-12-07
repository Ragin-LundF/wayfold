//! File checksums for the checksum tool (T-367): MD5, SHA-1, SHA-256 and BLAKE3 of one file,
//! streamed and cancellable through the same chunk loop as the compare tool, one or all four in a
//! single read.

use crate::compare::read_chunks;
use crate::pool::CancelToken;
use md5::Digest as _;
use sha2::Digest as _;
use std::fmt::Write as _;
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algorithm {
    Md5,
    Sha1,
    Sha256,
    Blake3,
}

impl Algorithm {
    pub const ALL: [Self; 4] = [Self::Md5, Self::Sha1, Self::Sha256, Self::Blake3];

    pub fn label(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Blake3 => "BLAKE3",
        }
    }

    /// MD5 and SHA-1 have practical collisions: good for matching a download, not for security.
    pub fn is_weak(self) -> bool {
        matches!(self, Self::Md5 | Self::Sha1)
    }
}

enum Hasher {
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    // Boxed: BLAKE3's state is about 2 KiB, the others under 200 bytes.
    Blake3(Box<blake3::Hasher>),
}

impl Hasher {
    fn new(algorithm: Algorithm) -> Self {
        match algorithm {
            Algorithm::Md5 => Self::Md5(md5::Md5::new()),
            Algorithm::Sha1 => Self::Sha1(sha1::Sha1::new()),
            Algorithm::Sha256 => Self::Sha256(sha2::Sha256::new()),
            Algorithm::Blake3 => Self::Blake3(Box::default()),
        }
    }

    fn update(&mut self, chunk: &[u8]) {
        match self {
            Self::Md5(h) => h.update(chunk),
            Self::Sha1(h) => h.update(chunk),
            Self::Sha256(h) => h.update(chunk),
            Self::Blake3(h) => {
                h.update(chunk);
            }
        }
    }

    fn finish(self) -> String {
        match self {
            Self::Md5(h) => hex(&h.finalize()),
            Self::Sha1(h) => hex(&h.finalize()),
            Self::Sha256(h) => hex(&h.finalize()),
            Self::Blake3(h) => h.finalize().to_hex().to_string(),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The lowercase hex checksums of `path`, one per algorithm in `algorithms`' order, from one read.
/// `progress` gets the bytes read so far after each 1 MiB chunk; a cancel between chunks ends it
/// with `Interrupted`.
pub fn hash_file(path: &Path, algorithms: &[Algorithm], cancel: &CancelToken, progress: impl FnMut(u64)) -> io::Result<Vec<String>> {
    let mut hashers: Vec<Hasher> = algorithms.iter().copied().map(Hasher::new).collect();
    read_chunks(path, cancel, progress, |chunk| hashers.iter_mut().for_each(|h| h.update(chunk)))?;
    Ok(hashers.into_iter().map(Hasher::finish).collect())
}

/// Whether a pasted `expected` checksum is `actual_hex`: spaces anywhere and an `algo:` prefix are
/// ignored, case is not. Exact equality only; an empty paste never matches.
pub fn matches_expected(expected: &str, actual_hex: &str) -> bool {
    let cleaned: String = expected.chars().filter(|c| !c.is_whitespace()).collect();
    let hex = cleaned.rsplit_once(':').map_or(cleaned.as_str(), |(_, hex)| hex);
    !hex.is_empty() && hex.eq_ignore_ascii_case(actual_hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_with(content: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.bin");
        std::fs::write(&path, content).unwrap();
        (dir, path)
    }

    #[test]
    fn known_vectors_for_abc() {
        let (_dir, path) = file_with(b"abc");
        let sums = hash_file(&path, &Algorithm::ALL, &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(
            sums,
            [
                "900150983cd24fb0d6963f7d28e17f72",
                "a9993e364706816aba3e25717850c26c9cd0d89d",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                // Published BLAKE3 of "abc" (reference implementation's test vectors).
                "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85",
            ]
        );
    }

    #[test]
    fn one_algorithm_alone_gives_the_same_hex_as_in_all() {
        let (_dir, path) = file_with(b"abc");
        let sha1 = hash_file(&path, &[Algorithm::Sha1], &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(sha1, ["a9993e364706816aba3e25717850c26c9cd0d89d"]);
    }

    #[test]
    fn an_empty_file_has_the_empty_input_vectors() {
        let (_dir, path) = file_with(b"");
        let sums = hash_file(&path, &[Algorithm::Md5, Algorithm::Sha256], &CancelToken::new(), |_| {}).unwrap();
        assert_eq!(sums, ["d41d8cd98f00b204e9800998ecf8427e", "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"]);
    }

    /// Over three chunks with a ragged end: the streamed sums equal the in-memory ones.
    #[test]
    fn a_file_over_several_chunks_hashes_like_its_bytes_in_memory() {
        let data: Vec<u8> = (0..(3 << 20) + 7).map(|i: u32| (i % 251) as u8).collect();
        let (_dir, path) = file_with(&data);
        let mut seen = Vec::new();
        let sums = hash_file(&path, &Algorithm::ALL, &CancelToken::new(), |read| seen.push(read)).unwrap();
        let expected = [
            hex(&md5::Md5::digest(&data)),
            hex(&sha1::Sha1::digest(&data)),
            hex(&sha2::Sha256::digest(&data)),
            blake3::hash(&data).to_hex().to_string(),
        ];
        assert_eq!(sums, expected);
        assert_eq!(seen.last().copied(), Some(data.len() as u64), "progress ends at the file size");
        assert!(seen.windows(2).all(|w| w[0] < w[1]), "progress only grows: {seen:?}");
    }

    #[test]
    fn a_cancel_ends_with_interrupted_and_no_sums() {
        let (_dir, path) = file_with(&vec![0u8; 3 << 20]);
        let cancel = CancelToken::new();
        let mut chunks = 0;
        let err = hash_file(&path, &Algorithm::ALL, &cancel, |_| {
            chunks += 1;
            cancel.cancel();
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(chunks, 1, "reading went on after the cancel");
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = hash_file(&dir.path().join("gone"), &[Algorithm::Sha256], &CancelToken::new(), |_| {}).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn expected_hash_matches_ignoring_spaces_case_and_prefix() {
        let sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(matches_expected("  BA7816BF 8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD \n", sha256));
        assert!(matches_expected("sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", sha256));
        assert!(!matches_expected("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ae", sha256));
        assert!(!matches_expected("ba7816bf", sha256), "a prefix of the hash is no match");
        assert!(!matches_expected("  ", sha256));
    }
}
