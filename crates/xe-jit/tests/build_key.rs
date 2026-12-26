//! What the build script counts as deciding what recompiled code looks like.

#[path = "../build.rs"]
#[allow(dead_code)]
mod build;

use build::{LOCKS, needed};

const LOCK: &str = r#"version = 4

[[package]]
name = "jit"
version = "0.0.1"
dependencies = [
 "cpu",
 "maker 2.0.0",
]

[[package]]
name = "cpu"
version = "0.0.1"

[[package]]
name = "maker"
version = "1.0.0"
source = "registry"

[[package]]
name = "maker"
version = "2.0.0"
source = "registry"
dependencies = [
 "registers",
]

[[package]]
name = "registers"
version = "0.15.4"
source = "registry"
dependencies = [
 "maker 2.0.0",
]

[[package]]
name = "window"
version = "3.0.0"
source = "registry"
dependencies = [
 "maker 1.0.0",
]
"#;

#[test]
fn only_what_the_recompiler_uses_counts() {
    let before = needed(LOCK, "jit");
    assert_eq!(before.0.iter().copied().collect::<Vec<_>>(), ["cpu", "jit"]);
    assert_eq!(before.1.len(), 2);
    let changed = |from, to| needed(&LOCK.replace(from, to), "jit") != before;
    assert!(changed("0.15.4", "0.15.5"), "a library of a library");
    assert!(changed("2.0.0", "2.0.1"));
    assert!(!changed("3.0.0", "3.0.1"), "a library of the window");
    assert!(!changed("0.0.1", "0.0.2"), "a release of the emulator");
    // Cargo writes it like that once anything else needs another version.
    assert!(!changed("\"registers\",", "\"registers 0.15.4\","));
}

#[test]
fn both_programs_use_the_same_versions() {
    let locks = LOCKS.map(|path| std::fs::read_to_string(path).unwrap().replace("\r\n", "\n"));
    let [emulator, launcher] = locks.each_ref().map(|lock| needed(lock, "xe-jit"));
    assert!(["xe-jit", "xe-cpu"].iter().all(|name| emulator.0.contains(name)));
    assert!(["cranelift-codegen", "regalloc2"].iter().all(|name| emulator.1.iter().any(|p| p[0] == Some(name))));
    assert_eq!(emulator, launcher);
}
