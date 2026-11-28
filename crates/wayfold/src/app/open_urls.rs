//! Folder and file URLs that macOS asks Wayfold to open (spec 09, R2): `open <dir>`, or another app
//! opening a folder while Wayfold is the folder handler.

use std::path::PathBuf;

/// Existing local paths from `application:openURLs:` strings (`file:///Users/x/My%20Folder/`).
/// Anything else (other schemes, remote hosts, missing paths) is dropped with a log line.
pub fn parse_open_urls(urls: &[String]) -> Vec<PathBuf> {
    urls.iter()
        .filter_map(|s| {
            let path = url::Url::parse(s).ok().filter(|u| u.scheme() == "file").and_then(|u| u.to_file_path().ok());
            // NSURL sends folders with a trailing slash; collecting the components drops it, so the
            // path matches the same folder reached any other way (history, recents, view prefs).
            let path = path.filter(|p| p.exists()).map(|p| p.components().collect::<PathBuf>());
            if path.is_none() {
                tracing::warn!(url = %s, "ignored open request: not an existing local path");
            }
            path
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(p: &std::path::Path) -> String {
        url::Url::from_file_path(p).unwrap().to_string()
    }

    #[test]
    fn decodes_folders_and_files_and_drops_everything_else() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let spaced = root.join("My Folder 100%");
        std::fs::create_dir(&spaced).unwrap();
        let file = spaced.join("a#b.txt");
        std::fs::write(&file, b"x").unwrap();

        let urls = vec![
            format!("{}/", url(&spaced)), // trailing slash, as NSURL sends folders
            url(&file),
            url(&root.join("missing")),
            "https://example.com/x".into(),
            "file://otherhost/tmp".into(),
            "not a url".into(),
        ];
        assert!(urls[0].contains("My%20Folder%20100%25"), "fixture must be percent-encoded: {}", urls[0]);
        // Compared as strings: PathBuf equality ignores a trailing slash.
        let got: Vec<_> = parse_open_urls(&urls).into_iter().map(|p| p.into_os_string()).collect();
        assert_eq!(got, vec![spaced.into_os_string(), file.into_os_string()]);
    }
}
