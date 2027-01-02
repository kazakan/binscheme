//! The rules of the specification, one accepted or rejected schema at a time.

use binscheme::model::*;
use binscheme::{parse_str, Codec, ErrorKind, Program};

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
        Item::Field(_) | Item::Variable(_) | Item::Endian(_) => None,
    });
    condition.unwrap()
}

/// Writes an expression with every operation in parentheses.
fn show(e: &Expression) -> String {
    format!(
        "({} {} {})",
        show_operand(&e.left),
        e.op,
        show_operand(&e.right)
    )
}

fn show_operand(operand: &Operand) -> String {
    match operand {
        Operand::Expression(e) => show(e),
        Operand::Field(f) => f.path(),
        Operand::Element(e) => {
            let member = e.member.as_ref().map(|m| format!(".{}", m.path()));
            let index = show_operand(&e.index);
            format!("{}[{index}]{}", e.array.path(), member.unwrap_or_default())
        }
        Operand::Function(f) => format!("{}()", f.as_str()),
        Operand::Count(array) => format!("count({})", array.path()),
        Operand::Previous(p) => {
            format!("previous({}, {})", p.field.path(), show_operand(&p.first))
        }
        Operand::Number(n) => format!("number({}, {})", n.text.path(), n.base),
        Operand::Choice(c) => format!(
            "({} ? {} : {})",
            show_operand(&c.condition),
            show_operand(&c.then),
            show_operand(&c.otherwise)
        ),
        Operand::EnumMember(m) => m.path(),
        Operand::Integer(i) => i.to_string(),
    }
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
    let schema = ok(
        "scheme A { int16_le a; uint64_be b; float32 c; float64_le d; bit3 e;
                                 float16 f; float16_dyn g; }",
    );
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
    assert_eq!(*types[5], float(16, Endian::Big));
    assert_eq!(*types[6], float(16, Endian::Dynamic));
    for name in [
        "int8",
        "uint40_be",
        "float8",
        "bit65",
        "bit0",
        "bit08",
        "Missing",
    ] {
        let message = format!("unknown type `{name}`");
        schema_type_error(name, &message);
    }
}

#[test]
fn variable_length_types() {
    let loaded = ok(
        "scheme A { uint32_leb128 a; int8_leb128 b = -128; int64_zigzag c;
                              uint16_vlq d; int64_sqlite e; uint64_sqlite f; }
                     enum E : int16_zigzag { A = -32768 }",
    );
    let varint = |bits, signed, encoding| VarintType {
        bits,
        signed,
        encoding,
    };
    let types: Vec<_> = loaded.schemes["A"].body.fields().map(|f| &f.ty).collect();
    let expected = [
        varint(32, false, VarintEncoding::Leb128),
        varint(8, true, VarintEncoding::Leb128),
        varint(64, true, VarintEncoding::ZigZag),
        varint(16, false, VarintEncoding::Vlq),
        varint(64, true, VarintEncoding::Sqlite),
        varint(64, false, VarintEncoding::Sqlite),
    ];
    assert!(types.into_iter().eq(&expected.map(Type::Varint)));
    let base = BaseType::Varint(varint(16, true, VarintEncoding::ZigZag));
    assert_eq!(loaded.enums["E"].base_type, base);
    for name in [
        "uint32_zigzag",
        "float32_leb128",
        "int33_leb128",
        "leb128",
        "int32_vlq",
        "uint32_sqlite",
    ] {
        schema_type_error(name, &format!("unknown type `{name}`"));
    }
    let too_large = "out of range (0 to 255)";
    schema("scheme A { uint8_leb128 x = 256; }", 1, 29, too_large);
    syntax("scheme int8_zigzag { bit1 x; }", 1, 8, "a built-in type");
}

fn schema_type_error(name: &str, message: &str) {
    schema(&format!("scheme A {{ {name} x; }}"), 1, 12, message);
}

#[test]
fn bit_types() {
    ok("scheme A { bit1 a; bit64 b; bit13 c; uint8_be d; array<bit12, 3> e; }");
    ok("scheme A { array<bit1, 3> a; } A x = { a = [true, 0, 1] };");
    schema(
        "scheme A { array<bit3, 2> a; } A x = { a = [7, 8] };",
        1,
        48,
        "out of range (0 to 7)",
    );
}

