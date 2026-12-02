//! Reading every page of a list: page numbers, CLI pagination, and GraphQL cursors.

use std::collections::HashSet;

use serde_json::Value;

use super::{Response, Transport, TransportError};
use crate::forge::service::{self, Endpoint, Pagination, Request, Var};
use crate::store::model::Forge;

impl dyn Transport + '_ {
    /// Every item of a paginated read, page by page as `pagination` says. `GraphqlCursor` is the
    /// service's own loop over a [`GraphqlPager`].
    pub fn items(
        &self,
        request: &Request,
        pagination: &Pagination,
    ) -> std::result::Result<Vec<Value>, TransportError> {
        let mut items = Vec::new();
        let mut request = request.clone();
        match pagination {
            Pagination::CliPaginate => request.paginate = true,
            Pagination::PageNumbers(size) => request = first_page(request, *size),
            _ => {}
        }
        loop {
            let response = self.send(&request)?;
            let next = next_page(pagination, &request, &response);
            match response.body {
                Value::Array(page) => items.extend(page),
                other => {
                    return Err(TransportError::new(format!(
                        "a page is not an array: {other}"
                    )));
                }
            }
            match next {
                Some(next) => request = next,
                None => return Ok(items),
            }
        }
    }
}

/// The request for the page after `response`, if the strategy says there is one.
fn next_page(pagination: &Pagination, request: &Request, response: &Response) -> Option<Request> {
    let (Pagination::PageNumbers(size), Endpoint::Rest(path)) = (pagination, &request.endpoint)
    else {
        return None;
    };
    // A page shorter than the size is the last one.
    if response.body.as_array()?.len() < *size {
        return None;
    }
    let (before, page) = path.rsplit_once("page=")?;
    Some(Request {
        endpoint: Endpoint::Rest(format!("{before}page={}", page.parse::<usize>().ok()? + 1)),
        ..request.clone()
    })
}

/// `path` asking for page `page` of `size` items; `page` is the last query parameter, which
/// [`next_page`] relies on.
pub fn with_page(path: &str, page: usize, size: usize) -> String {
    let sep = if path.contains('?') { '&' } else { '?' };
    format!("{path}{sep}limit={size}&page={page}")
}

fn first_page(request: Request, size: usize) -> Request {
    match &request.endpoint {
        Endpoint::Rest(path) => Request {
            endpoint: Endpoint::Rest(with_page(path, 1, size)),
            ..request
        },
        Endpoint::Graphql(_) => request,
    }
}

/// Reads a GraphQL connection page by page. It owns the cursor variable and stops with an error
/// when the host sends a cursor it sent before, which would loop forever.
pub struct GraphqlPager<'a> {
    transport: &'a dyn Transport,
    /// Names the service in errors.
    forge: Forge,
    vars: Vec<Var>,
    cursor_var: &'static str,
    cursor: Option<String>,
    seen: HashSet<String>,
}

impl<'a> GraphqlPager<'a> {
    /// A pager that sends `vars` and the variable `cursor_var` from the second page on.
    pub fn new(
        transport: &'a dyn Transport,
        forge: Forge,
        cursor_var: &'static str,
        vars: Vec<Var>,
    ) -> Self {
        Self {
            transport,
            forge,
            vars,
            cursor_var,
            cursor: None,
            seen: HashSet::new(),
        }
    }

    /// Whether a cursor was set, so the page to read is not the first.
    pub fn started(&self) -> bool {
        self.cursor.is_some()
    }

    /// The reply for the current page.
    pub fn read(&self) -> std::result::Result<Value, TransportError> {
        let mut vars = self.vars.clone();
        if let Some(cursor) = &self.cursor {
            vars.push(Var::text(self.cursor_var, cursor.clone()));
        }
        self.transport.json(&Request::graphql(vars))
    }

