//! The working directory and path forms.

use crate::shell::prelude::*;

static mut CWD: [u8; MAX_CWD_LEN] = [b'/'; MAX_CWD_LEN];

static mut CWD_LEN: usize = 1;

pub fn cwd() -> &'static str {
    unsafe {
        if CWD_LEN == 0 || CWD[0] == 0 {
            CWD[0] = b'/';
            CWD_LEN = 1;
        }
        core::str::from_utf8(&CWD[..CWD_LEN]).unwrap_or("/")
    }
}

/// Change the working directory; false (and no change) if the path is too
/// long to keep whole.
pub fn set_cwd(path: &str) -> bool {
    let len = path.len();
    if len > MAX_CWD_LEN {
        return false;
    }
    // SAFETY: the shell runs only from the single-core main loop.
    unsafe {
        CWD[..len].copy_from_slice(path.as_bytes());
        CWD_LEN = len;
    }
    true
}

/// Expand a leading `~` (alone or `~/...`) to the home path.
fn expand_tilde(path: &str) -> alloc::borrow::Cow<'_, str> {
    if path == "~" {
        return alloc::borrow::Cow::Owned(crate::users::home_path());
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return alloc::borrow::Cow::Owned(alloc::format!("{}/{}", crate::users::home_path(), rest));
    }
    alloc::borrow::Cow::Borrowed(path)
}

pub(in crate::shell) fn resolve_path(path: &str) -> alloc::string::String {
    let path = &*expand_tilde(path);
    if path.starts_with('/') {
        alloc::string::String::from(path)
    } else {
        let mut full = alloc::string::String::from(cwd());
        if !full.ends_with('/') {
            full.push('/');
        }
        full.push_str(path);
        normalize_path(&full)
    }
}

pub(in crate::shell) fn normalize_path(path: &str) -> alloc::string::String {
    let mut parts: alloc::vec::Vec<&str> = alloc::vec::Vec::new();
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => {
                parts.push(component);
            }
        }
    }
    let mut result = alloc::string::String::from("/");
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            result.push('/');
        }
        result.push_str(part);
    }
    result
}
