//! Partial content fingerprint (`v2`), matching Swift's `ContentHasher`
//! byte-for-byte (`SHA-256(u64_le(size) || ranges in ascending order)`).
//!
//! Strictly read-only through [`SourceFs`].

use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::SourceFs;

const HEAD_WINDOW: u64 = 1024 * 1024;
const TAIL_WINDOW: u64 = 256 * 1024;
const WHOLE_THRESHOLD: u64 = HEAD_WINDOW + TAIL_WINDOW;

/// Computes the `v2` partial content hash (`SHA-256`) and returns
/// `(digest_32_bytes, file_size)`.
pub fn content_hash_v2(fs: &dyn SourceFs, path: &Path) -> io::Result<([u8; 32], u64)> {
    let mut file = fs.open(path)?;
    let size = file.len()?;
    let mut hasher = Sha256::new();
    hasher.update(size.to_le_bytes());

    let mut buf = vec![0u8; 64 * 1024];
    let ranges: Vec<(u64, u64)> = if size == 0 {
        Vec::new()
    } else if size <= WHOLE_THRESHOLD {
        vec![(0, size)]
    } else {
        vec![(0, HEAD_WINDOW), (size - TAIL_WINDOW, size)]
    };

    for (start, end) in ranges {
        file.seek(SeekFrom::Start(start))?;
        let mut remaining = (end - start) as usize;
        while remaining > 0 {
            let want = remaining.min(buf.len());
            let n = file.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            remaining -= n;
        }
    }

    let digest: [u8; 32] = hasher.finalize().into();
    Ok((digest, size))
}

/// Alias for [`content_hash_v2`]: `v2` sampled head (1 MiB) + tail (256 KiB) SHA-256.
pub fn sample_hash_v2(fs: &dyn SourceFs, path: &Path) -> io::Result<([u8; 32], u64)> {
    content_hash_v2(fs, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LocalFs;

    #[test]
    fn hashes_small_and_large_files_deterministically() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.bin");
        let payload = b"mirume-v2-hash-test";
        std::fs::write(&small, payload).unwrap();

        let (digest, size) = content_hash_v2(&LocalFs, &small).unwrap();
        assert_eq!(size, payload.len() as u64);
        let mut expected = Sha256::new();
        expected.update((payload.len() as u64).to_le_bytes());
        expected.update(payload);
        assert_eq!(digest, expected.finalize().as_slice());

        // Large file (> 1.25 MiB): only head 1 MiB and tail 256 KiB are hashed.
        let large = dir.path().join("large.bin");
        let mut data = vec![0xAAu8; 1_500_000];
        data[1_100_000] = 0x01; // middle gap outside both windows
        std::fs::write(&large, &data).unwrap();
        let (d1, s1) = content_hash_v2(&LocalFs, &large).unwrap();
        assert_eq!(s1, 1_500_000);

        data[1_100_000] = 0x02;
        std::fs::write(&large, &data).unwrap();
        let (d2, _) = content_hash_v2(&LocalFs, &large).unwrap();
        assert_eq!(d1, d2, "middle gap is outside v2 windows");

        data[1_499_999] = 0x55; // inside tail window
        std::fs::write(&large, &data).unwrap();
        let (d3, _) = content_hash_v2(&LocalFs, &large).unwrap();
        assert_ne!(d1, d3, "tail window change must change digest");
    }
}