#[test]
fn bit_types_with_a_size() {
    let loaded = ok(
        "scheme A { uint8_be n; bit<5> a; bit<$n> b; sbit<5> c; sbit<$n - 1> d;
                                unary e; rice<0> f; rice<$n> g; array<bit<index()>, 3> h; }",
    );
    let types: Vec<_> = loaded.schemes["A"].body.fields().map(|f| &f.ty).collect();
    let n = || {
        Size::Field(FieldReference {
            segments: vec!["n".to_string()],
        })
    };
    assert_eq!(*types[1], Type::Bit { bits: 5 });
    let sized = |signed, size| Type::SizedBit { signed, size };
    assert_eq!(*types[2], sized(false, n()));
    assert_eq!(*types[3], sized(true, Size::Fixed(5)));
    assert!(matches!(
        types[4],
        Type::SizedBit {
            signed: true,
            size: Size::Expression(_)
        }
    ));
    assert_eq!(*types[5], Type::Unary);
    let rice = |size| Type::Rice { size };
    assert_eq!(*types[6], rice(Size::Fixed(0)));
    assert_eq!(*types[7], rice(n()));

    for name in ["bit<0>", "bit<65>", "sbit<0>", "sbit<65>"] {
        schema_type_error(name, "must be 1 to 64");
    }
    schema_type_error("rice<64>", "must be 0 to 63");
    schema_type_error("sbit", "unknown type `sbit`");
    for name in ["const unary", "const sbit<3>", "const rice<1>"] {
        let source = format!("scheme A {{ {name} x = 1; }}");
        schema(&source, 1, 18, "cannot be a constant");
    }
    schema(
        "scheme A { unary x = 1; }",
        1,
        12,
        "cannot be a constant or have a default value",
    );
    let measured = "cannot be in the size of a bit type";
    schema("scheme A { bit<remaining()> x; }", 1, 16, measured);
    syntax("scheme A { bit<...> x; }", 1, 16, "an integer or a `$`");
    syntax("scheme unary { uint8_be x; }", 1, 8, "built-in type");
    syntax("enum E : unary { A = 1 }", 1, 10, "an integer type");
    schema(
        "scheme A { array<unary, ...> x; }",
        1,
        18,
        "an array of a bit type needs a size",
    );
    // Without `<`, these are names.
    ok("scheme sbit { bit1 bit; } scheme rice { sbit unary; }");
    ok("scheme A { sbit<4> x; array<rice<1>, 2> y; } A a = { x = -8, y = [-9, 9] };");
    schema(
        "scheme A { sbit<4> x; } A a = { x = 8 };",
        1,
        37,
        "out of range (-8 to 7)",
    );
}

#[test]
fn packed_schemes() {
    let loaded = ok("packed scheme A { bit1 x; } scheme packed { A a; } packed p;");
    assert!(loaded.schemes["A"].packed);
    assert!(!loaded.schemes["packed"].packed);
    assert_eq!(loaded.instances["p"].scheme_name, "packed");
    schema(
        "packed scheme A { bit1 x; } scheme B { array<A, ...> a; }",
        1,
        46,
        "an array of a bit type needs a size",
    );
    syntax("packed enum E : uint8_be { A = 1 }", 1, 8, "keyword");
}

#[test]
fn numbers_of_elements() {
    let condition = |c: &str| {
        only_condition(&format!(
            "scheme A {{ array<uint8_be, 3> a; if ({c}) {{ uint8_be b; }} }}"
        ))
    };
    assert_eq!(show(&condition("count(a) * 2 > 5")), "((count(a) * 2) > 5)");
    ok("scheme A { array<uint8_be, 3> a; array<uint8_be, count($a)> b; uint8_be count; }");
    schema(
        "scheme A { uint8_be a; array<uint8_be, count($a)> b; }",
        1,
        47,
        "`a` is not an array",
    );
    schema(
        "scheme A { array<uint8_be, count($a)> b; }",
        1,
        35,
        "no field `a`",
    );
    syntax(
        "scheme A { array<uint8_be, 3> a; array<uint8_be, count(a)> b; }",
        1,
        56,
        "expected `$`",
    );
}

