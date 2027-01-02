//! Live search bar model for the Files application.
//!
//! Backed by the shared [`TextField`] control. Filters directory entries
//! case-insensitively by substring match against the file name or relative
//! path so both current-directory and recursive matches work cleanly.

use crate::wm::controls::text_field::TextField;
use alloc::string::String;
use alloc::vec::Vec;

/// One searchable filesystem item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchItem {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
}

/// Live search state for Files.
#[derive(Debug, Clone, Default)]
pub struct SearchBar {
    pub field: TextField,
    pub active: bool,
    pub recursive: bool,
}

impl SearchBar {
    /// Create a new inactive search bar.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            field: TextField::new(),
            active: false,
            recursive: true,
        }
    }

    /// Open and focus the search bar.
    pub fn open(&mut self) {
        self.active = true;
    }

    /// Clear the query and close the search bar.
    pub fn clear(&mut self) {
        self.field.set("");
        self.active = false;
    }

    /// Current trimmed query text.
    #[must_use]
    pub fn query(&self) -> &str {
        self.field.text().trim()
    }

    /// Return whether `name` matches the current query (case-insensitive).
    /// Returns `true` when the query is empty.
    #[must_use]
    pub fn matches(&self, name: &str) -> bool {
        let q = self.query();
        if q.is_empty() {
            return true;
        }
        contains_lower_ascii(name, &to_lower_ascii(q))
    }

    /// Filter `items` by case-insensitive substring match against `name` (or
    /// full `path` when `recursive` is enabled). An empty query returns all
    /// items.
    #[must_use]
    pub fn filter<'a>(&self, items: &'a [SearchItem]) -> Vec<&'a SearchItem> {
        let q = self.query();
        if q.is_empty() {
            return items.iter().collect();
        }
        let needle = to_lower_ascii(q);
        items
            .iter()
            .filter(|item| matches_item(item, &needle, self.recursive))
            .collect()
    }
}

fn matches_item(item: &SearchItem, needle_lower: &str, recursive: bool) -> bool {
    if contains_lower_ascii(&item.name, needle_lower) {
        return true;
    }
    recursive && contains_lower_ascii(&item.path, needle_lower)
}

fn to_lower_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        out.push(b.to_ascii_lowercase() as char);
    }
    out
}

fn contains_lower_ascii(haystack: &str, needle_lower: &str) -> bool {
    let h = to_lower_ascii(haystack);
    h.contains(needle_lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_items() -> Vec<SearchItem> {
        alloc::vec![
            SearchItem {
                path: String::from("/sd/notes/todo.txt"),
                name: String::from("todo.txt"),
                is_dir: false,
            },
            SearchItem {
                path: String::from("/sd/pics/Photo.PNG"),
                name: String::from("Photo.PNG"),
                is_dir: false,
            },
            SearchItem {
                path: String::from("/sd/projects/lobster"),
                name: String::from("lobster"),
                is_dir: true,
            },
        ]
    }

    #[test]
    fn empty_query_returns_all_items() {
        let bar = SearchBar::new();
        let items = sample_items();
        assert_eq!(bar.filter(&items).len(), 3);
    }

    #[test]
    fn case_insensitive_name_and_recursive_path_match() {
        let mut bar = SearchBar::new();
        bar.open();
        bar.field.set("photo");
        let items = sample_items();
        let res = bar.filter(&items);
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].name, "Photo.PNG");

        // Recursive match on parent folder name "notes".
        bar.field.set("NOTES");
        let res = bar.filter(&items);
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].name, "todo.txt");

        // Non-recursive disables parent-path match.
        bar.recursive = false;
        assert!(bar.filter(&items).is_empty());
    }

    #[test]
    fn matches_single_name_case_insensitively() {
        let mut bar = SearchBar::new();
        assert!(bar.matches("README.md"));
        bar.open();
        bar.field.set("read");
        assert!(bar.matches("README.md"));
        assert!(!bar.matches("Cargo.toml"));
    }

    #[test]
    fn clear_resets_query_and_active_flag() {
        let mut bar = SearchBar::new();
        bar.open();
        bar.field.set("abc");
        bar.clear();
        assert!(!bar.active);
        assert_eq!(bar.query(), "");
    }
}
