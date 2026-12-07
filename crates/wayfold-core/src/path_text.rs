//! Text forms of paths for the Copy Path commands (FW-06). Pure string work, no I/O.

use crate::fs::display_path;
use std::fmt::Write as _;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathText {
    /// `/a b/c` as is.
    Posix,
    /// `"/a b/c"`, safe to paste into a POSIX shell.
    Quoted,
    /// `file:///a%20b/c`.
    FileUrl,
    /// Relative to a base folder, with `..` when the path is outside it.
    Relative,
    /// The last component only.
    Name,
}

/// The paths in `form`, one per line; `base` is the folder `Relative` is taken from.
pub fn paths_text(paths: &[PathBuf], base: &Path, form: PathText) -> String {
    paths.iter().map(|p| path_text(p, base, form)).collect::<Vec<_>>().join("\n")
}

fn path_text(path: &Path, base: &Path, form: PathText) -> String {
    match form {
        PathText::Posix => display_path(path),
        PathText::Quoted => shell_quoted(&display_path(path)),
        PathText::FileUrl => file_url(path),
        PathText::Relative => relative(path, base).display().to_string(),
        PathText::Name => path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned()),
    }
}

/// Inside double quotes a shell still expands `$` and `` ` `` and ends at `"`, so those and `\` are escaped.
// shortcut: interactive bash/zsh still expand `!` inside double quotes; switch to single quotes if users paste such names.
fn shell_quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        if matches!(c, '"' | '\\' | '$' | '`') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// Percent-encodes every byte except RFC 3986 unreserved characters and `/`.
fn file_url(path: &Path) -> String {
    let mut out = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn relative(path: &Path, base: &Path) -> PathBuf {
    let path: Vec<Component> = path.components().collect();
    let base: Vec<Component> = base.components().collect();
    let common = path.iter().zip(&base).take_while(|(a, b)| a == b).count();
    let ups = std::iter::repeat_n(Component::ParentDir, base.len() - common);
    let rel: PathBuf = ups.chain(path[common..].iter().copied()).collect();
    if rel.as_os_str().is_empty() { PathBuf::from(".") } else { rel }
}

/// `%XX` escapes to bytes; `None` for a broken escape.
pub(crate) fn percent_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len());
    let mut bytes = input.iter();
    while let Some(&byte) = bytes.next() {
        if byte == b'%' {
            let high = hex_value(*bytes.next()?)?;
            let low = hex_value(*bytes.next()?)?;
            out.push(high << 4 | low);
        } else {
            out.push(byte);
        }
    }
    Some(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    (byte as char).to_digit(16).map(|digit| digit as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(path: &str, form: PathText) -> String {
        paths_text(&[PathBuf::from(path)], Path::new("/work/dir"), form)
    }

    #[test]
    fn quoted_escapes_what_a_shell_would_expand_inside_double_quotes() {
        assert_eq!(text("/a b/c", PathText::Quoted), r#""/a b/c""#);
        assert_eq!(text(r#"/a "q" \ $HOME `x`"#, PathText::Quoted), r#""/a \"q\" \\ \$HOME \`x\`""#);
        assert_eq!(text("/ü/日本", PathText::Quoted), "\"/ü/日本\"");
    }

    #[test]
    fn file_url_percent_encodes_spaces_quotes_and_unicode_bytes() {
        assert_eq!(text("/a b/c.txt", PathText::FileUrl), "file:///a%20b/c.txt");
        assert_eq!(text("/q\"'#?%", PathText::FileUrl), "file:///q%22%27%23%3F%25");
        assert_eq!(text("/ü", PathText::FileUrl), "file:///%C3%BC");
    }

    #[test]
    fn relative_is_taken_from_the_base_and_climbs_out_of_it() {
        assert_eq!(text("/work/dir/a b.txt", PathText::Relative), "a b.txt");
        assert_eq!(text("/work/dir/sub/ü \"x\"", PathText::Relative), "sub/ü \"x\"");
        assert_eq!(text("/work/other/f", PathText::Relative), "../other/f");
        assert_eq!(text("/work", PathText::Relative), "..");
        assert_eq!(text("/work/dir", PathText::Relative), ".");
    }

    #[test]
    fn name_is_the_last_component_and_the_root_keeps_its_path() {
        assert_eq!(text("/a/b c \"d\".txt", PathText::Name), "b c \"d\".txt");
        assert_eq!(text("/a/日本", PathText::Name), "日本");
        assert_eq!(text("/", PathText::Name), "/");
    }

    #[test]
    fn a_server_path_is_copied_as_its_sftp_address_and_relative_stays_relative() {
        let (base, file) =
            (crate::fs::virtual_path("me@h:22", Path::new("/srv")), crate::fs::virtual_path("me@h:22", Path::new("/srv/a b")));
        let copied = |form| paths_text(std::slice::from_ref(&file), &base, form);
        assert_eq!(copied(PathText::Posix), "sftp://me@h/srv/a b");
        assert_eq!(copied(PathText::Quoted), "\"sftp://me@h/srv/a b\"");
        assert_eq!(copied(PathText::Relative), "a b");
    }

    #[test]
    fn several_paths_are_joined_by_newlines() {
        let paths = [PathBuf::from("/work/dir/a"), PathBuf::from("/work/dir/b c")];
        assert_eq!(paths_text(&paths, Path::new("/work/dir"), PathText::Posix), "/work/dir/a\n/work/dir/b c");
        assert_eq!(paths_text(&paths, Path::new("/work/dir"), PathText::Name), "a\nb c");
    }
}