#[test]
fn values_of_the_element_before() {
    ok("scheme A { let x = previous(y, 0); let y = x + 1; }");
    ok("scheme A { B b; let x = previous(b.y, 1 == 1 ? 2 : 3); } scheme B { uint8_be y; }");
    schema(
        "scheme A { let x = previous(y, 0); if (x) { uint8_be y; } }",
        1,
        29,
        "no unconditional field or variable `y`",
    );
    schema(
        "scheme A(p) { let x = previous(p, 0); }",
        1,
        32,
        "no unconditional field or variable `p`",
    );
    schema(
        "scheme A { float32 y; let x = previous(y, 0); }",
        1,
        40,
        "`y` is not an integer or an enum",
    );
    schema(
        "scheme A { uint8_be y; if (previous(y, 0)) { uint8_be z; } }",
        1,
        28,
        "can only be in the calculation of a variable",
    );
    syntax("scheme A { let x = previous(x); }", 1, 30, "expected `,`");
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
fn elements_and_functions() {
    let entry = "scheme E { uint8_be size; float32 f; if (size) { uint8_be x; } }";
    let with = |field: &str| {
        format!(
            "{entry}\nscheme P(n) {{ array<uint8_be, $n> x; }}\nscheme A {{ uint8_be n; \
             array<uint8_be, 2> a; array<E, 2> e; array<array<uint8_be, 2>, 2> nested;\n{field} }}"
        )
    };
    let condition = |text: &str| {
        show(&only_condition(&format!(
            "scheme A {{ uint8_be n; array<uint8_be, 2> a; if ({text}) {{ uint8_be x; }} }}"
        )))
    };
    assert_eq!(
        condition("a[n + 1] & 3 == a[0]"),
        "((a[(n + 1)] & 3) == a[0])"
    );
    assert_eq!(condition("a[a[1]]"), "(a[a[1]] != 0)");
    assert_eq!(
        condition("remaining() > end() - 4"),
        "(remaining() > (end() - 4))"
    );
    let schema = ok(&with(
        "array<uint8_be, $e[$n].size> x; array<uint8_be, remaining()> y;",
    ));
    let size = |name: &str| match &schema.schemes["A"].field(name).unwrap().ty {
        Type::Array { size, .. } => size.clone(),
        _ => panic!("not an array"),
    };
    let Size::Element(element) = size("x") else {
        panic!("not an element");
    };
    assert_eq!(show_operand(&Operand::Element(element)), "e[n].size");
    assert_eq!(size("y"), Size::Function(Function::Remaining));
    ok(&with(
        "array<array<uint8_be, $a[index()]>, 2> x; array<P($a[index()]), 2> y;",
    ));
    ok(&with("array<E, until (size == 0 || remaining() == 0)> x;"));

    // The names of the functions are not reserved.
    ok(
        "scheme index(end) { uint8_be remaining; if (remaining == end) { uint8_be x; } }
        scheme A { uint8_be index; index($index) end; array<index($index), $index> x; }",
    );

    let fails = |field: &str, message: &str| {
        let error = parse_str(&with(field)).unwrap_err();
        assert!(error.to_string().contains(message), "{field}: {error}");
        assert_eq!(error.line(), Some(4), "{field}");
    };
    fails("array<uint8_be, $n[0]> x;", "`n` is not an array");
    fails("array<uint8_be, $b[0]> x;", "no field `b`");
    fails("array<uint8_be, $a> x;", "`a` is not an integer");
    fails(
        "array<uint8_be, $nested[0]> x;",
        "`nested[...]` is not an integer",
    );
    fails("array<uint8_be, $e[0]> x;", "`e[...]` is not an integer");
    fails(
        "array<uint8_be, $e[0].f> x;",
        "`e[...].f` is not an integer",
    );
    fails("array<uint8_be, $e[0].x> x;", "no unconditional field `x`");
    fails(
        "array<uint8_be, $a[0].x> x;",
        "elements of `a` are not schemes",
    );
    fails(
        "array<uint8_be, $a[remaining()]> x;",
        "cannot be in the index",
    );
    fails("array<uint8_be, $a[index()]> x;", "needs to be in the type");
    fails("if (index()) { uint8_be x; }", "needs to be in the type");
    fails(
        "array<E, until (index() == 2)> x;",
        "needs to be in the type",
    );
    fails("P(index()) x;", "needs to be in the type");
    fails("P(remaining()) x;", "cannot be in an argument");
    fails("array<uint8_be, size()> x;", "expected `remaining()`");
    fails("array<uint8_be, end(1)> x;", "expected `)`");
}

#[test]
fn bit_operators() {
    let condition = |text: &str| {
        show(&only_condition(&format!(
            "scheme A {{ uint8_be a; uint8_be b; if ({text}) {{ uint8_be x; }} }}"
        )))
    };
    assert_eq!(condition("a | b ^ 1 & 2"), "(a | (b ^ (1 & 2)))");
    assert_eq!(condition("a & 1 << 2 + b"), "(a & (1 << (2 + b)))");
    assert_eq!(condition("a >> 1 << b"), "((a >> 1) << b)");
    assert_eq!(condition("a & 1 && b | 2"), "((a & 1) && (b | 2))");
    assert_eq!(condition("a << 1 > b >> 1"), "((a << 1) > (b >> 1))");
    // Unlike in C, comparisons come last.
    assert_eq!(condition("a & 4 == 4"), "((a & 4) == 4)");
    assert_eq!(condition("4 != a & 4"), "(4 != (a & 4))");
    assert_eq!(condition("a | 1 < b ^ 2"), "((a | 1) < (b ^ 2))");
    assert_eq!(condition("a & (b == 1)"), "(a & (b == 1))");

    let with = |condition: &str| format!("scheme A {{ uint8_be a;\nif ({condition}) {{ A b; }} }}");
    syntax(&with("~a"), 2, 5, "unexpected character `~`");
    syntax(&with("a & & a"), 2, 9, "expected a field");

    let schema = ok("scheme A { array<uint8_be, 1 << 3 | 1> a; uint8_be n;
                     array<array<uint8_be,$n>>1>,$n&3>b; }");
    let fields = &schema.schemes["A"];
    let Type::Array { element, size } = &fields.field("b").unwrap().ty else {
        panic!("not an array");
    };
    assert!(matches!(size, Size::Expression(e) if show(e) == "(n & 3)"));
    assert!(
        matches!(&**element, Type::Array { size: Size::Expression(e), .. } if show(e) == "(n >> 1)")
    );
    let Type::Array { size, .. } = &fields.field("a").unwrap().ty else {
        panic!("not an array");
    };
    assert_eq!(*size, Size::Fixed(9));
    schema_error(
        "scheme A { array<uint8_be, 1 << 2 - 3> a; }",
        "shift by a negative number",
    );
    schema_error("scheme A { array<uint8_be, 1 << 127> a; }", "too large");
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

#[test]
fn hexadecimal_numbers() {
    let schema = ok(
        "enum E : uint8_be { A = 0xfF } scheme A { uint32_be x = 0x89504E47;
                     if (x == 0x10) { array<uint8_be, 0x2> y; } }",
    );
    assert_eq!(schema.enums["E"].values["A"].value, 255);
    let x = schema.schemes["A"].field("x").unwrap();
    assert_eq!(x.default, Some(Value::Integer(0x8950_4e47)));
    for number in ["0x", "0xG1", "0x1_0", "0X1"] {
        let source = format!("scheme A {{ uint8_be x = {number}; }}");
        syntax(&source, 1, 25, "invalid number");
    }
}

#[test]
fn new_words_are_not_reserved() {
    let schema = ok(
        "scheme at { uint8_be endian; uint8_be const; uint8_be until; }
                     scheme const { at at; at sized; } scheme endian { const le; const x; }
                     scheme sized { endian endian; } scheme S { sized s; const c; }",
    );
    assert_eq!(schema.schemes["at"].body.items.len(), 3);
    syntax("scheme at(x) { uint8_be y; }", 1, 8, "the name `at`");
}

#[test]
fn calculations() {
    let schema = ok("scheme A(p) { uint8_be n; array<uint8_be, $n - 2 * ($p + 1)> a;
                     array<uint8_be, (1 + 2) * 4> b; string_utf8<($n)> c; if (n % 2 == 1) { uint8_be d; } }");
    let a = &schema.schemes["A"];
    let size = |name| match &a.field(name).unwrap().ty {
        Type::Array { size, .. } | Type::String { size, .. } => size.clone(),
        _ => unreachable!(),
    };
    let Size::Expression(e) = size("a") else {
        panic!("{:?}", size("a"));
    };
    assert_eq!(show(&e), "(n - (2 * (p + 1)))");
    assert_eq!(size("b"), Size::Fixed(12));
    assert!(matches!(size("c"), Size::Field(_)));
    assert_eq!(a.parameters, ["p"]);
    schema_error(
        "scheme A { array<uint8_be, 2 - 3> a; }",
        "the size is negative",
    );
    schema_error("scheme A { array<uint8_be, 2 / 0> a; }", "division by zero");
    schema_error(
        "scheme A { uint8_be n; string_utf16_le<1 + 2> a; }",
        "must be even",
    );
    syntax(
        "scheme A { uint8_be n; array<uint8_be, n> a; }",
        1,
        40,
        "expected a size",
    );
    syntax(
        "scheme A { uint8_be n; array<uint8_be, $n == 1> a; }",
        1,
        43,
        "expected `>`",
    );
}

/// Like `schema`, without the position.
fn schema_error(source: &str, message: &str) {
    let error = parse_str(source).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Schema, "{error}");
    assert!(error.message().contains(message), "{error}");
}

