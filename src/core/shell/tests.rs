use super::quote;

#[test]
fn commands_quote_what_the_shell_would_read() {
    assert_eq!(quote("feat/a-b"), "feat/a-b");
    assert_eq!(quote("a;b"), "'a;b'");
    assert_eq!(quote("c$(d)"), "'c$(d)'");
    assert_eq!(quote("it's"), "'it'\\''s'");
}
