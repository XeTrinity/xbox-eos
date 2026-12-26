//! Finds out what the recompiler's output depends on besides its input and the
//! host's processor, so that the next build can use the code this one kept:
//!
//! - the source of this crate and of the project's crates it uses,
//! - the exact versions of the libraries,
//! - the compiler and its flags, which decide where fields of a struct are.

use std::collections::BTreeSet;
use std::fs::read_to_string;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Each workspace has its own. They are to be on the same versions, and with
/// both in the key it does not matter which one this build uses.
pub const LOCKS: [&str; 2] = ["../../Cargo.lock", "../../launcher/src-tauri/Cargo.lock"];

fn main() {
    let mut key = DefaultHasher::new();
    let mut own = BTreeSet::new();
    for path in LOCKS {
        let lock = read(Path::new(path));
        let (ours, libraries) = needed(&lock, "xe-jit");
        libraries.hash(&mut key);
        own.extend(ours.into_iter().map(String::from));
    }
    for name in &own {
        let dir = Path::new("..").join(name);
        for path in [dir.join("Cargo.toml"), dir.join("src")] {
            hash_all(&path, &mut key);
        }
    }
    read(Path::new("build.rs")).hash(&mut key);
    let env = |name| std::env::var(name).unwrap_or_else(|e| panic!("{name}: {e}"));
    let rustc = Command::new(env("RUSTC")).arg("-vV").output().expect("the compiler should tell its version");
    assert!(rustc.status.success(), "rustc -vV failed");
    rustc.stdout.hash(&mut key);
    ["TARGET", "OPT_LEVEL", "CARGO_ENCODED_RUSTFLAGS"].map(env).hash(&mut key);
    println!("cargo::rustc-env=XE_JIT_BUILD={:016x}", key.finish());
}

fn read(path: &Path) -> String {
    println!("cargo::rerun-if-changed={}", path.display());
    read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).replace("\r\n", "\n")
}

/// Names and contents, in an order that is the same everywhere.
fn hash_all(path: &Path, key: &mut DefaultHasher) {
    if !path.is_dir() {
        path.file_name().hash(key);
        return read(path).hash(key);
    }
    // For files that are added.
    println!("cargo::rerun-if-changed={}", path.display());
    let entries = path.read_dir().unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut all: Vec<PathBuf> = entries.map(|e| e.unwrap().path()).collect();
    all.sort();
    all.len().hash(key);
    path.file_name().hash(key);
    all.iter().for_each(|p| hash_all(p, key));
}

/// Name, version, source and checksum.
type Library<'a> = [Option<&'a str>; 4];

/// What `root` needs according to a Cargo.lock, itself included: the names of
/// the project's own packages, and all others.
pub fn needed<'a>(lock: &'a str, root: &'a str) -> (BTreeSet<&'a str>, BTreeSet<Library<'a>>) {
    let field = |package: &'a str, name: &str| package.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(" = \"")?.strip_suffix('"'));
    let packages: Vec<&str> = lock.split("\n\n").map(str::trim).filter(|p| p.starts_with("[[package]]")).collect();
    let (mut own, mut libraries) = (BTreeSet::new(), BTreeSet::new());
    let mut left = vec![root];
    while let Some(wanted) = left.pop() {
        // The version is only there if there are several.
        let mut words = wanted.split(' ');
        let (name, version) = (words.next(), words.next());
        let fits = |p: &&&'a str| field(p, "name") == name && (version.is_none() || field(p, "version") == version);
        let package = packages.iter().find(fits).unwrap_or_else(|| panic!("{wanted} is not in Cargo.lock"));
        let new = match field(package, "source") {
            Some(_) => libraries.insert(["name", "version", "source", "checksum"].map(|n| field(package, n))),
            None => own.insert(name.unwrap()),
        };
        if new {
            left.extend(package.lines().filter_map(|l| l.strip_prefix(" \"")?.strip_suffix("\",")));
        }
    }
    (own, libraries)
}