#[test]
fn nothing_follows_the_end_of_the_data() {
    ok(
        "scheme A { uint8_be o; if (o > 1) { array<uint8_be, ...> a; } else { string_utf8<...> b; }
        at ($o) uint8_be c; at ($o) array<uint8_be, ...> d; at ($o) uint8_be e; }",
    );
    ok("scheme A { array<uint8_be, ...> a; } scheme B { sized<A, 4> a; uint8_be b; }");
    let message = "can never be read";
    schema_error("scheme A { string_utf8<...> a; uint8_be b; }", message);
    schema_error(
        "scheme A { uint8_be n; if (n) { array<uint8_be, ...> a; } if (n == 2) { uint8_be b; } }",
        message,
    );
    // Also through other schemes, in any order.
    schema_error(
        "scheme C { B b; uint8_be c; } scheme B { uint8_be n; A a; } scheme A { array<uint8_be, ...> a; }",
        message,
    );
    schema_error(
        "scheme A { array<uint8_be, ...> a; } scheme B { array<A, 2> a; }",
        "elements of an array cannot reach",
    );
    schema_error("scheme A { array<array<bit3, 2>, ...> a; }", "needs a size");
}

#[test]
fn until_needs_schemes() {
    ok("enum T : uint8_be { END = 0 } scheme E { T t; } scheme A { array<E, until (t == T.END)> a; }");
    let message = "must be schemes";
    schema_error("scheme A { array<uint8_be, until (x == 0)> a; }", message);
    schema_error(
        "enum T : uint8_be { X = 0 } scheme A { array<T, until (x == 0)> a; }",
        message,
    );
    schema_error("scheme A { array<E, until (x == 0)> a; }", "unknown type");
    // Only the fields of the element count.
    schema_error(
        "scheme E { uint8_be x; } scheme A { uint8_be n; array<E, until (x == n)> a; }",
        "no field `n`",
    );
    schema_error(
        "scheme A { uint8_be x; array<A, until (x == 0)> a; }",
        "always contains itself",
    );
    ok("scheme A { uint8_be n; sized<array<A, ...>, $n> a; }");
    syntax(
        "scheme A { string_utf8<until 1> a; }",
        1,
        30,
        "expected `0`",
    );
}

