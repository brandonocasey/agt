//! The HTTP status a CLI reports in its error text.

/// The HTTP status a CLI reports in its error text: the `(HTTP nnn)` suffix, as in
/// `gh: Not Found (HTTP 404)` and `glab: 404 Project Not Found (HTTP 404)`, or a bare
/// `HTTP nnn` that starts a line or directly follows the `gh: `/`glab: ` prefix. Other numbers
/// in the text (a URL's `pulls/412/reviews`, a port) are not statuses.
pub(super) fn status_in(stderr: &str) -> Option<u16> {
    let three = |digits: &str| -> Option<u16> {
        let digits = digits.get(..3)?;
        let status: u16 = digits.parse().ok()?;
        (400..600).contains(&status).then_some(status)
    };
    let suffix = stderr.match_indices("(HTTP ").find_map(|(at, marker)| {
        let (digits, _) = stderr[at + marker.len()..].split_once(')')?;
        (digits.len() == 3).then(|| three(digits)).flatten()
    });
    let bare = || {
        stderr.lines().find_map(|line| {
            let line = line.trim_start();
            let line = ["gh: ", "glab: "]
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix))
                .unwrap_or(line);
            let digits = line.strip_prefix("HTTP ")?;
            let after = digits.get(3..)?;
            (!after.starts_with(|c: char| c.is_ascii_digit()))
                .then(|| three(digits))
                .flatten()
        })
    };
    Some(as_seen_by_retries(suffix.or_else(bare)?, stderr))
}

/// GitHub answers a rate limit or abuse detection with 403, which is worth retrying later,
/// unlike a real 403.
pub(crate) fn as_seen_by_retries(status: u16, text: &str) -> u16 {
    let text = text.to_ascii_lowercase();
    if status == 403
        && ["rate limit", "abuse detection", "secondary rate limit"]
            .iter()
            .any(|marker| text.contains(marker))
    {
        429
    } else {
        status
    }
}

#[cfg(test)]
mod tests;
