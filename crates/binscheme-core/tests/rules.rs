//! The rules of the specification, one accepted or rejected schema at a time.

use binscheme_core::model::*;
use binscheme_core::{parse_str, ErrorKind};

fn ok(source: &str) -> SchemaCollection {
    parse_str(source).unwrap_or_else(|e| panic!("{e}\n{source}"))
}

/// Checks the kind, the position and a part of the message of the error.
fn rejects(source: &str, kind: ErrorKind, line: u32, column: u32, message: &str) {
    let error = match parse_str(source) {
        Ok(_) => panic!("accepted:\n{source}"),
        Err(error) => error,
    };
    let found = (error.kind(), error.line(), error.column());
    assert_eq!(found, (kind, Some(line), Some(column)), "{error}\n{source}");
    assert!(error.message().contains(message), "{error}\n{source}");
}

fn syntax(source: &str, line: u32, column: u32, message: &str) {
    rejects(source, ErrorKind::Syntax, line, column, message);
}

fn schema(source: &str, line: u32, column: u32, message: &str) {
    rejects(source, ErrorKind::Schema, line, column, message);
}

fn only_condition(source: &str) -> Expression {
    let schema = ok(source);
    let scheme = schema.schemes.iter().next().unwrap();
    let condition = scheme.body.items.iter().find_map(|item| match item {
        Item::Conditional(c) => c.branches[0].condition.clone(),
        Item::Field(_) => None,
    });
    condition.unwrap()
}

/// Writes an expression with every operation in parentheses.
fn show(e: &Expression) -> String {
    let operand = |o: &Operand| match o {
        Operand::Expression(e) => show(e),
        Operand::Field(f) => f.path(),
        Operand::EnumMember(m) => m.path(),
        Operand::Integer(i) => i.to_string(),
    };
    format!("({} {} {})", operand(&e.left), e.op, operand(&e.right))
}

#[test]
fn comments_and_terminators() {
    ok("// a\n/* b\n * c **/ scheme A { uint8_be x; /* d */ } ; enum E : uint8_be { X = 1 }");
    syntax("scheme A { uint8_be x; }\n /* open", 2, 2, "never closed");
    syntax("scheme A { uint8_be x }", 1, 23, "expected `;`");
    syntax("scheme A { uint8_be x; } A a = {}", 1, 34, "expected `;`");
}

#[test]
fn syntax_errors_have_positions() {
    syntax("scheme A { }", 1, 12, "a field type");
    syntax("scheme A {\n  uint8_be 1x;\n}", 2, 12, "invalid number");
    syntax(
        "scheme A { uint8_be x = 가; }",
        1,
        25,
        "unexpected character",
    );
    syntax(
        "scheme A { string_utf8<4> s = \"ab; }",
        1,
        31,
        "never closed",
    );
    syntax("scheme A { uint8_be if; }", 1, 21, "keyword");
    syntax("scheme uint8_be { uint8_be x; }", 1, 8, "built-in type");
    syntax("scheme A { uint8_be x;", 1, 23, "the end of the file");
}

#[test]
fn nesting_is_limited() {
    let deep = |open: &str, close: &str| {
        let (open, close) = (open.repeat(100_000), close.repeat(100_000));
        parse_str(&format!(
            "scheme A {{ uint8_be x; if ({open}x == 1{close}) {{ uint8_be y; }} }}"
        ))
    };
    assert!(deep("(", ")")
        .unwrap_err()
        .message()
        .contains("levels deep"));
    let ifs = "if (x == 1) {".repeat(100_000);
    let error = parse_str(&format!("scheme A {{ uint8_be x; {ifs}")).unwrap_err();
    assert!(error.message().contains("levels deep"));
    let terms = "x == 1 || ".repeat(100_000);
    let source = format!("scheme A {{ uint8_be x; if ({terms} x == 2) {{ uint8_be y; }} }}");
    let error = parse_str(&source).unwrap_err();
    assert!(error.message().contains("operators"));
}