#[test]
fn sized_is_the_type_of_a_field() {
    schema_error(
        "scheme A { array<sized<uint8_be, 2>, 3> a; }",
        "cannot be the element",
    );
    schema_error(
        "scheme A { sized<sized<uint8_be, 2>, 3> a; }",
        "inside another",
    );
    schema_error("scheme A { sized<A, 3> a; }", "always contains itself");
    ok(
        "scheme H { uint8_be n; } scheme A { sized<H, 3> h; array<uint8_be, $h.n> a; }
        A x = { h = { n = 1 }, a = [2] };",
    );
    syntax("scheme A { sized<uint8_be, ...> a; }", 1, 28, "expected");
}

#[test]
fn constants_need_a_value() {
    let schema = ok("scheme A { const uint8_be x = 1; uint8_be y = 1; }");
    let constant = |name| schema.schemes["A"].field(name).unwrap().constant;
    assert!(constant("x") && !constant("y"));
    syntax(
        "scheme A { const uint8_be x; }",
        1,
        28,
        "value of the constant",
    );
    schema_error("scheme A { const uint8_be x = 256; }", "out of range");
    schema_error("scheme A { const float32 x = 1; }", "a float cannot");
    schema_error(
        "scheme A { const array<uint8_be, 1> x = 1; }",
        "only numbers",
    );
}

