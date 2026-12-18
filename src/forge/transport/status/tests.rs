use super::*;
use crate::forge::transport::TransportError;

#[test]
fn statuses_come_from_cli_error_text() {
    assert_eq!(status_in("gh: Not Found (HTTP 404)"), Some(404));
    assert_eq!(
        status_in("glab: 404 Project Not Found (HTTP 404)"),
        Some(404)
    );
    assert_eq!(
        status_in("gh: Resource not accessible by integration (HTTP 403)"),
        Some(403)
    );
    assert_eq!(
        status_in("fake-forge: simulated failure: api -X POST"),
        None
    );
    assert_eq!(status_in("dial tcp: i/o timeout"), None);
    assert_eq!(status_in("gh: ok (HTTP 200)"), None);
}

#[test]
fn numbers_in_urls_and_ports_are_not_statuses() {
    for text in [
        "Get https://api.github.com/repos/o/r/pulls/412/reviews: unexpected EOF",
        "dial tcp 140.82.112.5:443: connection reset",
        "glab: 404 Not Found",
        "gh: 403 Forbidden",
        "gh: see https://x/HTTP 404 and :443",
        "curl: HTTP 404 in the middle",
        "gh: HTTP 4041",
    ] {
        assert_eq!(status_in(text), None, "{text}");
    }
    let eof = TransportError {
        status: status_in("Post https://x/pulls/412/reviews: EOF"),
        message: String::new(),
        timed_out: false,
    };
    assert!(!eof.refused());
}

#[test]
fn bare_http_statuses_are_read_when_anchored() {
    assert_eq!(status_in("gh: HTTP 404"), Some(404));
    assert_eq!(status_in("glab: HTTP 422: Unprocessable"), Some(422));
    assert_eq!(status_in("HTTP 404: Not Found"), Some(404));
    assert_eq!(
        status_in("note\nHTTP 403: Resource not accessible"),
        Some(403)
    );
}

#[test]
fn abuse_detection_is_transient() {
    for text in [
        "gh: You have triggered an abuse detection mechanism (HTTP 403)",
        "gh: HTTP 403: You have exceeded a secondary rate limit",
    ] {
        assert_eq!(status_in(text), Some(429), "{text}");
    }
}

#[test]
fn a_rate_limit_is_transient() {
    let limited = status_in("gh: API rate limit exceeded for user (HTTP 403)");
    assert_eq!(limited, Some(429));
    let error = TransportError {
        status: limited,
        message: String::new(),
        timed_out: false,
    };
    assert!(!error.refused());
    let forbidden = status_in("gh: Resource not accessible (HTTP 403)");
    assert_eq!(forbidden, Some(403));
}

#[test]
fn only_real_refusals_are_refused() {
    let status = |status| TransportError {
        status,
        message: String::new(),
        timed_out: false,
    };
    for refused in [400, 401, 403, 404, 405, 409, 422] {
        assert!(status(Some(refused)).refused(), "{refused}");
    }
    for transient in [None, Some(408), Some(429), Some(500), Some(502), Some(503)] {
        assert!(!status(transient).refused(), "{transient:?}");
    }
}
