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

/// MD5 of `data` as lowercase hex: the conformance suites ship MD5 sums of their reconstructed
/// YUV.
pub fn md5_hex(data: &[u8]) -> String {
    use md5::{Digest, Md5};
    Md5::digest(data).iter().map(|b| format!("{b:02x}")).collect()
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