#[test]
fn offsets_and_byte_orders() {
    let schema = ok("scheme A { uint8_be o; endian = le; at ($o * 2) uint16_dyn x; }");
    let body = &schema.schemes["A"].body;
    assert!(matches!(body.items[1], Item::Endian(Endian::Little)));
    assert!(matches!(
        body.field("x").unwrap().offset,
        Some(Operand::Expression(_))
    ));
    schema_error(
        "scheme A { at ($o) uint8_be x; uint8_be o; }",
        "no field `o`",
    );
    syntax(
        "scheme A { endian = dyn; uint8_be x; }",
        1,
        21,
        "`le` or `be`",
    );
    schema_error("scheme A { at (0) A a; }", "always contains itself");
}

#[test]
fn parameters() {
    ok(
        "enum E : uint8_be { X = 1 } scheme B(a, b) { if (a == E.X) { uint8_be c; } }
        scheme A { E e; B($e, -1 - 2) b; array<B(1, 2), 3> bs; }",
    );
    schema_error("scheme B(a, a) { uint8_be c; }", "already defined");
    schema_error("scheme B(a) { uint8_be a; }", "already defined");
    schema_error(
        "scheme B(a) { uint8_be c; } scheme A { B b; }",
        "1 parameters, but 0",
    );
    schema_error(
        "scheme A { uint8_be x; } scheme B { A(1) a; }",
        "0 parameters, but 1",
    );
    schema_error(
        "scheme B(a) { uint8_be c; } scheme A { float32 f; B($f) b; }",
        "not an integer or an enum",
    );
    schema_error(
        "scheme B(a) { uint8_be c; } scheme A { B(1) b; array<uint8_be, $b.a> x; }",
        "no unconditional field `a`",
    );
    syntax("scheme B() { uint8_be c; }", 1, 10, "name of a parameter");
}

#[test]
fn calculated_variables() {
    let value = |text: &str| {
        let schema = ok(&format!(
            "enum E : uint8_be {{ X = 1 }} scheme A {{ uint8_be a; uint8_be b; string_utf8<4> s; \
             let x = {text}; }}"
        ));
        let value = show_operand(&schema.schemes["A"].body.variables().next().unwrap().value);
        value
    };
    assert_eq!(value("5"), "5");
    assert_eq!(value("a + b * 2"), "(a + (b * 2))");
    assert_eq!(value("a == E.X"), "(a == E.X)");
    assert_eq!(value("a ? 1 : b ? 2 : 3"), "(a ? 1 : (b ? 2 : 3))");
    assert_eq!(value("a ? b ? 1 : 2 : 3"), "(a ? (b ? 1 : 2) : 3)");
    assert_eq!(
        value("a || b ? a + 1 : b - 1"),
        "((a || b) ? (a + 1) : (b - 1))"
    );
    assert_eq!(value("(a ? 1 : 2) + 1"), "((a ? 1 : 2) + 1)");
    assert_eq!(value("number(s)"), "number(s, 10)");
    assert_eq!(value("number(s, 0x10) * 2"), "(number(s, 16) * 2)");
    let condition = "scheme A { uint8_be a; if (a ? 0 : 1) { uint8_be x; } }";
    assert_eq!(show(&only_condition(condition)), "((a ? 0 : 1) != 0)");

    // Variables are not fields.
    let schema = ok("scheme A { uint8_be a; let b = a; if (b) { let c = b; uint8_be d; } }");
    let body = &schema.schemes["A"].body;
    assert_eq!(body.fields().map(|f| &f.name).collect::<Vec<_>>(), ["a"]);
    assert!(body.field("b").is_none());
    assert!(matches!(&body.items[1], Item::Variable(v) if v.name == "b"));

    // Everything after a variable can use it, and it does not get in the way of anything.
    ok(
        "scheme H { uint8_be a; let n = a; } scheme P(n) { uint8_be x; }
        scheme A { H h; let m = h.n; bit4 b; let c = b; bit4 d; array<uint8_be, $h.n + $m> e;
                   at ($c) P($m) f; array<H, until (n == 0)> g; let k = g[0].n;
                   if (m) { uint8_be o; } sized<P($k), $k> q; array<uint8_be, ...> r; let s = m; }",
    );
    // `let` and `number` are not reserved.
    ok("scheme let { uint8_be number; } scheme A { let let; let x; let y = let.number; }");
    syntax(
        "enum let : uint8_be { X = 1 }",
        1,
        6,
        "an enum cannot have the name `let`",
    );
}