#[test]
fn primitive_types() {
    let schema = ok("scheme A { int16_le a; uint64_be b; float32 c; float64_le d; bit3 e; }");
    let types: Vec<_> = schema.schemes["A"].body.fields().map(|f| &f.ty).collect();
    let integer = |bits, signed, endian| {
        Type::Integer(IntegerType {
            bits,
            signed,
            endian,
        })
    };
    let float = |bits, endian| Type::Float { bits, endian };
    assert_eq!(*types[0], integer(16, true, Endian::Little));
    assert_eq!(*types[1], integer(64, false, Endian::Big));
    assert_eq!(*types[2], float(32, Endian::Big));
    assert_eq!(*types[3], float(64, Endian::Little));
    assert_eq!(*types[4], Type::Bit { bits: 3 });
    for name in ["int8", "uint24_be", "float16", "bit8", "bit0", "Missing"] {
        let message = format!("unknown type `{name}`");
        schema_type_error(name, &message);
    }
}

fn schema_type_error(name: &str, message: &str) {
    schema(&format!("scheme A {{ {name} x; }}"), 1, 12, message);
}

#[test]
fn bit_fields_stay_inside_a_byte() {
    ok("scheme A { bit1 a; bit7 b; bit5 c; uint8_be d; bit4 e; }");
    schema(
        "scheme A { bit5 a; bit4 b; }",
        1,
        20,
        "only 3 bits are left",
    );
    // A conditional ends the run of bits.
    ok("scheme A { bit5 a; if (a == 1) { bit4 b; } bit4 c; }");
    // Arrays continue the run, and only their elements may cross a byte boundary.
    ok("scheme A { bit5 a; array<bit3, 3> b; bit2 c; }");
    schema(
        "scheme A { array<bit3, 3> a; bit1 b; bit7 c; }",
        1,
        38,
        "only 6 bits are left",
    );
    // After a dynamic size, a bit field must fit whatever the size is.
    ok("scheme A { uint8_be n; array<bit4, $n> a; bit4 b; }");
    ok("scheme A { uint8_be n; array<array<bit2, $n>, 4> a; bit7 b; }");
    ok("scheme A { uint8_be n; array<bit3, $n> a; bit1 b; uint8_be c; bit7 d; }");
    ok("scheme A { uint8_be n; array<bit3, $n> a; array<bit7, 2> b; }");
    schema(
        "scheme A { uint8_be n; array<bit3, $n> a; bit2 b; }",
        1,
        43,
        "depending on the size of the array",
    );
    ok("scheme A { array<bit1, 3> a; } A x = { a = [true, 0, 1] };");
    schema(
        "scheme A { array<bit3, 2> a; } A x = { a = [7, 8] };",
        1,
        48,
        "out of range (0 to 7)",
    );
}

#[test]
fn enum_members() {
    let schema_ok = ok("enum E : int8_be { A = -128, B = 127, C = 127 }");
    assert_eq!(schema_ok.enums["E"].values["A"].value, -128);
    schema(
        "enum E : int8_be { A = 128 }",
        1,
        20,
        "out of range (-128 to 127)",
    );
    schema(
        "enum E : uint8_be { A = 1, A = 2 }",
        1,
        28,
        "already defined",
    );
    syntax("enum E : float32 { A = 1 }", 1, 10, "an integer type");
    syntax("enum E : uint8_be { }", 1, 21, "an enum member");
}

#[test]
fn definition_names_are_unique() {
    schema(
        "enum A : uint8_be { X = 1 }\nscheme A { uint8_be x; }",
        2,
        8,
        "already defined at line 1",
    );
    schema("scheme A { uint8_be x; }\nA A;", 2, 3, "already defined");
}

#[test]
fn field_names_are_unique_except_between_branches() {
    ok("scheme A { uint8_be t; if (t == 1) { uint8_be x; } else { uint16_be x; } }");
    schema(
        "scheme A { uint8_be x; uint8_be x; }",
        1,
        33,
        "already defined",
    );
    schema(
        "scheme A { uint8_be t; if (t == 1) { uint8_be t; } }",
        1,
        47,
        "already defined",
    );
    schema(
        "scheme A { uint8_be t; if (t == 1) { uint8_be x; } uint8_be x; }",
        1,
        61,
        "already defined",
    );
    schema(
        "scheme A { uint8_be t;\nif (t == 1) { uint8_be x; }\nif (t == 2) { uint8_be x; } }",
        3,
        24,
        "already defined",
    );
}

