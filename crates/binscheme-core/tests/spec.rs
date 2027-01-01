//! Every schema example in the documentation and every fixture must load.

use std::fs;
use std::path::PathBuf;

use binscheme_core::model::*;
use binscheme_core::{load, parse_str};

fn repository() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The code blocks of a Markdown file that are schemas.
fn examples(document: &str) -> Vec<String> {
    let text = fs::read_to_string(repository().join("docs").join(document)).unwrap();
    // Git may check the file out with Windows line endings.
    let text = text.replace("\r\n", "\n");
    let blocks = text.split("```").skip(1).step_by(2);
    let schemas = blocks.filter(|b| {
        b.starts_with('\n')
            && (b.contains("scheme ") || b.contains("enum "))
            // Syntax templates, not examples.
            && !b.contains("SCHEME_NAME")
            && !b.contains("ENUM_NAME")
    });
    schemas.map(str::to_string).collect()
}

#[test]
fn documentation_examples_load() {
    let spec = examples("spec.md");
    assert!(spec.len() >= 10, "found only {} examples", spec.len());
    for mut example in spec.into_iter().chain(examples("python-api.md")) {
        if example.contains("Stats player_stats") {
            // The example takes this scheme from an imported file.
            example.push_str("scheme Stats { uint8_be level; }");
        }
        if let Err(e) = parse_str(&example) {
            panic!("{e}\n{example}");
        }
    }
}

#[test]
fn derived_instance_example_loads() {
    let schema = parse_str(
        "scheme Player { uint8_be age; uint8_be level = 1; }
         Player plain;
         Player guest = { age = 20, level = 2 };
         Player senior_guest = guest { age = 70 };",
    )
    .unwrap();
    assert!(schema.instances["plain"].values.is_empty());
    let senior = &schema.instances["senior_guest"];
    assert_eq!(senior.scheme_name, "Player");
    assert_eq!(senior.value("age"), Some(&Value::Integer(70)));
    assert_eq!(senior.value("level"), Some(&Value::Integer(2)));
}

#[test]
fn network_fixture_keeps_the_model_of_the_spec() {
    let schema = load(repository().join("tests/fixtures/network.binscheme")).unwrap();
    assert_eq!(schema.enums["PacketType"].values["PLAYER_UPDATE"].value, 2);

    let packet = &schema.schemes["Packet"];
    assert_eq!(packet.body.items.len(), 3);
    assert_eq!(
        packet.field("type").unwrap().ty,
        Type::Enum("PacketType".into())
    );
    assert!(packet.field("message").is_none());
    let Item::Conditional(conditional) = &packet.body.items[2] else {
        panic!("expected a conditional");
    };
    assert_eq!(conditional.branches.len(), 2);

    let first = &conditional.branches[0];
    let condition = first.condition.as_ref().unwrap();
    let (Operand::Field(left), Operand::EnumMember(right)) = (&condition.left, &condition.right)
    else {
        panic!("unexpected operands: {condition:?}");
    };
    assert_eq!(left.path(), "type");
    assert_eq!(condition.op, Operator::Eq);
    assert_eq!(right.path(), "PacketType.CHAT_MESSAGE");

    let Type::String { encoding, size } = &first.body.field("message").unwrap().ty else {
        panic!("expected a string");
    };
    assert_eq!(*encoding, Encoding::Utf8);
    let Size::Field(size) = size else {
        panic!("expected a dynamic size");
    };
    assert_eq!(size.path(), "msg_len");
}

#[test]
fn complex_fixture_has_nested_values() {
    let schema = load(repository().join("tests/fixtures/complex.binscheme")).unwrap();
    let Some(Value::Array(simples)) = schema.instances["complex_instance"].value("simples") else {
        panic!("expected an array");
    };
    let expected = Value::Scheme(vec![
        ("a".into(), Value::Integer(3)),
        ("b".into(), Value::Integer(4)),
    ]);
    assert_eq!(simples[1], expected);
}
