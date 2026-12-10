//! Zero-dependency `build.rs` helpers shared across Kindle apps:
//! - mtime-preserving [`write_if_changed`] for incremental Cargo builds.

use std::fs;
use std::io;
use std::path::Path;

/// Write `content` to `path` only if the existing file differs (or does not
/// exist), avoiding spurious mtime updates that force full downstream rebuilds.
pub fn write_if_changed(path: &Path, content: &[u8]) -> io::Result<bool> {
    if let Ok(existing) = fs::read(path)
        && existing == content
    {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_if_changed_is_deterministic() {
        let dir = std::env::temp_dir().join(format!("kdk-build-support-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let file = dir.join("gen.rs");
        assert!(write_if_changed(&file, b"hello").unwrap());
        assert!(!write_if_changed(&file, b"hello").unwrap());
        assert!(write_if_changed(&file, b"world").unwrap());
        assert_eq!(fs::read(&file).unwrap(), b"world");
        let _ = fs::remove_dir_all(&dir);
    }
}
