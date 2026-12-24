//! What the emulator keeps to load faster: translated code and shaders. It is made
//! again when it is missing.

use std::io::{ErrorKind, Result};
use std::path::{Path, PathBuf};

pub fn folder(home: &Path) -> PathBuf {
    home.join("cache")
}

pub fn bytes(home: &Path) -> u64 {
    let files = std::fs::read_dir(folder(home)).into_iter().flatten().flatten();
    files.filter_map(|f| f.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
}

/// Delete it. No console may be using it.
pub fn clear(home: &Path) -> Result<()> {
    match std::fs::remove_dir_all(folder(home)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_takes_the_cache_and_nothing_else() {
        let home = std::env::temp_dir().join(format!("xe-boot-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(folder(&home)).unwrap();
        std::fs::write(folder(&home).join("code"), [0; 1000]).unwrap();
        std::fs::write(folder(&home).join("code.index"), [0; 24]).unwrap();
        std::fs::write(home.join("nand.bin"), "kept").unwrap();
        assert_eq!(bytes(&home), 1024);
        clear(&home).unwrap();
        assert_eq!(bytes(&home), 0);
        clear(&home).expect("there is nothing to clear, which is fine");
        assert_eq!(std::fs::read(home.join("nand.bin")).unwrap(), b"kept");
        std::fs::remove_dir_all(&home).unwrap();
    }
}