    /// Moves to the page after `connection`, the object with `pageInfo`; `false` after the last.
    pub fn advance(&mut self, connection: &Value) -> std::result::Result<bool, TransportError> {
        let name = service::kind(self.forge).name;
        let has_next = connection
            .pointer("/pageInfo/hasNextPage")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                TransportError::new(format!(
                    "{name} connection has no boolean pageInfo.hasNextPage"
                ))
            })?;
        if !has_next {
            return Ok(false);
        }
        let cursor = connection
            .pointer("/pageInfo/endCursor")
            .and_then(Value::as_str)
            .filter(|cursor| !cursor.is_empty())
            .ok_or_else(|| {
                TransportError::new(format!("{name} connection has no next page cursor"))
            })?;
        if !self.seen.insert(cursor.to_owned()) {
            return Err(TransportError::new(format!(
                "{name} connection repeated a page cursor"
            )));
        }
        self.cursor = Some(cursor.to_owned());
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use serde_json::json;

    use super::*;
    use crate::forge::service::Method;
    use crate::forge::transport::scripted::{Scripted, rest_path};

    /// A host that serves `total` numbered items by the `limit` and `page` query parameters.
    fn read_numbered(total: usize) -> (Vec<Value>, Vec<String>) {
        let source = Scripted::new(move |request| {
            let (_, query) = rest_path(request).split_once('?').unwrap();
            let param = |name: &str| -> usize {
                query
                    .split('&')
                    .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
                    .unwrap()
                    .parse()
                    .unwrap()
            };
            let (limit, page) = (param("limit"), param("page"));
            let first = ((page - 1) * limit).min(total);
            let last = (first + limit).min(total);
            Ok(Value::Array(
                (first + 1..=last).map(|number| json!(number)).collect(),
            ))
        });
        let transport: &dyn Transport = &source;
        let items = transport
            .items(
                &Request::rest(Method::Get, "repos/o/r/pulls?state=all", None),
                &Pagination::PageNumbers(50),
            )
            .unwrap();
        let asked = source
            .asked()
            .iter()
            .map(|r| rest_path(r).to_owned())
            .collect();
        (items, asked)
    }

    #[test]
    fn page_numbers_are_followed_until_a_short_page() {
        let (items, asked) = read_numbered(120);
        assert_eq!(
            items,
            (1..=120).map(|number| json!(number)).collect::<Vec<_>>()
        );
        assert_eq!(
            asked,
            [
                "repos/o/r/pulls?state=all&limit=50&page=1",
                "repos/o/r/pulls?state=all&limit=50&page=2",
                "repos/o/r/pulls?state=all&limit=50&page=3"
            ]
        );
    }

    #[test]
    fn a_full_last_page_costs_one_more_read_and_no_items_one_read() {
        let (items, asked) = read_numbered(100);
        assert_eq!((items.len(), asked.len()), (100, 3));
        let (items, asked) = read_numbered(0);
        assert_eq!((items.len(), asked.len()), (0, 1));
        let (items, asked) = read_numbered(50);
        assert_eq!((items.len(), asked.len()), (50, 2));
        let (items, asked) = read_numbered(1);
        assert_eq!((items.len(), asked.len()), (1, 1));
    }

    /// A fake host that answers each read with the next entry of `cursor` as `endCursor`.
    /// `hasNextPage` stays true until the entries run out.
    fn read_cursors(
        cursor: Vec<&'static str>,
    ) -> (
        std::result::Result<usize, TransportError>,
        Vec<Option<String>>,
    ) {
        let reads_so_far = Cell::new(0);
        let host = Scripted::new(move |_| {
            let next = cursor.get(reads_so_far.replace(reads_so_far.get() + 1));
            Ok(json!({"pageInfo": {"hasNextPage": next.is_some(), "endCursor": next}}))
        });
        let transport: &dyn Transport = &host;
        let mut pager = GraphqlPager::new(
            transport,
            Forge::Github,
            "after",
            vec![Var::text("query", "q")],
        );
        let mut reads = 0;
        let result = loop {
            let page = match pager.read() {
                Ok(page) => page,
                Err(error) => break Err(error),
            };
            reads += 1;
            match pager.advance(&page) {
                Ok(true) => {}
                Ok(false) => break Ok(reads),
                Err(error) => break Err(error),
            }
        };
        let asked = host
            .asked()
            .iter()
            .map(|request| {
                let Endpoint::Graphql(vars) = &request.endpoint else {
                    unreachable!()
                };
                vars.iter()
                    .find(|var| var.name == "after")
                    .map(|var| var.value.clone())
            })
            .collect();
        (result, asked)
    }

    #[test]
    fn a_graphql_pager_sends_each_cursor_once_until_the_last_page() {
        let (result, asked) = read_cursors(vec!["a", "b"]);
        assert_eq!(result.unwrap(), 3);
        assert_eq!(asked, [None, Some("a".into()), Some("b".into())]);
    }

    #[test]
    fn a_graphql_pager_stops_with_an_error_on_a_repeated_cursor() {
        let (result, asked) = read_cursors(vec!["a", "b", "a", "c"]);
        let error = result.unwrap_err();
        assert!(error.message.contains("repeated a page cursor"), "{error}");
        assert_eq!(asked.len(), 3);
    }
}
