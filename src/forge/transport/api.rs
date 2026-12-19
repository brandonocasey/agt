//! [`CliTransport`]: a [`Request`] as the arguments of the tool's `api` subcommand, and its reply.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, OnceLock};

use regex::Regex;
use serde_json::Value;

use super::cli::Cli;
use super::preview;
use super::tea::{TEA_LOGINS_LIST, TeaLogin, parse_tea_logins, tea_login_for, tea_refusal};
use super::{Response, Transport, TransportError};
use crate::core::error::ctx;
use crate::forge::service::{self, Endpoint, Request, Var};
use crate::store::model::Forge;

/// `gh`, `glab` or `tea` running `api` requests.
pub struct CliTransport {
    cli: Cli,
    /// Which tool the requests are for; each spells the `api` subcommand's flags differently.
    forge: Forge,
    /// The host a `tea api` call is for; only tea needs it.
    tea: Option<TeaHost>,
}

/// The host a `tea api` call is for, and the tea login that reaches it, found on first use.
struct TeaHost {
    host: String,
    login: OnceLock<std::result::Result<String, TransportError>>,
}

/// The logins `tea logins list` shows, read once per process. A failed read is not kept, so the
/// next call tries again.
fn cached_tea_logins(cli: &Cli) -> std::result::Result<&'static [TeaLogin], TransportError> {
    static LOGINS: OnceLock<Vec<TeaLogin>> = OnceLock::new();
    if let Some(logins) = LOGINS.get() {
        return Ok(logins);
    }
    let out = cli.run(TEA_LOGINS_LIST, None)?;
    Ok(LOGINS.get_or_init(|| parse_tea_logins(&String::from_utf8_lossy(&out))))
}

impl TeaHost {
    fn login(&self, cli: &Cli) -> std::result::Result<&str, TransportError> {
        self.login
            .get_or_init(|| {
                let logins = cached_tea_logins(cli)?;
                tea_login_for(logins, &self.host)
                    .map(|login| login.name.clone())
                    .ok_or_else(|| {
                        TransportError::new(format!(
                            "tea has no login for {}: run `{}`",
                            self.host,
                            service::kind(Forge::Forgejo).login_command(Some(&self.host))
                        ))
                    })
            })
            .as_deref()
            .map_err(Clone::clone)
    }
}

impl CliTransport {
    pub fn gh(host: &str) -> Self {
        Self {
            cli: Cli::gh(host),
            forge: Forge::Github,
            tea: None,
        }
    }

    pub fn glab(host: &str) -> Self {
        Self {
            cli: Cli::glab(host),
            forge: Forge::Gitlab,
            tea: None,
        }
    }

    pub fn tea(host: &str) -> Self {
        Self {
            cli: Cli {
                host: Some(host.to_owned()),
                ..Cli::tea()
            },
            forge: Forge::Forgejo,
            tea: Some(TeaHost {
                host: host.to_owned(),
                login: OnceLock::new(),
            }),
        }
    }

    /// glab on the host it is configured for, or `GITLAB_HOST` when that is set.
    pub fn glab_configured() -> Self {
        Self {
            cli: Cli::glab_configured(),
            forge: Forge::Gitlab,
            tea: None,
        }
    }
}

impl CliTransport {
    /// Runs `args`. Once a gh rejects [`GH_ESCAPES`], this process drops it from every call.
    fn run_api(
        &self,
        mut args: Vec<String>,
        input: Option<&[u8]>,
    ) -> std::result::Result<(Vec<u8>, String), TransportError> {
        if GH_REJECTS_ESCAPES.load(Ordering::Relaxed) {
            args.retain(|arg| arg != GH_ESCAPES);
        }
        let result = self.run_args(&args, input);
        let rejected = format!("unknown flag: {GH_ESCAPES}");
        match result {
            Err(error)
                if args.iter().any(|arg| arg == GH_ESCAPES)
                    && error.message.contains(&rejected) =>
            {
                GH_REJECTS_ESCAPES.store(true, Ordering::Relaxed);
                args.retain(|arg| arg != GH_ESCAPES);
                self.run_args(&args, input)
            }
            result => result,
        }
    }

    fn run_args(
        &self,
        args: &[String],
        input: Option<&[u8]>,
    ) -> std::result::Result<(Vec<u8>, String), TransportError> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.cli.run_with_stderr(&args, input)
    }
}

/// Whether this process found that gh rejects [`GH_ESCAPES`].
static GH_REJECTS_ESCAPES: AtomicBool = AtomicBool::new(false);

impl Transport for CliTransport {
    fn send(&self, request: &Request) -> std::result::Result<Response, TransportError> {
        if preview::active() && request.is_write() {
            preview::record(self.render(request), request.body.as_ref());
            return Ok(Response { body: Value::Null });
        }
        if let Some(tea) = &self.tea {
            if matches!(request.endpoint, Endpoint::Graphql(_)) {
                return Err(TransportError::new("tea has no GraphQL endpoint"));
            }
            tea.login(&self.cli)?;
        }
        let input = request
            .body
            .as_ref()
            .map(|body| serde_json::to_vec(body).map_err(ctx("serialize request")))
            .transpose()?;
        let (output, stderr) = self.run_api(self.render(request), input.as_deref())?;
        if self.tea.is_some()
            && let Some(refusal) = tea_refusal(&stderr, &output)
        {
            return Err(self.cli.with_login_hint(refusal));
        }
        Ok(Response {
            body: read_body(self.cli.name, request, &output)?,
        })
    }

