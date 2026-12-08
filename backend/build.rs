use std::{env, fs, path::Path};

/// "PhaseSmith <version>" (or "<version> / <short commit>" for git sources)
/// of the linked phasesmith-single-crystal, read from the workspace Cargo.lock.
fn phasesmith_engine(root: &str) -> String {
    let lock = Path::new(root).join("../Cargo.lock");
    println!("cargo:rerun-if-changed={}", lock.display());
    let text = fs::read_to_string(lock).unwrap_or_default();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.trim() == "name = \"phasesmith-single-crystal\"" {
            let field = |line: Option<&str>, key: &str| {
                line.and_then(|l| l.trim().strip_prefix(key))
                    .map(|v| v.trim_matches('"').to_owned())
            };
            let version = field(lines.next(), "version = ").unwrap_or_default();
            let source = field(lines.next(), "source = ");
            return match source.as_deref() {
                Some(s) if s.contains('#') => {
                    let commit: String = s
                        .rsplit_once('#')
                        .map(|(_, c)| c.chars().take(8).collect())
                        .unwrap_or_default();
                    format!("PhaseSmith {version} / {commit}")
                }
                Some(s) if s.starts_with("registry+") => format!("PhaseSmith {version}"),
                _ => format!("PhaseSmith {version} / local"),
            };
        }
    }
    "PhaseSmith (unknown)".to_owned()
}

fn main() {
    let root = env::var("CARGO_MANIFEST_DIR").unwrap();
    println!(
        "cargo:rustc-env=PHASESMITH_ENGINE={}",
        phasesmith_engine(&root)
    );
}