#[test]
fn what_variables_can_refer_to() {
    let with = |rest: &str| {
        format!("scheme H {{ if (1) {{ uint8_be q; }} float32 f; }} scheme A {{ uint8_be a; string_utf8<2> s; H h;\n{rest} }}")
    };
    let accepts = |rest: &str| {
        ok(&with(rest));
    };
    // Fields of a conditional block before it, also if several branches have them.
    accepts("if (a) { uint8_be b; } let x = a ? b : 0;");
    accepts("if (a) { if (a) { uint8_be b; } let x = b; } else { uint16_be b; } let y = b;");
    accepts("if (a) { array<uint8_be, 2> b; } else { uint8_be c; } let y = a ? b[0] : c;");
    accepts("if (a) { string_utf8<2> t; } let y = number(t);");

    let fails = |rest: &str, message: &str| {
        let error = parse_str(&with(rest)).unwrap_err();
        assert!(error.to_string().contains(message), "{rest}: {error}");
        assert_eq!(error.line(), Some(2), "{rest}");
    };
    fails("let x = x;", "no field `x`");
    fails("let x = b; uint8_be b;", "no field `b`");
    fails("if (a) { uint8_be b; } else { let x = b; }", "no field `b`");
    fails(
        "if (a) { uint8_be b; } else { float32 b; } let x = b;",
        "`b` is not",
    );
    fails("let x = h.q;", "no unconditional field `q`");
    fails("let x = h.f;", "`h.f` is not an integer");
    fails("let x = s;", "`s` is not an integer");
    fails("let x = number(a);", "`a` is not a string");
    fails("let x = number(s, 1);", "a base from 2 to 36");
    fails("let x = number(s, a);", "a base from 2 to 36");
    fails(
        "let x = remaining();",
        "cannot be in the calculation of a variable",
    );
    fails("let x = index();", "needs to be in the type");
    fails("let x = a ? 1;", "expected `:`");
    fails("let x = a", "expected `;`");
    fails("let a = 1;", "`a` is already defined");
    fails("let x = 1; uint8_be x;", "`x` is already defined");
    fails("if (number(s)) { uint8_be x; }", "(`let`)");
    fails("array<uint8_be, number($s)> x;", "(`let`)");
    // Conditions and sizes still need fields that are always there.
    fails(
        "if (a) { uint8_be b; } if (b) { uint8_be c; }",
        "no field `b`",
    );
    fails(
        "if (a) { let b = 1; } array<uint8_be, $b> c;",
        "no field `b`",
    );
    schema(
        "scheme A { uint8_be a; let b = a; } A x = { b = 1 };",
        1,
        45,
        "`b` is calculated, so it cannot be set",
    );
}

#[test]
fn nesting_of_choices_is_limited() {
    for text in ["1 ? ".repeat(100_000), "1 ? 2 : ".repeat(100_000)] {
        let error = parse_str(&format!("scheme A {{ let x = {text}1; }}")).unwrap_err();
        assert!(error.message().contains("levels deep"), "{error}");
    }
}

/// Threads can have only 512 KiB for the stack. Without optimizations, this needs more.
#[test]
fn long_expressions_fit_on_a_small_stack() {
    let long = "1".to_string() + &" + n".repeat(500);
    // Every operator binds tighter than the one before it, so each is a level of its own.
    let one = "1 || 1 && 1 | 1 ^ 1 & 1 == 1 << 1 + 1 * (";
    let deep = one.repeat(55) + "n" + &")".repeat(55);
    let choices = "n ? (".repeat(64) + "n" + &") : 1".repeat(64);
    let size = if cfg!(debug_assertions) { 2048 } else { 512 };
    let check = move || {
        for e in [&long, &deep, &choices] {
            let source = format!("scheme S {{ uint8_be n; let x = {e}; }}");
            let codec = Codec::new(Program::new(&parse_str(&source).unwrap()).into(), "S");
            let codec = codec.unwrap();
            let fields = codec.decode(&[1]).unwrap();
            assert_eq!(codec.encode(&fields).unwrap(), [1]);
        }
        let error = parse_str(&format!("scheme S {{ uint8_be n; let x = {long} + 1; }}"));
        let error = error.unwrap_err();
        assert!(
            error.message().contains("more than 500 operators"),
            "{error}"
        );
    };
    let thread = std::thread::Builder::new().stack_size(size * 1024);
    thread.spawn(check).unwrap().join().unwrap();
}
