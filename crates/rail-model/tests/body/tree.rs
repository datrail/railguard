use rail_model::body::tree::{Kind, Member, Node};

use super::keep;

// Strings as Rust quotes them, `?` for one that doesn't read, other values as sent.
pub(super) fn render(node: Node) -> String {
    // No more children than the node has bytes, so a tree that never ends still ends here.
    let most = node.raw().len() + 1;
    let text = |node: Node| {
        node.text()
            .map_or("?".to_string(), |text| format!("{text:?}"))
    };
    match node.kind() {
        Kind::Object => {
            let members: Vec<String> = node
                .members()
                .take(most)
                .map(|(key, value)| format!("{}:{}", text(key), render(value)))
                .collect();
            format!("{{{}}}", members.join(","))
        }
        Kind::Array => {
            let items: Vec<String> = node.items().take(most).map(render).collect();
            format!("[{}]", items.join(","))
        }
        Kind::String => text(node),
        _ => String::from_utf8(node.raw().to_vec()).unwrap(),
    }
}

// The value under `key` in an object, by its key's text.
fn get_member<'a>(node: Node<'a>, key: &str) -> Node<'a> {
    let mut members = node.members();
    let found = members.find(|(name, _)| name.text().as_deref() == Some(key));
    found.unwrap().1
}

// Containers' raw text too, from their opening to their closing byte.
#[test]
fn test_reads_a_containers_raw_text() {
    let body = keep(br#"{"a": {"b": [10, {"c": "x"}, null]}}"#);
    let root = body.json().unwrap();
    let list = get_member(get_member(root, "a"), "b");
    assert_eq!(list.raw(), br#"[10, {"c": "x"}, null]"#);
    assert_eq!(root.raw(), body.as_bytes());
}

// The content can hold credentials.
#[test]
fn test_debugs_a_value_without_its_content() {
    let body = keep(br#"{"token": "s3cret", "list": ["s3cret"]}"#);
    let root = body.json().unwrap();
    for key in ["token", "list"] {
        let printed = format!("{:?}", Member::Found(get_member(root, key)));
        assert!(!printed.contains("s3cret"), "{printed}");
    }
}
