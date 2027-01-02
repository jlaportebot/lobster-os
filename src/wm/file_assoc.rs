//! Central file-extension to application associations.
//!
//! Maps file names and paths to the built-in application that should open
//! them when double-clicked or launched from Files.

/// Built-in application targets for file associations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssociatedApp {
    /// Text & code editor.
    Editor,
    /// Image viewer (PNG, JPEG, BMP).
    ImageViewer,
    /// Web / HTML viewer.
    Browser,
    /// Terminal (runnable scripts and executables).
    Terminal,
    /// No registered handler for this extension.
    Unknown,
}

impl AssociatedApp {
    /// Human-readable application name.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Editor => "Editor",
            Self::ImageViewer => "Image Viewer",
            Self::Browser => "Browser",
            Self::Terminal => "Terminal",
            Self::Unknown => "Unknown",
        }
    }
}

/// Extract the lowercase ASCII file extension (without the leading dot) from a path.
#[must_use]
pub fn extension_of(path: &str) -> Option<&str> {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let (stem, ext) = file_name.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    Some(ext)
}

/// Return the [`AssociatedApp`] for a given file path.
///
/// Matches extensions case-insensitively. When `is_executable` is `true` and
/// the extension is not otherwise mapped to a viewer/editor, returns
/// [`AssociatedApp::Terminal`].
#[must_use]
pub fn app_for_path(path: &str, is_executable: bool) -> AssociatedApp {
    if let Some(ext) = extension_of(path) {
        let app = app_for_extension(ext);
        if app != AssociatedApp::Unknown {
            return app;
        }
    }
    if is_executable {
        AssociatedApp::Terminal
    } else {
        AssociatedApp::Unknown
    }
}

/// Map a file extension (without leading dot, case-insensitive) to an app.
#[must_use]
pub fn app_for_extension(ext: &str) -> AssociatedApp {
    if eq_ignore_case_any(ext, &["txt", "rs", "md", "c", "py", "json", "toml", "log"]) {
        AssociatedApp::Editor
    } else if eq_ignore_case_any(ext, &["png", "jpg", "jpeg", "bmp"]) {
        AssociatedApp::ImageViewer
    } else if eq_ignore_case_any(ext, &["html", "htm"]) {
        AssociatedApp::Browser
    } else if eq_ignore_case_any(ext, &["sh", "elf", "bin"]) {
        AssociatedApp::Terminal
    } else {
        AssociatedApp::Unknown
    }
}

fn eq_ignore_case_any(ext: &str, candidates: &[&str]) -> bool {
    candidates.iter().any(|c| ext.eq_ignore_ascii_case(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_editor_extensions_case_insensitively() {
        for path in [
            "/sd/readme.TXT",
            "main.rs",
            "/home/notes.md",
            "foo.c",
            "script.py",
            "cfg.json",
            "Cargo.toml",
            "boot.LOG",
        ] {
            assert_eq!(app_for_path(path, false), AssociatedApp::Editor, "{path}");
        }
    }

    #[test]
    fn maps_image_and_browser_extensions() {
        assert_eq!(
            app_for_path("/sd/pic.PNG", false),
            AssociatedApp::ImageViewer
        );
        assert_eq!(app_for_path("photo.jpg", false), AssociatedApp::ImageViewer);
        assert_eq!(
            app_for_path("photo.jpeg", false),
            AssociatedApp::ImageViewer
        );
        assert_eq!(app_for_path("old.bmp", false), AssociatedApp::ImageViewer);
        assert_eq!(app_for_path("index.html", false), AssociatedApp::Browser);
        assert_eq!(app_for_path("page.HTM", false), AssociatedApp::Browser);
    }

    #[test]
    fn maps_executables_and_unknown() {
        assert_eq!(app_for_path("run.sh", false), AssociatedApp::Terminal);
        assert_eq!(app_for_path("app.elf", false), AssociatedApp::Terminal);
        assert_eq!(app_for_path("/bin/hello", true), AssociatedApp::Terminal);
        assert_eq!(app_for_path(".hidden", false), AssociatedApp::Unknown);
        assert_eq!(app_for_path("archive.tar", false), AssociatedApp::Unknown);
    }
}
