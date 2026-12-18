//! tea's logins: which login serves a host, and tea's HTTP errors.

use super::cli::Cli;
use super::status::as_seen_by_retries;
use serde_json::Value;

use super::TransportError;

/// The arguments that make `tea` print its logins as JSON.
///
/// unverified: `tea logins list --output json` prints an array of objects whose `name` and `url`
/// keys (any case) name the login and its server, and no token.
pub const TEA_LOGINS_LIST: &[&str] = &["logins", "list", "--output", "json"];

/// One login of `tea logins list`.
#[derive(Debug, PartialEq, Eq)]
pub struct TeaLogin {
    pub name: String,
    /// The lowercase host of the login's URL.
    pub host: String,
    pub user: Option<String>,
    pub default: bool,
}

/// The logins in the JSON `tea logins list` printed; none for output that is not a list.
pub fn parse_tea_logins(json: &str) -> Vec<TeaLogin> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let field = |name: &str| {
                item.as_object()?
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value)
            };
            let text = |name: &str| field(name)?.as_str().map(str::to_owned);
            Some(TeaLogin {
                name: text("name")?,
                host: host_of_url(&text("url")?),
                user: text("user"),
                default: field("default") == Some(&Value::Bool(true))
                    || text("default").is_some_and(|flag| flag == "true"),
            })
        })
        .collect()
}

/// The lowercase host (with a port, if any) of a server URL.
fn host_of_url(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or_default();
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    host.to_ascii_lowercase()
}

/// The port of a login's host (`git.example.com:3000`), if it has one.
fn port_of(host: &str) -> Option<&str> {
    let (_, port) = host.rsplit_once(':')?;
    (!port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit())).then_some(port)
}

/// The login that reaches `host`: one with exactly that host, else, for a `host` without a port,
/// one on that host name at any port (a git remote's host has no web port); the default one when
/// several do.
pub fn tea_login_for<'a>(logins: &'a [TeaLogin], host: &str) -> Option<&'a TeaLogin> {
    let name_only = port_of(host).is_none();
    logins
        .iter()
        .filter_map(|login| {
            let exact = login.host.eq_ignore_ascii_case(host);
            let same_name = name_only
                && port_of(&login.host).is_some()
                && login
                    .host
                    .rsplit_once(':')
                    .is_some_and(|(name, _)| name.eq_ignore_ascii_case(host));
            (exact || same_name).then_some((login, !exact))
        })
        .min_by_key(|(login, inexact)| (*inexact, !login.default))
        .map(|(login, _)| login)
}

/// The error for an HTTP status of 400 or more in the `HTTP/1.1 <code> <text>` line `tea api -i`
/// prints to stderr; `None` for any other answer.
pub(super) fn tea_refusal(stderr: &str, body: &[u8]) -> Option<TransportError> {
    let line = stderr.lines().find(|line| line.starts_with("HTTP/"))?;
    let answer = line.split_once(' ')?.1;
    let (code, text) = answer.split_once(' ').unwrap_or((answer, ""));
    let status = code.parse::<u16>().ok().filter(|status| *status >= 400)?;
    let body = String::from_utf8_lossy(body);
    Some(TransportError {
        status: Some(as_seen_by_retries(status, &body)),
        message: format!("tea api failed: {text} (HTTP {status}): {}", body.trim()),
        timed_out: false,
    })
}

/// The tea logins, or `None` when tea is missing or `tea logins list` fails.
pub fn tea_logins() -> Option<Vec<TeaLogin>> {
    Cli::tea()
        .text(TEA_LOGINS_LIST)
        .map(|out| parse_tea_logins(&out))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOGINS: &str = r#"[
        {"name": "codeberg.org", "url": "https://codeberg.org", "user": "me", "default": true},
        {"Name": "work", "URL": "https://Git.Example.com:3000/sub/", "User": "u2", "Default": false},
        {"name": "work2", "url": "https://git.example.com:3000", "default": "true"},
        {"url": "https://nameless.example.com"}
    ]"#;

    #[test]
    fn tea_logins_name_their_host_and_prefer_the_default() {
        let logins = parse_tea_logins(LOGINS);
        let names: Vec<&str> = logins.iter().map(|login| login.name.as_str()).collect();
        assert_eq!(names, ["codeberg.org", "work", "work2"]);
        assert_eq!(logins[1].host, "git.example.com:3000");
        assert_eq!(logins[0].user.as_deref(), Some("me"));
        let named = |host: &str| tea_login_for(&logins, host).map(|login| login.name.as_str());
        assert_eq!(named("codeberg.org"), Some("codeberg.org"));
        assert_eq!(named("GIT.example.com:3000"), Some("work2"));
        assert_eq!(named("git.example.com"), Some("work2"));
        assert_eq!(named("git.example.com:3001"), None);
        assert_eq!(named("nameless.example.com"), None);
    }

    #[test]
    fn a_login_on_the_exact_host_wins_over_one_with_a_port() {
        let logins = parse_tea_logins(
            r#"[{"name": "ported", "url": "https://git.example.com:3000", "default": true},
                {"name": "plain", "url": "https://git.example.com"}]"#,
        );
        let named = |host: &str| tea_login_for(&logins, host).map(|login| login.name.as_str());
        assert_eq!(named("git.example.com"), Some("plain"));
        assert_eq!(named("git.example.com:3000"), Some("ported"));
    }

    #[test]
    fn output_that_is_not_a_login_list_has_no_logins() {
        for text in ["", "not json", "{}", "[1, \"a\"]"] {
            assert!(parse_tea_logins(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn tea_turns_an_http_status_of_400_or_more_into_an_error_with_that_status() {
        let refused = |stderr: &str| tea_refusal(stderr, br#"{"message":"no"}"#);
        let error = refused("HTTP/1.1 405 Method Not Allowed\nContent-Type: x\n\n").unwrap();
        assert_eq!(error.status, Some(405));
        assert_eq!(
            error.message,
            r#"tea api failed: Method Not Allowed (HTTP 405): {"message":"no"}"#
        );
        assert_eq!(refused("HTTP/2.0 404\n").unwrap().status, Some(404));
        for ok in [
            "HTTP/1.1 200 OK\n\n",
            "HTTP/1.1 399 Odd\n",
            "",
            "warning: slow\n",
        ] {
            assert!(refused(ok).is_none(), "{ok}");
        }
    }
}
