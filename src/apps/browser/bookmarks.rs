//! Bookmarks and history persisted under `/etc/browser/`.

use super::history::History;
use alloc::string::String;
use alloc::vec::Vec;

const DIR: &str = "/etc/browser";
const BOOKMARKS_FILE: &str = "/etc/browser/bookmarks";
const HISTORY_FILE: &str = "/etc/browser/history";
/// History entries written to disk.
const PERSISTED_HISTORY: usize = 20;

/// Parse a one-URL-per-line file, skipping blanks.
#[must_use]
pub fn parse_lines(data: &[u8]) -> Vec<String> {
    core::str::from_utf8(data)
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

/// Serialise URLs one per line.
#[must_use]
pub fn join_lines(items: &[String]) -> String {
    let mut body = String::new();
    for item in items {
        body.push_str(item);
        body.push('\n');
    }
    body
}

/// Load the saved bookmarks (empty when none were saved).
///
/// # Errors
/// The file exists but cannot be read as text; saving would erase it.
pub fn load() -> Result<Vec<String>, String> {
    let data = crate::apps::load::read_for_edit(BOOKMARKS_FILE)
        .map_err(|err| alloc::format!("cannot read {BOOKMARKS_FILE}: {err}"))?
        .unwrap_or_default();
    if core::str::from_utf8(&data).is_err() {
        return Err(alloc::format!("{BOOKMARKS_FILE} is not UTF-8 text"));
    }
    Ok(parse_lines(&data))
}

/// Save the bookmarks; a failure is shown to the user, never fatal.
pub fn save(items: &[String]) {
    let _ = crate::vfs::api::create_dir(DIR);
    let text = join_lines(items);
    crate::apps::save::write_or_notify("Browser", BOOKMARKS_FILE, text.as_bytes());
}

/// Persist the most recent history entries.
pub fn save_history(history: &History) {
    let entries = history.entries();
    let start = entries.len().saturating_sub(PERSISTED_HISTORY);
    let _ = crate::vfs::api::create_dir(DIR);
    let text = join_lines(&entries[start..]);
    crate::apps::save::write_or_notify("Browser", HISTORY_FILE, text.as_bytes());
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn lines_round_trip_and_skip_blanks() {
        let items = alloc::vec![String::from("http://a"), String::from("https://b/c")];
        let text = join_lines(&items);
        assert_eq!(parse_lines(text.as_bytes()), items);
        assert_eq!(parse_lines(b"\n  \nhttp://x \n"), ["http://x"]);
        assert!(parse_lines(&[0xff, 0xfe]).is_empty());
    }
}