    fn render(&self, request: &Request) -> Vec<String> {
        match self.forge {
            Forge::Github => gh_args(request),
            Forge::Gitlab => glab_args(request),
            Forge::Forgejo => {
                // A dry run names the host where no login was found.
                let login = self
                    .tea
                    .as_ref()
                    .map_or("", |tea| tea.login(&self.cli).unwrap_or(tea.host.as_str()));
                tea_args(request, login)
            }
        }
    }
}

/// Terminal escape sequences and control characters, except newline, tab and carriage return. An
/// unterminated string sequence ends at the line end.
static TERMINAL_ESCAPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b[\]PX^_][^\x07\x1b\n]*(?:\x07|\x1b\\)?|\x1b[ -/]*[0-~]|[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]|[\x{80}-\x{9f}]",
    )
    .expect("valid pattern")
});

/// `text` without escapes and control characters. `\r\n` and a lone `\r` each become one newline.
fn without_escapes(text: &str) -> String {
    TERMINAL_ESCAPE
        .replace_all(text, "")
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

/// The JSON a CLI printed for `request`, with pages of a paginated read joined. A raw read gives
/// text without escape sequences.
fn read_body(
    name: &str,
    request: &Request,
    output: &[u8],
) -> std::result::Result<Value, TransportError> {
    if request.raw {
        return Ok(Value::String(without_escapes(&String::from_utf8_lossy(
            output,
        ))));
    }
    if request.paginate {
        // One JSON array per page.
        let mut items = Vec::new();
        for page in serde_json::Deserializer::from_slice(output).into_iter::<Value>() {
            match page.map_err(ctx(format!("parse {name} output")))? {
                Value::Array(page) => items.extend(page),
                other => {
                    return Err(TransportError::new(format!(
                        "{name} printed a non-array page: {other}"
                    )));
                }
            }
        }
        return Ok(Value::Array(items));
    }
    if output.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    let value: Value =
        serde_json::from_slice(output).map_err(ctx(format!("parse {name} output")))?;
    if let Some(errors) = value.get("errors").filter(|errors| !errors.is_null()) {
        return Err(TransportError::new(format!(
            "{name} returned errors: {errors}"
        )));
    }
    Ok(value)
}

fn graphql_args(vars: &[Var]) -> impl Iterator<Item = String> + '_ {
    vars.iter().flat_map(|var| {
        [
            if var.typed { "-F" } else { "-f" }.to_owned(),
            format!("{}={}", var.name, var.value),
        ]
    })
}

/// How a CLI spells the flags of its `api` subcommand.
struct ApiFlags {
    method: &'static str,
    /// What follows the path to send the request body from stdin.
    json_input: &'static [&'static str],
    /// What precedes the file in a file upload, and what the file path follows in its argument.
    file_input: (&'static [&'static str], &'static str),
    /// What a raw (text) read adds to the arguments.
    raw: &'static [&'static str],
}

/// The `gh api` flag that prints a reply with terminal escape sequences. Since 2.97.0, gh refuses
/// to print one without it.
const GH_ESCAPES: &str = "--allow-escape-sequences";

const GH_FLAGS: ApiFlags = ApiFlags {
    method: "--method",
    json_input: &["--input", "-"],
    file_input: (
        &["-H", "Content-Type: application/octet-stream", "--input"],
        "",
    ),
    raw: &[GH_ESCAPES],
};

const GLAB_FLAGS: ApiFlags = ApiFlags {
    method: "-X",
    json_input: &["-H", "Content-Type: application/json", "--input", "-"],
    file_input: (&["--form"], "file=@"),
    raw: &[],
};

fn api_args(request: &Request, flags: &ApiFlags) -> Vec<String> {
    let mut args = vec!["api".to_owned()];
    match &request.endpoint {
        Endpoint::Rest(path) => {
            args.extend([flags.method.to_owned(), request.method.as_str().to_owned()]);
            if request.paginate {
                args.push("--paginate".to_owned());
            }
            if request.raw {
                args.extend(flags.raw.iter().map(|arg| (*arg).to_owned()));
            }
            args.push(path.clone());
            if request.body.is_some() {
                args.extend(flags.json_input.iter().map(|arg| (*arg).to_owned()));
            }
            if let Some(file) = &request.file {
                let (before, prefix) = flags.file_input;
                args.extend(before.iter().map(|arg| (*arg).to_owned()));
                args.push(format!("{prefix}{}", file.display()));
            }
        }
        Endpoint::Graphql(vars) => {
            args.push("graphql".to_owned());
            args.extend(graphql_args(vars));
        }
    }
    args
}

/// The `gh api` arguments of a request.
pub fn gh_args(request: &Request) -> Vec<String> {
    api_args(request, &GH_FLAGS)
}