#[test]
fn size_references() {
    ok("scheme H { uint8_be n; } scheme A { H h; array<uint8_be, $h.n> x; }");
    ok("scheme A { bit4 n; string_utf8<$n> x; }");
    ok("scheme A { uint8_be n; if (n > 0) { array<uint8_be, $n> x; } }");
    schema(
        "scheme A { array<uint8_be, $n> x; uint8_be n; }",
        1,
        29,
        "no field `n`",
    );
    schema(
        "scheme A { float32 n; string_utf8<$n> x; }",
        1,
        36,
        "not an integer",
    );
    schema(
        "scheme A { uint8_be t; if (t == 1) { uint8_be n; } string_utf8<$n> x; }",
        1,
        65,
        "no field `n`",
    );
    schema(
        "scheme H { uint8_be t; if (t == 1) { uint8_be n; } } scheme A { H h; string_utf8<$h.n> x; }",
        1,
        83,
        "no unconditional field `n`",
    );
    schema(
        "scheme A { uint8_be n; string_utf8<$n.m> x; }",
        1,
        37,
        "not a scheme",
    );
    schema("scheme A { string_utf16_le<3> x; }", 1, 28, "must be even");
}

#[test]
fn condition_precedence() {
    let condition = |text: &str| {
        show(&only_condition(&format!(
            "scheme A {{ uint8_be a; uint8_be b; uint8_be c; if ({text}) {{ uint8_be x; }} }}"
        )))
    };
    assert_eq!(
        condition("a == 1 || a == 2 && b == 3"),
        "((a == 1) || ((a == 2) && (b == 3)))"
    );
    assert_eq!(
        condition("(a == 1 || a == 2) && b == 3"),
        "(((a == 1) || (a == 2)) && (b == 3))"
    );
    assert_eq!(condition("a < b == c"), "((a < b) == c)");
    assert_eq!(condition("a == b != c"), "((a == b) != c)");
    assert_eq!(condition("a>=-1"), "(a >= -1)");
    assert_eq!(condition("a"), "(a != 0)");
    assert_eq!(condition("((a))"), "(a != 0)");
    assert_eq!(condition("a && b == 1"), "(a && (b == 1))");
}

#[test]
fn condition_references() {
    // A field hides an enum with the same name.
    let condition = only_condition(
        "scheme A { H E; if (E.X == 1) { uint8_be y; } }
         scheme H { uint8_be X; }
         enum E2 : uint8_be { X = 1 }",
    );
    assert_eq!(show(&condition), "(E.X == 1)");
    assert!(matches!(condition.left, Operand::Field(_)));

    let with = |condition: &str| {
        format!(
            "enum E : uint8_be {{ X = 1 }} scheme A {{ E e; float32 f;\nif ({condition}) {{ uint8_be y; }} }}"
        )
    };
    ok(&with("e == E.X"));
    schema(&with("e == E.Y"), 2, 10, "no member `Y`");
    schema(&with("e == E"), 2, 10, "not an enum member");
    schema(&with("y == 1"), 2, 5, "no field `y`");
    schema(&with("f == 1"), 2, 5, "not an integer or an enum");
    schema(&with("f"), 2, 5, "not an integer or an enum");
    syntax(&with(""), 2, 5, "expected a field");
}

#[test]
fn else_belongs_to_the_if_before_it() {
    let schema = ok("scheme A { uint8_be t;
        if (t == 1) { uint8_be a; } else if (t == 2) { uint8_be b; } else { uint8_be c; }
        if (t == 3) { if (t == 4) { uint8_be d; } uint8_be e; }
        uint8_be f; }");
    let items = &schema.schemes["A"].body.items;
    assert_eq!(items.len(), 4);
    let Item::Conditional(chain) = &items[1] else {
        panic!("expected a conditional");
    };
    assert_eq!(chain.branches.len(), 3);
    assert!(chain.branches[2].condition.is_none());
    let Item::Conditional(outer) = &items[2] else {
        panic!("expected a conditional");
    };
    assert!(matches!(
        outer.branches[0].body.items[..],
        [Item::Conditional(_), Item::Field(_)]
    ));
    syntax(
        "scheme A { uint8_be t; if (t == 1) { uint8_be a; } uint8_be b; else { uint8_be c; } }",
        1,
        64,
        "without an `if`",
    );
}

