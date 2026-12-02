use super::*;

#[test]
fn parses_markers_and_records() {
    let body = "**bug (medium):** x\n<!-- review-finding v1 id=rv-17kj.c1p0.r1.f1 sha=abc -->";
    assert_eq!(
        markers::finding_id(body).as_deref(),
        Some("rv-17kj.c1p0.r1.f1")
    );
    assert!(matches!(
        finding_kind(body),
        (ThreadType::Bug, Some(Severity::Medium))
    ));
    let comment = CommentData {
            id: "1".into(),
            url: None,
            body: "**Review rv-7k2m:** ...\n<!-- review-record v2 id=rv-7k2m head=abc reviews-at-head=2 open=1 -->".into(),
            created_at: "2026-10-16T12:00:00Z".into(),
            login: Some("me".into()),
            editor: None,
            review_id: None,
        };
    let records = parse_records(&comment);
    let [record] = records.as_slice() else {
        panic!("one record expected");
    };
    assert_eq!(
        (record.run.as_str(), record.reviews_at_head, record.open),
        ("rv-7k2m", 2, Some(1))
    );
    assert_eq!(
        answered_id("Fixed in 9e8d7c6.\n\nsig\nRe: rv-7k2m.c1p0.r1.f2", false).as_deref(),
        Some("rv-7k2m.c1p0.r1.f2")
    );
    assert_eq!(answered_id("Re: rv-7k2m.c1p0.r1.f2", false), None);
    assert_eq!(
        answered_id("Not fixed: x\n<!-- agent-review id=h1/c2 -->\nRe: h1", true).as_deref(),
        Some("h1")
    );
    assert_eq!(
        fixed_sha("Fixed in 9e8d7c6.\nRe: x").as_deref(),
        Some("9e8d7c6")
    );
}

#[test]
fn parses_the_title_on_its_own_line() {
    let titled = "**🐛 bug (medium)**\n\nx: see **this**.\n\n> <sub>🔍 agt review · m</sub>";
    assert!(matches!(
        finding_kind(titled),
        (ThreadType::Bug, Some(Severity::Medium))
    ));
    let located = "`docs/a.md:3`\n\n**❓ question**\n\nWhy? **Note:** x";
    assert!(matches!(
        finding_kind(located),
        (ThreadType::Question, None)
    ));
    let old = "**🐛 bug (high):** x **bold**";
    assert!(matches!(
        finding_kind(old),
        (ThreadType::Bug, Some(Severity::High))
    ));
    assert_eq!(reply_thread("h3/c2"), Some("h3"));
    assert_eq!(reply_thread("rv-1.c1p0.r1.f1/c3"), Some("rv-1.c1p0.r1.f1"));
    assert_eq!(reply_thread("summary"), None);
}

#[test]
fn parses_the_emoji_format() {
    let located = "`docs/a.md:3`\n\n**🐛 bug (high):** x\n\n> <sub>m1 xhigh · codex-cli</sub>";
    assert!(matches!(
        finding_kind(located),
        (ThreadType::Bug, Some(Severity::High))
    ));
    assert!(matches!(
        finding_kind("**❓ question:** why?"),
        (ThreadType::Question, None)
    ));
    let fixed = "> ✅ Fixed in [9e8d7c6 fix(a): b \\[c\\]](https://h/o/r/commit/9e8d7c6). \
                     <sub>m · Claude Code · session 6f1d2b9a</sub>\n\
                     <!-- agent-review id=h1/c2 attempt=at-1 -->";
    assert_eq!(fixed_sha(fixed).as_deref(), Some("9e8d7c6"));
    let rejected = "> 🚫 Rejected: capped at 64 KiB. <sub>m · Claude Code · session 6f1d2b9a</sub>\n\
                        <!-- agent-review id=h1/c2 attempt=at-1 -->";
    assert_eq!(
        rejected_reason(rejected).as_deref(),
        Some("capped at 64 KiB")
    );
    assert_eq!(
        rejected_reason("Rejected: by design.\n<!-- agent-review id=h1/c2 -->").as_deref(),
        Some("by design")
    );
    assert_eq!(
        rejected_reason("🚫 Won't fix: not worth it.\n<!-- agent-review id=h1/c2 -->").as_deref(),
        Some("not worth it")
    );
    let quoted = "> A finding.\n> — @me, [comment](https://h/c/1)\n\n\
                      🚫 Won't fix: by design.\n<!-- agent-review id=h1/c2 -->";
    assert_eq!(rejected_reason(quoted).as_deref(), Some("by design"));
}