/// The `glab api` arguments of a request.
pub fn glab_args(request: &Request) -> Vec<String> {
    api_args(request, &GLAB_FLAGS)
}

/// The `tea api` arguments of a request, run with the tea login `login`.
///
/// `tea api` takes `--login <name>` to pick the login (it has no host flag), `-X` for the
/// method, `-d @-` for a body read from stdin and `-i` to print the HTTP status line to stderr
/// (tea exits 0 whatever the host answered), and its flags come before the endpoint.
pub fn tea_args(request: &Request, login: &str) -> Vec<String> {
    let mut args = ["api", "--login", login, "-i"].map(str::to_owned).to_vec();
    if let Endpoint::Rest(path) = &request.endpoint {
        args.extend(["-X".to_owned(), request.method.as_str().to_owned()]);
        if request.body.is_some() {
            args.extend(["-H", "Content-Type: application/json", "-d", "@-"].map(str::to_owned));
        }
        args.push(path.clone());
    }
    args
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::forge::service::Method;

    fn rest(method: Method, path: &str, body: Option<Value>) -> Request {
        Request::rest(method, path, body)
    }

    #[test]
    fn gh_renders_its_api_flags() {
        let get = rest(Method::Get, "repos/o/r", None);
        assert_eq!(gh_args(&get), ["api", "--method", "GET", "repos/o/r"]);
        let post = rest(Method::Post, "repos/o/r/x", Some(json!({})));
        assert_eq!(
            gh_args(&post),
            ["api", "--method", "POST", "repos/o/r/x", "--input", "-"]
        );
        let graphql = Request::graphql(vec![
            Var::text("owner", "o"),
            Var::typed("number", "7"),
            Var::text("query", "query Q{x}"),
        ]);
        assert_eq!(
            gh_args(&graphql),
            [
                "api",
                "graphql",
                "-f",
                "owner=o",
                "-F",
                "number=7",
                "-f",
                "query=query Q{x}"
            ]
        );
    }

    #[test]
    fn a_raw_read_drops_escape_sequences_and_control_characters_but_not_text() {
        for (raw, plain) in [
            ("\u{1b}[31;1mred\u{1b}[0m", "red"),
            ("a\u{1b}[2Kb\u{1b}[?25lc", "abc"),
            ("\u{1b}]0;title\u{7}x", "x"),
            (
                "\u{1b}]8;;https://x.test\u{1b}\\link\u{1b}]8;;\u{1b}\\",
                "link",
            ),
            ("\u{1b}Pq data\u{1b}\\after", "after"),
            ("one\u{1b}]0;never ends\ntwo", "one\ntwo"),
            ("a\u{1b}(Bb\u{1b}c", "ab"),
            ("a\u{8}b\u{7f}c\u{9b}31md\rle\u{0}", "abc31md\nle"),
            ("one\r\ntwo\r\n", "one\ntwo\n"),
            ("one\rtwo\r", "one\ntwo\n"),
            ("one\r\u{1b}[0Ktwo\r\u{1b}[0K\nthree", "one\ntwo\nthree"),
            (
                "section_end:1:a\r\u{1b}[0Ksection_start:2:b",
                "section_end:1:a\nsection_start:2:b",
            ),
            ("tab\there\nnext\n", "tab\there\nnext\n"),
            (
                "\u{4e16}\u{754c} \u{25cf} \u{e9}\u{a0}x",
                "\u{4e16}\u{754c} \u{25cf} \u{e9}\u{a0}x",
            ),
        ] {
            assert_eq!(without_escapes(raw), plain, "{raw:?}");
        }
    }

    #[test]
    fn glab_renders_its_api_flags() {
        let get = Request {
            paginate: true,
            ..rest(Method::Get, "projects/1", None)
        };
        assert_eq!(
            glab_args(&get),
            ["api", "-X", "GET", "--paginate", "projects/1"]
        );
        let put = rest(Method::Put, "p/draft_notes/1/publish", None);
        assert_eq!(
            glab_args(&put),
            ["api", "-X", "PUT", "p/draft_notes/1/publish"]
        );
        let post = rest(Method::Post, "p/notes", Some(json!({})));
        assert_eq!(
            glab_args(&post),
            [
                "api",
                "-X",
                "POST",
                "p/notes",
                "-H",
                "Content-Type: application/json",
                "--input",
                "-"
            ]
        );
    }

    #[test]
    fn tea_renders_its_api_flags_before_the_endpoint() {
        let get = rest(Method::Get, "repos/o/r/pulls?limit=50&page=1", None);
        assert_eq!(
            tea_args(&get, "codeberg"),
            [
                "api",
                "--login",
                "codeberg",
                "-i",
                "-X",
                "GET",
                "repos/o/r/pulls?limit=50&page=1"
            ]
        );
        let post = rest(Method::Post, "repos/o/r/issues", Some(json!({})));
        assert_eq!(
            tea_args(&post, "work"),
            [
                "api",
                "--login",
                "work",
                "-i",
                "-X",
                "POST",
                "-H",
                "Content-Type: application/json",
                "-d",
                "@-",
                "repos/o/r/issues"
            ]
        );
    }
}
