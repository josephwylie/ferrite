//! A shell's title as its tab says it. What a shell or a program names its
//! window is its own words, but where those hold a path the tab names the
//! last of it, as Ferrite names every file.

/// `raw` for a tab, or `None` where it says nothing.
pub(super) fn tidy(raw: &str) -> Option<String> {
    let raw = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    // An elevated Windows console puts this before every title.
    let raw = raw.strip_prefix("Administrator: ").unwrap_or(&raw);
    let title = match whole_path(raw) {
        // A console names itself by its program's file.
        Some(path) => last(path).trim_end_matches(".exe").to_string(),
        None => raw.split(' ').map(word).collect::<Vec<_>>().join(" "),
    };
    (!title.is_empty()).then_some(title)
}

/// The path `title` is, spaces in it and all: alone, or after the
/// `user@host:` a prompt writes before it.
fn whole_path(title: &str) -> Option<&str> {
    let path = match title.split_once(':') {
        Some((host, path)) if host.contains('@') && !host.contains(' ') => path.trim_start(),
        _ => title,
    };
    let drive = |path: &str| {
        let bytes = path.as_bytes();
        bytes.len() > 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/')
    };
    // Another path or a flag after the first is a command's line.
    let more = [" /", " ~", " -", " \\"]
        .iter()
        .any(|next| path.contains(next));
    (!more && (drive(path) || path.starts_with(['/', '~']))).then_some(path)
}

fn last(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
}

/// One word of a title, cut to its last name where it is a path. Brackets
/// around it stay.
fn word(word: &str) -> String {
    let path = word.trim_start_matches('(').trim_end_matches(')');
    match whole_path(path) {
        Some(whole) => word.replacen(path, last(whole), 1),
        None => word.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::tidy;

    #[test]
    fn a_title_names_no_full_path() {
        for (raw, said) in [
            (
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                "powershell",
            ),
            (r"C:\Program Files\PowerShell\7\pwsh.exe", "pwsh"),
            (r"Administrator: C:\Program Files\PowerShell\7\pwsh.exe", "pwsh"),
            ("Administrator: npm run dev", "npm run dev"),
            ("jo@box: ~/dev/ferrite", "ferrite"),
            ("jo@box:/srv/my app/", "my app"),
            ("~", "~"),
            ("/", "/"),
            (
                "notes.txt (~/dev/ferrite) - VIM",
                "notes.txt (ferrite) - VIM",
            ),
            ("vim /etc/hosts", "vim hosts"),
            ("/usr/bin/less /etc/hosts", "less hosts"),
            ("npm run dev", "npm run dev"),
            ("Windows PowerShell", "Windows PowerShell"),
            ("read 1/2", "read 1/2"),
        ] {
            assert_eq!(tidy(raw).as_deref(), Some(said), "{raw}");
        }
        assert_eq!(tidy(" \t"), None);
    }
}
