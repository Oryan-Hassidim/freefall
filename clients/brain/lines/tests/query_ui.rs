//! `query_ui` / `screenshot` observation lines, mirroring
//! `freefall/commands.py` (the parity fixture predates them).

use freefall_lines::commands::{Parsed, parse_line};
use serde_json::json;

fn parse(line: &str) -> Option<Parsed> {
    parse_line(line, Some(1280), Some(800), 0, None, false)
}

#[test]
fn query_ui_filter_parses() {
    let Some(Parsed::Command(c)) = parse("query_ui roles=button,field text=\"search now\" max=10") else {
        panic!("expected a command");
    };
    assert_eq!(c.verb, "query_ui");
    assert_eq!(
        c.args["filter"],
        json!({"roles": ["button", "field"], "text_contains": "search now", "max_results": 10})
    );
    let Some(Parsed::Command(c)) = parse("query_ui all") else {
        panic!("expected a command");
    };
    assert_eq!(c.args["filter"], json!({"only_interactive": false}));
    let Some(Parsed::Command(c)) = parse("query_ui") else {
        panic!("expected a command");
    };
    assert_eq!(c.args["filter"], json!({}));
}

#[test]
fn screenshot_and_bad_query_ui() {
    let Some(Parsed::Command(c)) = parse("screenshot") else {
        panic!("expected a command");
    };
    assert_eq!(c.verb, "screenshot");
    assert!(matches!(parse("screenshot now"), Some(Parsed::Rejected(_))));
    assert!(matches!(parse("query_ui max=ten"), Some(Parsed::Rejected(_))));
    assert!(matches!(parse("query_ui bogus=1"), Some(Parsed::Rejected(_))));
}
