use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;

use super::*;

fn record(id: &str, input: i64) -> String {
    format!(
        "{{\"type\":\"assistant\",\"message\":{{\"id\":\"{id}\",\"model\":\"m\",\"usage\":{{\"input_tokens\":{input},\"output_tokens\":1}},\"content\":[]}}}}\n"
    )
}

fn transcript(path: &Path) -> Transcript {
    Transcript {
        path: path.to_path_buf(),
        project: String::new(),
        session: String::new(),
        agent: "main".into(),
        harness: Harness::Claude,
        scripted: false,
    }
}

fn append(path: &Path, text: &str) {
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

/// (id order, input tokens) of the calls, as the report prices them.
fn priced(calls: Vec<Call>) -> Vec<(String, i64)> {
    calls
        .into_iter()
        .map(|call| (call.model, call.usage["input_tokens"].as_i64().unwrap()))
        .collect()
}

fn fresh(transcript: &Transcript) -> Vec<(String, i64)> {
    priced(transcript.api_calls("", &mut HashSet::new()))
}

#[test]
fn an_appended_transcript_parses_only_the_new_bytes_and_matches_a_whole_read() {
    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("cache");
    let file = root.path().join("t.jsonl");
    append(&file, &(record("a", 1) + &record("b", 2)));
    let transcript = transcript(&file);
    let size = fs::metadata(&file).unwrap().len();
    let (first, read) = transcript.cached_responses(&cache).unwrap();
    assert_eq!(read, size);
    assert_eq!(
        priced(first.into_calls(&mut HashSet::new())),
        fresh(&transcript)
    );

    let (again, read) = transcript.cached_responses(&cache).unwrap();
    assert_eq!(read, 0, "an unchanged transcript is not parsed");
    assert_eq!(
        priced(again.into_calls(&mut HashSet::new())),
        fresh(&transcript)
    );

    let added = record("c", 3);
    append(&file, &added);
    let (grown, read) = transcript.cached_responses(&cache).unwrap();
    assert_eq!(read, added.len() as u64);
    assert_eq!(
        priced(grown.into_calls(&mut HashSet::new())),
        fresh(&transcript)
    );
}

#[test]
fn a_response_continued_after_the_cached_bytes_replaces_its_usage() {
    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("cache");
    let file = root.path().join("t.jsonl");
    append(&file, &record("a", 1));
    let transcript = transcript(&file);
    transcript.cached_responses(&cache).unwrap();
    append(&file, &record("a", 5));
    let (grown, _) = transcript.cached_responses(&cache).unwrap();
    let calls = priced(grown.into_calls(&mut HashSet::new()));
    assert_eq!(calls, vec![("m".to_owned(), 5)]);
    assert_eq!(calls, fresh(&transcript));
}

#[test]
fn a_shrunk_or_replaced_transcript_is_read_whole() {
    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("cache");
    let file = root.path().join("t.jsonl");
    append(&file, &(record("a", 1) + &record("b", 2) + &record("c", 3)));
    let transcript = transcript(&file);
    transcript.cached_responses(&cache).unwrap();
    // Shorter, with other content: the bytes before the cached offset differ.
    fs::write(&file, record("x", 9)).unwrap();
    let (rewritten, read) = transcript.cached_responses(&cache).unwrap();
    assert_eq!(read, fs::metadata(&file).unwrap().len());
    assert_eq!(
        priced(rewritten.into_calls(&mut HashSet::new())),
        fresh(&transcript)
    );
    // Longer, but the bytes before the cached offset changed.
    fs::write(&file, record("y", 7) + &record("z", 8)).unwrap();
    let (replaced, read) = transcript.cached_responses(&cache).unwrap();
    assert_eq!(read, fs::metadata(&file).unwrap().len());
    assert_eq!(
        priced(replaced.into_calls(&mut HashSet::new())),
        fresh(&transcript)
    );
}

#[test]
fn an_unterminated_last_line_counts_but_is_kept_only_once_complete() {
    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("cache");
    let file = root.path().join("t.jsonl");
    let whole = record("b", 2);
    let (head, rest) = whole.split_at(whole.len() - 1);
    append(&file, &(record("a", 1) + head));
    let transcript = transcript(&file);
    // The line is complete JSON without its newline: a whole read counts it.
    let (partial, _) = transcript.cached_responses(&cache).unwrap();
    assert_eq!(
        priced(partial.into_calls(&mut HashSet::new())),
        fresh(&transcript)
    );
    append(&file, rest);
    let (done, read) = transcript.cached_responses(&cache).unwrap();
    assert_eq!(read, whole.len() as u64);
    assert_eq!(
        priced(done.into_calls(&mut HashSet::new())),
        fresh(&transcript)
    );
    assert_eq!(fresh(&transcript).len(), 2);
}

#[test]
fn an_entry_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("cache");
    let file = root.path().join("t.jsonl");
    append(&file, &record("a", 1));
    let transcript = transcript(&file);
    transcript.cached_responses(&cache).unwrap();
    let entry = entry_path(&cache, &file);
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&cache), mode(&entry)), (0o700, 0o600));
}
