use clap::{Args, value_parser};

/// `search`: the text of human turns, one session, or the index itself.
#[derive(Args)]
pub struct SearchArgs {
    /// Also index this transcript file.
    #[arg(long, value_name = "FILE")]
    pub file: Option<String>,
    /// Scan every source again instead of continuing from the index.
    #[arg(long)]
    pub rebuild: bool,
    /// Text to look for in human turns, case-insensitively. Without it, `sessions show` prints the
    /// session's sources and turn count, and with neither the index coverage is printed.
    #[arg(value_name = "QUERY", conflicts_with = "query_flag")]
    pub query: Option<String>,
    /// The query, as a flag.
    #[arg(long = "query", value_name = "TEXT", hide = true)]
    pub query_flag: Option<String>,
    /// Most results to return.
    #[arg(long, default_value_t = 20, value_parser = value_parser!(u16).range(1..=1000))]
    pub limit: u16,
    /// Only turns of this exact session id; its transcripts are found beyond any other. With no
    /// query this is `sessions show`.
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
}

impl SearchArgs {
    /// The arguments of `sessions show`: one session, no query.
    pub fn session(id: String) -> Self {
        Self {
            session: Some(id),
            ..Self::coverage()
        }
    }

    /// The arguments of `sessions coverage`: no query and no session.
    pub fn coverage() -> Self {
        Self {
            file: None,
            rebuild: false,
            query: None,
            query_flag: None,
            limit: 20,
            session: None,
        }
    }

    /// The query, given as the argument or as `--query`.
    pub fn text(&self) -> Option<&str> {
        self.query.as_deref().or(self.query_flag.as_deref())
    }
}
