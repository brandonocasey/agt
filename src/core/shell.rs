//! Quoting for commands shown to a person or an agent to paste into a shell.

/// A word the shell reads back unchanged: as is when it holds only safe characters, else in
/// single quotes. Branch names come from other people's PRs and may hold `;` or `$(`.
pub fn quote(word: &str) -> String {
    let safe = |ch: char| ch.is_ascii_alphanumeric() || "_-./@:+,=%".contains(ch);
    if !word.is_empty() && word.chars().all(safe) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests;
