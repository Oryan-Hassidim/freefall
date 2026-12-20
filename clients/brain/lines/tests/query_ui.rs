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
    let Some(Parsed::Command(c)) = parse("screenshot \"layout is unclear\"") else {
        panic!("expected a command");
    };
    assert_eq!(c.verb, "screenshot");
    assert!(matches!(parse("screenshot now"), Some(Parsed::Rejected(_))));
    assert!(matches!(parse("query_ui max=ten"), Some(Parsed::Rejected(_))));
    assert!(matches!(parse("query_ui bogus=1"), Some(Parsed::Rejected(_))));
}

#[test]
fn query_ui_validation_and_prose() {
    let Some(Parsed::Command(c)) = parse("query_ui text='search now'") else {
        panic!("expected a command");
    };
    assert_eq!(c.args["filter"], json!({"text_contains": "search now"}));
    for line in [
        "query_ui max=0",
        "query_ui max=151",
        "query_ui roles=bogus",
        "query_ui roles=",
        "query_ui text=\"\"",
    ] {
        assert!(matches!(parse(line), Some(Parsed::Rejected(_))), "{line}");
    }
    assert!(parse("Screenshot shows the login dialog").is_none());
}

#[test]
fn query_ui_role_aliases_normalize_dedup_and_still_reject_unknown() {
    let Some(Parsed::Command(c)) = parse("query_ui roles=searchbox,textbox") else {
        panic!("expected a command");
    };
    assert_eq!(c.args["filter"], json!({"roles": ["searchfield", "field"]}));

    let Some(Parsed::Command(c)) = parse("query_ui roles=text_field,search_field,menu_item,list_item") else {
        panic!("expected a command");
    };
    assert_eq!(
        c.args["filter"],
        json!({"roles": ["field", "searchfield", "menuitem", "cell"]})
    );

    let Some(Parsed::Command(c)) = parse("query_ui roles=field,textbox,SEARCHBOX,search_field") else {
        panic!("expected a command");
    };
    assert_eq!(c.args["filter"], json!({"roles": ["field", "searchfield"]}));

    // Word verification: flash-lite wrote togglebutton for the Bold toggle.
    let Some(Parsed::Command(c)) = parse("query_ui roles=button,togglebutton,toggle_button") else {
        panic!("expected a command");
    };
    assert_eq!(c.args["filter"], json!({"roles": ["button"]}));

    let Some(Parsed::Rejected(r)) = parse("query_ui roles=searchbox,widget") else {
        panic!("expected rejection");
    };
    assert!(r.reason.contains("widget"), "{}", r.reason);
    assert!(!r.reason.contains("searchbox"), "{}", r.reason);
}
