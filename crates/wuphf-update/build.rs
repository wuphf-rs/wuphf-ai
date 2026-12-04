//! Embeds the release notes (plan 097): every `release/notes/<version>.md`
//! becomes an entry of `RELEASE_NOTES` in `$OUT_DIR/release_notes.rs`. Other
//! files there (a `README.md`) are skipped; a note whose name is not a semver
//! version fails the build, so a typo cannot hide a note.

use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let directory = manifest.join("../../release/notes");
    println!("cargo:rerun-if-changed={}", directory.display());

    let mut notes = Vec::new();
    // Absent (a build from a source set without notes): no notes.
    if let Ok(entries) = fs::read_dir(&directory) {
        for entry in entries {
            let path = entry.expect("read release/notes").path();
            println!("cargo:rerun-if-changed={}", path.display());
            if let Some(version) = note_version(&path) {
                let path = path.canonicalize().expect("resolve a release note");
                notes.push((version, path));
            }
        }
    }
    notes.sort_by(|(a, _), (b, _)| a.cmp(b));

    let mut code = String::from(
        "/// `(version, text)` of every release note, oldest first.\n\
         pub(crate) static RELEASE_NOTES: &[(&str, &str)] = &[\n",
    );
    for (version, path) in &notes {
        let path = path.to_str().expect("a release note's path is UTF-8");
        code.push_str(&format!(
            "    ({:?}, include_str!({path:?})),\n",
            version.to_string()
        ));
    }
    code.push_str("];\n");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(out.join("release_notes.rs"), code).expect("write release_notes.rs");
}

/// The version a note file is for; `None` for a file that is no note.
fn note_version(path: &Path) -> Option<semver::Version> {
    if path.extension()? != "md" {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    if stem.eq_ignore_ascii_case("readme") {
        return None;
    }
    Some(semver::Version::parse(stem).unwrap_or_else(|error| {
        panic!("release/notes/{stem}.md: a note is named for its version (X.Y.Z.md): {error}")
    }))
}