#[test]
fn recursion() {
    ok("scheme A { uint8_be n; array<A, $n> children; }");
    ok("scheme A { uint8_be n; if (n == 1) { B b; } } scheme B { A a; }");
    schema("scheme A { A a; }", 1, 8, "always contains itself");
    schema(
        "scheme A { array<B, 2> b; }\nscheme B { A a; }",
        1,
        8,
        "always contains itself",
    );
}

#[test]
fn long_scheme_chains_do_not_overflow_the_stack() {
    let mut source = String::new();
    for i in 0..50_000 {
        source.push_str(&format!("scheme S{i} {{ S{} next; }}\n", i + 1));
    }
    source.push_str("scheme S50000 { uint8_be x; }");
    ok(&source);
}

#[test]
fn defaults() {
    let schema_ok = ok(r#"enum E : uint8_be { X = 1 }
        scheme A { int8_be a = -1; float32 b = 2; bit1 c = true; E d = E.X; E e = 9;
                   string_utf16_le<4> f = "가\n"; }"#);
    let default = |name: &str| schema_ok.schemes["A"].field(name).unwrap().default.clone();
    assert_eq!(default("a"), Some(Value::Integer(-1)));
    assert_eq!(default("b"), Some(Value::Float(2.0)));
    assert_eq!(default("c"), Some(Value::Integer(1)));
    assert_eq!(default("e"), Some(Value::Integer(9)));
    assert_eq!(default("f"), Some(Value::String("가\n".into())));
    let Some(Value::EnumMember(member)) = default("d") else {
        panic!("expected an enum member");
    };
    assert_eq!(member.path(), "E.X");

    let field = |text: &str| format!("scheme B {{ uint8_be b; }} scheme A {{\n{text}; }}");
    schema(&field("uint8_be a = 256"), 2, 14, "out of range (0 to 255)");
    schema(&field("uint8_be a = 1.5"), 2, 14, "expected an integer");
    schema(&field("uint8_be a = true"), 2, 14, "expected an integer");
    schema(&field("float32 a = 1e39"), 2, 13, "out of range");
    schema(&field("string_utf8<2> a = \"가\""), 2, 20, "takes 3 bytes");
    schema(&field("B a = { b = 1 }"), 2, 7, "can have a default");
}

#[test]
fn instances() {
    let with = |text: &str| {
        format!(
            "scheme P {{ uint8_be x; }} scheme Q {{ uint8_be n; P p; array<P, 2> ps;
             if (n == 1) {{ uint8_be v; }} else {{ string_utf8<4> v; }} }}\n{text}"
        )
    };
    ok(&with(
        "Q q = { p = { x = 1 }, ps = [{}, { x = 2 }], v = \"ab\" };",
    ));
    ok(&with("Q q = { v = 3, };"));
    schema(&with("R r;"), 3, 1, "unknown scheme `R`");
    schema(&with("P p = { y = 1 };"), 3, 9, "no field `y`");
    schema(&with("P p = { x = 1, x = 2 };"), 3, 16, "more than once");
    schema(&with("P p = { x = 300 };"), 3, 13, "out of range");
    schema(&with("Q q = { ps = [{}] };"), 3, 14, "has 2 elements");
    schema(&with("Q q = { p = 1 };"), 3, 13, "the fields of `P`");
    schema(&with("P a = b {}; P b;"), 3, 7, "before this one");
    schema(&with("P a; Q b = a {};"), 3, 12, "`a` is a `P`");
}

#[test]
fn imports_need_a_file() {
    schema("import \"a.binscheme\";", 1, 8, "use `load`");
    syntax(
        "scheme A { uint8_be x; }\nimport \"a.binscheme\";",
        2,
        1,
        "before every definition",
    );
}
