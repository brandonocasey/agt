use std::sync::atomic::{AtomicUsize, Ordering};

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
    let reads_so_far = AtomicUsize::new(0);
    let host = Scripted::new(move |_| {
        let next = cursor.get(reads_so_far.fetch_add(1, Ordering::SeqCst));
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
