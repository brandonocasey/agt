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
mod tests;
