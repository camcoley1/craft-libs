//! Helpers for the ITU-T conformance bitstreams the tests read from a folder named by an
//! environment variable (the suites are not in the repository).

use std::path::{Path, PathBuf};

/// Every file under `dir`, at any depth. Symbolic links to files are listed; links to directories
/// are not followed (a link loop would never end).
pub fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(kind) = e.file_type() else { continue };
            let p = e.path();
            if kind.is_dir() {
                stack.push(p);
            } else if kind.is_file() || (kind.is_symlink() && p.is_file()) {
                files.push(p);
            }
        }
    }
    files
}

/// The bitstream named `stem` with one of the extensions `exts` among `files`.
pub fn find<'a>(files: &'a [PathBuf], stem: &str, exts: &[&str]) -> Option<&'a PathBuf> {
    files.iter().find(|p| p.file_stem().is_some_and(|s| s == stem) && p.extension().is_some_and(|x| exts.iter().any(|e| x == *e)))
}

/// MD5 (RFC 1321) of `data` as lowercase hex: the conformance suites ship MD5 sums of their
/// reconstructed YUV.
pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16,
        23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32).collect();
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    let mut h: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk.chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let t = d;
            d = c;
            c = b;
            b = b.wrapping_add(a.wrapping_add(f).wrapping_add(k[i]).wrapping_add(m[g]).rotate_left(S[i]));
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d]) {
            *x = x.wrapping_add(y);
        }
    }
    h.iter().flat_map(|v| v.to_le_bytes()).map(|b| format!("{b:02x}")).collect()
}

/// The MD5 the conformance checks rely on (RFC 1321 test vectors).
#[test]
fn md5_matches_rfc1321() {
    assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(md5_hex(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"), "57edf4a22be3c955ac49da2e2107b67a");
}

/// Directory symlinks are not followed, so a link loop ends; linked files are listed.
#[cfg(unix)]
#[test]
fn files_under_survives_a_symlink_loop() {
    let root = std::env::temp_dir().join(format!("craft_video_files_under_{}", std::process::id()));
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("a.bit"), b"x").unwrap();
    std::os::unix::fs::symlink(&root, sub.join("loop")).unwrap();
    std::os::unix::fs::symlink(sub.join("a.bit"), root.join("b.bit")).unwrap();
    let mut names: Vec<String> = files_under(&root).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    names.sort();
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(names, ["a.bit", "b.bit"]);
}
