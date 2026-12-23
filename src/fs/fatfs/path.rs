//! Path parsing and canonicalisation for the FAT32 volume.

use super::FatError;
use alloc::string::String;
use alloc::vec::Vec;

/// Split an absolute path into components, tolerating repeated and trailing '/'.
pub(super) fn components(path: &str) -> Result<Vec<&str>, FatError> {
    if path.is_empty() {
        return Ok(Vec::new());
    }
    if !path.starts_with('/') {
        return Err(FatError::NotFound);
    }
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    Ok(parts)
}

/// Join components back into an absolute path.
pub(super) fn join_path(parts: &[&str]) -> String {
    let mut out = String::from("/");
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push('/');
        }
        out.push_str(part);
    }
    out
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn splits_root() {
        let empty: Vec<&str> = Vec::new();
        assert_eq!(components("/").unwrap(), empty);
        assert_eq!(components("").unwrap(), empty);
    }

    #[test]
    fn splits_absolute() {
        assert_eq!(components("/a/b").unwrap(), vec!["a", "b"]);
        assert_eq!(components("/a/b/").unwrap(), vec!["a", "b"]);
        assert_eq!(components("//a///b//").unwrap(), vec!["a", "b"]);
    }

    #[test]
    fn rejects_relative() {
        assert!(components("a/b").is_err());
        assert!(components("a").is_err());
    }

    #[test]
    fn join_works() {
        assert_eq!(join_path(&[]), "/");
        assert_eq!(join_path(&["a"]), "/a");
        assert_eq!(join_path(&["a", "b"]), "/a/b");
    }
}
