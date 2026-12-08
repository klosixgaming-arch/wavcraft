//! Build script emitting `WAVCRAFT_COMMIT` (7-char short hex hash, or `"unknown"` without `.git`).

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=WAVCRAFT_COMMIT");
    if let Ok(explicit) = std::env::var("WAVCRAFT_COMMIT") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            println!("cargo:rustc-env=WAVCRAFT_COMMIT={trimmed}");
            return;
        }
    }

    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from).unwrap_or_default();
    let (commit, watched) = resolve_commit(&manifest);
    for path in watched.iter().filter(|p| p.exists()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!("cargo:rustc-env=WAVCRAFT_COMMIT={commit}");
}

fn git_dirs(start: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut dir = Some(start);
    while let Some(d) = dir {
        let dot = d.join(".git");
        if dot.is_dir() {
            return Some((dot.clone(), dot));
        }
        if dot.is_file() {
            let text = std::fs::read_to_string(&dot).ok()?;
            let gitdir = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
            let gitdir = d.join(gitdir);
            let common = std::fs::read_to_string(gitdir.join("commondir")).ok().map(|c| gitdir.join(c.trim())).unwrap_or_else(|| gitdir.clone());
            return Some((gitdir, common));
        }
        dir = d.parent();
    }
    None
}

fn resolve_commit(manifest: &Path) -> (String, Vec<PathBuf>) {
    let Some((gitdir, common)) = git_dirs(manifest) else {
        return ("unknown".to_owned(), Vec::new());
    };
    let head_path = gitdir.join("HEAD");
    let mut watched = vec![head_path.clone()];
    let Ok(head) = std::fs::read_to_string(&head_path) else {
        return ("unknown".to_owned(), watched);
    };
    let head = head.trim();
    let Some(refname) = head.strip_prefix("ref:").map(str::trim) else {
        return (short_hash(head), watched);
    };
    let loose = common.join(refname);
    let packed_refs = common.join("packed-refs");
    watched.push(loose.clone());
    watched.push(packed_refs.clone());
    if let Ok(sha) = std::fs::read_to_string(&loose) {
        return (short_hash(sha.trim()), watched);
    }
    let packed = std::fs::read_to_string(&packed_refs).unwrap_or_default();
    let sha = packed.lines().find_map(|l| l.strip_suffix(refname).map(str::trim)).unwrap_or("unknown");
    (short_hash(sha), watched)
}

fn short_hash(sha: &str) -> String {
    if sha.len() >= 7 && sha.bytes().all(|b| b.is_ascii_hexdigit()) { sha[..7].to_owned() } else { "unknown".to_owned() }
}
