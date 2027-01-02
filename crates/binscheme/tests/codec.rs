//! The binary format, compared with bytes that are written out by hand.

use std::cell::Cell;
use std::io::{self, Write};
use std::sync::Arc;

use binscheme::model::{EnumMemberReference, Value};
use binscheme::{parse_str, Codec, CodecError, Limits, Program, WriteError};

fn codec(source: &str, scheme: &str) -> Codec {
    let schema = parse_str(source).unwrap_or_else(|e| panic!("{e}\n{source}"));
    Codec::new(Arc::new(Program::new(&schema)), scheme).unwrap()
}

type Fields = Vec<(String, Value)>;

fn fields<const N: usize>(fields: [(&str, Value); N]) -> Fields {
    fields.map(|(name, value)| (name.to_string(), value)).into()
}

fn int(value: i128) -> Value {
    Value::Integer(value)
}

fn text(value: &str) -> Value {
    Value::String(value.to_string())
}

fn ints(values: &[i128]) -> Value {
    Value::Array(values.iter().copied().map(int).collect())
}

fn scheme<const N: usize>(values: [(&str, Value); N]) -> Value {
    Value::Scheme(fields(values))
}

/// Checks that the fields and the bytes turn into each other.
fn both_ways(codec: &Codec, value: Fields, bytes: &[u8]) {
    assert_eq!(codec.encode(&value).unwrap(), bytes);
    assert_eq!(codec.decode(bytes).unwrap(), value);
}

fn error<T: std::fmt::Debug>(result: Result<T, CodecError>, path: &str, message: &str) {
    let error = result.unwrap_err();
    assert_eq!(error.path(), path, "{error}");
    assert!(error.message().contains(message), "{error}");
}

#[test]
fn integers_and_floats() {
    let codec = codec(
        "scheme S { uint16_be a; uint16_le b; int32_le c; int64_be d; uint64_le e;
                    float32 f; float32_le g; float64_be h; int8_be i; }",
        "S",
    );
    let value = fields([
        ("a", int(0x0102)),
        ("b", int(0x0102)),
        ("c", int(-2)),
        ("d", int(i128::from(i64::MIN))),
        ("e", int(i128::from(u64::MAX))),
        ("f", Value::Float(1.5)),
        ("g", Value::Float(-2.0)),
        ("h", Value::Float(1.0)),
        ("i", int(-128)),
    ]);
    let bytes = [
        &[1, 2, 2, 1, 0xfe, 0xff, 0xff, 0xff][..],
        &[0x80, 0, 0, 0, 0, 0, 0, 0],
        &[0xff; 8],
        &[0x3f, 0xc0, 0, 0],
        &[0, 0, 0, 0xc0],
        &[0x3f, 0xf0, 0, 0, 0, 0, 0, 0],
        &[0x80],
    ]
    .concat();
    both_ways(&codec, value, &bytes);
}

#[test]
fn bit_fields_are_packed_from_the_highest_bit() {
    let source = "scheme S { bit1 a; bit3 b; uint8_be c; bit5 d; bit3 e; bit2 f;
                             if (a == 1) { bit7 g; } bit4 h; }";
    let codec = codec(source, "S");
    let value = fields([
        ("a", int(1)),
        ("b", int(0b101)),
        ("c", int(7)),
        ("d", int(0b10001)),
        ("e", int(0b110)),
        ("f", int(0b11)),
        ("g", int(0b1000001)),
        ("h", int(0b1001)),
    ]);
    let bytes = [
        0b1101_0000,
        7,
        0b1000_1110,
        0b1100_0000,
        0b1000_0010,
        0b1001_0000,
    ];
    both_ways(&codec, value.clone(), &bytes);
    // Padding bits are ignored when reading.
    let padded = [
        0b1101_1111,
        7,
        0b1000_1110,
        0b1111_1111,
        0b1000_0011,
        0b1001_1111,
    ];
    assert_eq!(codec.decode(&padded).unwrap(), value);
    error(codec.encode(&fields([("b", int(8))])), "b", "(0 to 7)");
}

#[test]
fn bit_arrays_continue_the_run_of_bits() {
    let source = "scheme S { bit2 a; array<bit3, 4> b; bit1 c; bit1 d; uint8_be n;
                             array<bit4, $n> e; bit4 f; array<array<bit3, 3>, 2> g;
                             uint8_be h; array<bit7, 1> i; }";
    let codec = codec(source, "S");
    let g = Value::Array(vec![ints(&[1, 2, 3]), ints(&[4, 5, 6])]);
    let with = |e: &[i128]| {
        fields([
            ("a", int(0b10)),
            ("b", ints(&[0b101, 0b001, 0b110, 0b011])),
            ("c", int(1)),
            ("d", int(0)),
            ("n", int(e.len() as i128)),
            ("e", ints(e)),
            ("f", int(0b1001)),
            ("g", g.clone()),
            ("h", int(0xff)),
            ("i", ints(&[0b1000001])),
        ])
    };
    // a 10, b 101 001 110 011, c 1, d 0
    let head = [0b1010_1001, 0b1100_1110];
    // e 0001 0010 0011, f 1001, g 001 010 011 100 101 110 and padding
    let odd = [
        0b0001_0010,
        0b0011_1001,
        0b0010_1001,
        0b1100_1011,
        0b1000_0000,
    ];
    let bytes = [&head[..], &[3], &odd, &[0xff, 0b1000_0010]].concat();
    both_ways(&codec, with(&[1, 2, 3]), &bytes);
    let mut padded = bytes.clone();
    padded[7] |= 0x3f;
    padded[9] |= 1;
    assert_eq!(codec.decode(&padded).unwrap(), with(&[1, 2, 3]));
    // f 1001, g 0010 10011100 101110 and padding
    let none = [0b1001_0010, 0b1001_1100, 0b1011_1000];
    let bytes = [&head[..], &[0], &none, &[0xff, 0b1000_0010]].concat();
    both_ways(&codec, with(&[]), &bytes);

    error(codec.encode(&with(&[1, 16])), "e[1]", "(0 to 15)");
    error(codec.decode(&[0, 0, 7, 0, 0, 0]), "e", "needs 4 bytes");
    error(
        codec.decode(&[0, 0, 0, 0, 0]),
        "g",
        "need at least 18 bits, but only 12",
    );
}

#[test]
fn bit_arrays_at_every_position() {
    for (before, bits) in (0..8).flat_map(|before| (1..=7).map(move |bits| (before, bits))) {
        let first = match before {
            0 => String::new(),
            before => format!("bit{before} a; "),
        };
        let source = format!("scheme S {{ uint8_be n; {first}array<bit{bits}, $n> x; }}");
        let codec = codec(&source, "S");
        for count in 0..18 {
            let values: Vec<i128> = (0..count).map(|i| (i * 37 + 1) % (1 << bits)).collect();
            // Compare with the bits written as text.
            let mut text = "1".repeat(before);
            text.extend(values.iter().map(|v| format!("{v:0bits$b}")));
            text.extend(vec!["0"; text.len().next_multiple_of(8) - text.len()]);
            let mut bytes = vec![count as u8];
            let starts = (0..text.len()).step_by(8);
            bytes.extend(starts.map(|i| u8::from_str_radix(&text[i..i + 8], 2).unwrap()));
            let mut value = fields([("n", int(count)), ("x", ints(&values))]);
            if before > 0 {
                value.insert(1, ("a".to_string(), int((1 << before) - 1)));
            }
            both_ways(&codec, value, &bytes);
            if bytes.len() > 1 {
                assert!(codec.decode(&bytes[..bytes.len() - 1]).is_err());
            }
        }
    }
}

#[test]
fn elements_smaller_than_a_byte() {
    // Eight elements fit in a byte, so a count above the bytes that are left is valid.
    let source = "scheme S { uint8_be n; array<array<bit1, 1>, $n> x; }
        scheme T { uint8_be n; array<P, $n> x; } scheme P { bit1 a; array<bit1, 7> b; bit1 c; }
        scheme U { uint32_be n; uint8_be m; array<array<bit1, $m>, $n> x; }";
    let small = codec(source, "S");
    assert!(small.decode(&[16, 0xff, 0xff]).is_ok());
    error(
        small.decode(&[17, 0xff, 0xff]),
        "x",
        "need at least 17 bits, but only 16",
    );
    error(
        codec(source, "T").decode(&[2, 0, 0, 0]),
        "x",
        "need at least 4 bytes",
    );
    error(
        codec(source, "U").decode(&[0xff; 4 + 1]),
        "x",
        "limit of 65536",
    );
}

#[test]
fn enums_keep_unknown_values() {
    let codec = codec(
        "enum E : uint16_le { A = 1, B = 2, C = 2 } scheme S { E x; array<E, 2> y; }",
        "S",
    );
    let member = |member: &str| {
        Value::EnumMember(EnumMemberReference {
            enum_name: "E".into(),
            member: member.into(),
        })
    };
    let value = fields([
        ("x", int(500)),
        ("y", Value::Array(vec![member("A"), member("B")])),
    ]);
    both_ways(&codec, value, &[0xf4, 1, 1, 0, 2, 0]);
    let y = Value::Array(vec![member("C"), int(1)]);
    let bytes = codec.encode(&fields([("x", member("A")), ("y", y)]));
    assert_eq!(bytes.unwrap(), [1, 0, 2, 0, 1, 0]);
    error(codec.encode(&fields([("x", member("D"))])), "x", "enum `E`");
}

#[test]
fn strings() {
    let source = "scheme S { string_utf8<4> a; string_utf16_le<6> b; uint8_be n;
                             string_utf16_be<$n> c; }";
    let codec = codec(source, "S");
    let value = fields([
        ("a", text("가")),
        ("b", text("A")),
        ("n", int(4)),
        ("c", text("B\0")),
    ]);
    let bytes = [0xea, 0xb0, 0x80, 0, 0x41, 0, 0, 0, 0, 0, 4, 0, 0x42, 0, 0];
    both_ways(&codec, value, &bytes);

    let with = |a: &str| fields([("a", text(a)), ("b", text("")), ("c", text(""))]);
    error(codec.encode(&with("가나")), "a", "takes 6 bytes");
    let mut broken = bytes;
    broken[0] = 0xff;
    error(codec.decode(&broken), "a", "not valid UTF-8");
    broken = bytes;
    broken[10] = 3;
    error(codec.decode(&broken[..14]), "c", "cannot take 3 bytes");
    let mut surrogate = bytes;
    surrogate[11] = 0xd8;
    error(codec.decode(&surrogate), "c", "not valid UTF-16");
}

#[test]
fn sizes_are_computed_or_checked() {
    let codec = codec(
        "scheme H { uint8_be kind = 9; uint8_be n = 7; }
         scheme S { H h; array<uint16_be, $h.n> x; string_utf8<$h.n> s; }",
        "S",
    );
    let value = |h: Value, s: &str| fields([("h", h), ("x", ints(&[1, 2])), ("s", text(s))]);
    let bytes = [9, 2, 0, 1, 0, 2, b'a', b'b'];
    assert_eq!(codec.encode(&value(scheme([]), "ab")).unwrap(), bytes);
    let given = scheme([("n", int(2))]);
    assert_eq!(codec.encode(&value(given, "ab")).unwrap(), bytes);

    let wrong = scheme([("n", int(3))]);
    error(codec.encode(&value(wrong, "ab")), "x", "but `h.n` is 3");
    error(
        codec.encode(&value(scheme([]), "abc")),
        "h.n",
        "different sizes",
    );
}

#[test]
fn a_size_that_does_not_fit_is_an_error() {
    let codec = codec("scheme S { bit2 n; string_utf8<$n> s; }", "S");
    assert_eq!(
        codec.encode(&fields([("s", text("abc"))])).unwrap(),
        b"\xc0abc"
    );
    error(
        codec.encode(&fields([("s", text("abcd"))])),
        "n",
        "4 is out of range",
    );
}

#[test]
fn nested_arrays_share_a_size() {
    let source = "scheme S { uint8_be n; uint8_be m; array<array<int16_be, $m>, $n> x; }";
    let codec = codec(source, "S");
    let x = Value::Array(vec![ints(&[1, -1]), ints(&[2, 3]), ints(&[4, 5])]);
    let value = fields([("n", int(3)), ("m", int(2)), ("x", x.clone())]);
    let bytes = [3, 2, 0, 1, 0xff, 0xff, 0, 2, 0, 3, 0, 4, 0, 5];
    both_ways(&codec, value, &bytes);
    assert_eq!(codec.encode(&fields([("x", x)])).unwrap(), bytes);
    let uneven = Value::Array(vec![ints(&[1]), ints(&[2, 3])]);
    error(
        codec.encode(&fields([("x", uneven)])),
        "m",
        "different sizes",
    );
}

const BRANCHES: &str = "scheme S { uint8_be t; uint8_be n;
    if (t == 1 || t == 2 && n > 1) { string_utf8<$n> x; }
    else if (t == 3) { if (n != 0) { uint16_be y; } }
    else { array<uint16_be, $n> x; }
    uint8_be end; }";

#[test]
fn branches() {
    let codec = codec(BRANCHES, "S");
    let head = |t: i128, n: i128| [("t", int(t)), ("n", int(n))];
    let with = |t, n, rest: &[(&str, Value)]| {
        let mut all = fields(head(t, n));
        all.extend(rest.iter().map(|(k, v)| (k.to_string(), v.clone())));
        all.push(("end".to_string(), int(0xee)));
        all
    };
    both_ways(&codec, with(1, 1, &[("x", text("a"))]), &[1, 1, b'a', 0xee]);
    both_ways(
        &codec,
        with(2, 2, &[("x", text("ab"))]),
        &[2, 2, b'a', b'b', 0xee],
    );
    both_ways(
        &codec,
        with(2, 1, &[("x", ints(&[5]))]),
        &[2, 1, 0, 5, 0xee],
    );
    both_ways(&codec, with(3, 0, &[]), &[3, 0, 0xee]);
    both_ways(&codec, with(3, 1, &[("y", int(5))]), &[3, 1, 0, 5, 0xee]);

    // The size decides the branch, and is computed from the data first.
    let bytes = codec.encode(&fields([("t", int(2)), ("x", text("ab"))]));
    assert_eq!(bytes.unwrap(), [2, 2, b'a', b'b', 0]);
    let inactive = fields([("t", int(3)), ("y", int(5))]);
    error(codec.encode(&inactive), "y", "condition does not apply");
    error(codec.encode(&fields([("z", int(5))])), "x", "missing");
    let unknown = fields([("t", int(3)), ("z", int(5))]);
    error(codec.encode(&unknown), "z", "no such field");
}

#[test]
fn conditions_compare_mathematical_values() {
    let source = "scheme S { int64_be a; uint64_be b; if (a < b) { uint8_be x = 1; } }";
    let codec = codec(source, "S");
    let value = fields([("a", int(-1)), ("b", int(i128::from(u64::MAX)))]);
    assert_eq!(codec.encode(&value).unwrap().len(), 17);
}

#[test]
fn single_values_in_conditions() {
    let source = "enum E : int8_be { NONE = 0, SOME = -1 } scheme H { bit1 flag; }
        scheme S { H h; E e; if (h.flag) { uint8_be x; } else if (e) { uint16_be x; }
                   if (h.flag && e) { uint8_be y; } }";
    let codec = codec(source, "S");
    let bytes = |h: u8, e: u8, rest: &[u8]| [&[h, e], rest].concat();
    for (input, names) in [
        (bytes(0, 0, &[]), vec!["h", "e"]),
        (bytes(0x80, 0, &[1]), vec!["h", "e", "x"]),
        (bytes(0, 0xff, &[0, 1]), vec!["h", "e", "x"]),
        (bytes(0x80, 0xff, &[1, 2]), vec!["h", "e", "x", "y"]),
    ] {
        let value = codec.decode(&input).unwrap();
        assert!(value.iter().map(|(name, _)| name).eq(names));
        assert_eq!(codec.encode(&value).unwrap(), input);
    }
}

#[test]
fn omitted_fields() {
    let codec = codec(
        "enum E : uint8_be { A = 3 } scheme P { uint8_be x; }
         scheme S { uint8_be a; int8_be b = -1; bit1 c = true; float32 d = 1; E e = E.A;
                    uint8_be n = 9; string_utf8<$n> s = \"hi\"; }
         scheme F { float32 f; } scheme G { E e; } scheme H { P p; }",
        "S",
    );
    let bytes = [0, 0xff, 0x80, 0x3f, 0x80, 0, 0, 3, 2, b'h', b'i'];
    assert_eq!(codec.encode(&[]).unwrap(), bytes);
    let program = Arc::new(Program::new(
        &parse_str("enum E : uint8_be { A = 3 } scheme P { uint8_be x; } scheme F { float32 f; } scheme G { E e; } scheme H { P p; }").unwrap(),
    ));
    for (scheme, field) in [("F", "f"), ("G", "e"), ("H", "p")] {
        let codec = Codec::new(program.clone(), scheme).unwrap();
        error(codec.encode(&[]), field, "missing");
    }
}

#[test]
fn wrong_types_and_ranges() {
    let codec = codec("scheme S { array<uint8_be, 2> x; float32 f; }", "S");
    let with = |x: Value, f: Value| fields([("x", x), ("f", f)]);
    let zero = || Value::Float(0.0);
    error(codec.encode(&with(int(1), zero())), "x", "expected a list");
    error(
        codec.encode(&with(ints(&[1]), zero())),
        "x",
        "has 1 elements, but needs 2",
    );
    error(
        codec.encode(&with(ints(&[1, 256]), zero())),
        "x[1]",
        "out of range",
    );
    let big = with(Value::Bytes(vec![1, 2]), Value::Float(1e300));
    error(codec.encode(&big), "f", "out of range");
    let infinite = with(ints(&[1, 2]), Value::Float(f64::INFINITY));
    assert_eq!(codec.encode(&infinite).unwrap(), [1, 2, 0x7f, 0x80, 0, 0]);
}

#[test]
fn paths_and_offsets() {
    let codec = codec(
        "scheme P { uint8_be n; string_utf8<$n> s; } scheme S { array<P, 2> ps; }",
        "S",
    );
    let e = codec.decode(&[1, b'a', 2, b'b']).unwrap_err();
    assert_eq!((e.path(), e.offset()), ("ps[1].s", Some(3)));
    let message = "ps[1].s: needs 2 bytes, but only 1 are left (at byte 3)";
    assert_eq!(e.to_string(), message);
}

#[test]
fn leftover_bytes() {
    let codec = codec("scheme S { uint8_be x; }", "S");
    error(codec.decode(&[1, 2, 3]), "", "2 bytes are left");
    let (value, size) = codec.decode_prefix(&[1, 2, 3]).unwrap();
    assert_eq!((value, size), (fields([("x", int(1))]), 1));
}

#[test]
fn large_counts_are_rejected_before_reading() {
    // The bytes of these bits do not fit 64 bits.
    let words = codec("scheme S { uint64_be n; array<bit64, $n> x; }", "S");
    for n in [1_u64 << 61, (1 << 61) + 1, u64::MAX] {
        let mut data = n.to_be_bytes().to_vec();
        error(words.decode(&data), "x", "only 0 are left");
        data.extend([0; 8]);
        error(words.decode(&data), "x", "only 8 are left");
        assert!(words.view(&data).is_err());
        assert!(words.decode_columns(&data, &["n"]).is_err());
    }
    let source = "scheme O { uint8_be t; } scheme E { if (1 == 2) { uint8_be x; } }
        scheme A { uint32_be n; array<O, $n> x; } scheme B { uint32_be n; array<E, $n> x; }
        scheme C { int8_be n; array<O, $n> x; }
        scheme F { uint64_be n; array<bit7, $n> x; }
        scheme D { uint32_be n; array<array<uint64_be, 18446744073709551615>, $n> x; }";
    let most = [0xff; 4];
    error(codec(source, "A").decode(&most), "x", "only 0 are left");
    error(codec(source, "B").decode(&most), "x", "limit of 65536");
    error(codec(source, "C").decode(&[0xff]), "x", "`n` is negative");
    error(
        codec(source, "F").decode(&[0xff; 9]),
        "x",
        "only 1 are left",
    );
    error(codec(source, "D").decode(&most), "x", "only 0 are left");
    assert!(codec(source, "B").decode(&[0, 1, 0, 0]).is_ok());
    let limits = Limits {
        max_empty_elements: 2,
        ..Limits::default()
    };
    let small = codec(source, "B").with_limits(limits);
    assert!(small.decode(&[0, 0, 0, 2]).is_ok());
    error(small.decode(&[0, 0, 0, 3]), "x", "limit of 2");
}

#[test]
fn an_else_makes_the_smallest_size_positive() {
    // Every element takes at least one byte, so the limit for empty elements does
    // not apply, also when the schemes contain each other.
    let source = "scheme E { if (1 == 2) { uint16_be x; } else { uint8_be y; } }
        scheme R { uint8_be t; if (t == 1) { R r; } else { E e; } }
        scheme S { uint32_be n; array<E, $n> x; } scheme T { uint32_be n; array<R, $n> x; }";
    let mut data = vec![0, 2, 0, 0];
    data.resize(4 + 0x20000, 0);
    assert!(codec(source, "S").decode(&data).is_ok());
    data.resize(4 + 0x40000, 0);
    assert!(codec(source, "T").decode(&data).is_ok());
}

#[test]
fn nesting_is_limited() {
    let codec = codec(
        "scheme S { uint8_be more; if (more == 1) { S next; } }",
        "S",
    );
    let nested = |levels: usize| {
        let mut bytes = vec![1; levels - 1];
        bytes.push(0);
        bytes
    };
    let deepest = codec.decode(&nested(64)).unwrap();
    assert_eq!(codec.encode(&deepest).unwrap(), nested(64));
    assert!(codec.decode(&nested(65)).is_err());

    let limits = Limits {
        max_depth: 65,
        ..Limits::default()
    };
    let deeper = codec.clone().with_limits(limits);
    let value = deeper.decode(&nested(65)).unwrap();
    assert!(codec.encode(&value).is_err());
    assert!(deeper.encode(&value).is_ok());

    // Too deep for the stack.
    let limits = Limits {
        max_depth: usize::MAX,
        ..Limits::default()
    };
    let unlimited = codec.with_limits(limits);
    let message = unlimited.decode(&nested(100_000)).unwrap_err().to_string();
    assert!(message.contains("too deeply for the stack"), "{message}");
}

#[test]
fn instances_can_be_encoded() {
    let schema = parse_str(
        "scheme P { uint8_be x; } scheme S { P p; uint8_be n; array<P, $n> ps; }
         S a = { p = { x = 1 }, ps = [{ x = 2 }, {}] };",
    )
    .unwrap();
    let codec = Codec::new(Arc::new(Program::new(&schema)), "S").unwrap();
    let bytes = codec.encode(&schema.instances["a"].values).unwrap();
    assert_eq!(bytes, [1, 2, 2, 0]);
}

const PARTS: &str = "
    enum E : uint8_be { A = 1 }
    scheme Size { bit2 flags; bit3 n; }
    scheme Head { Size size; uint8_be kind; }
    scheme Point { uint8_be x; E e; }
    scheme S {
        Head head;
        bit1 b; array<bit3, $head.size.n> bits; bit1 c;
        if (head.kind == 1) { string_utf8<$head.size.n> body; } else { Point body; }
        Point point;
        array<Point, $head.size.n> points;
        string_utf16_le<4> name;
    }";

fn parts() -> (Codec, [Vec<u8>; 2]) {
    let codec = codec(PARTS, "S");
    let bits = [0b1001_0101];
    let first = [&[0x50, 1][..], &bits, b"hi", &[3, 1, 4, 2, 5, 1], b"x\0y\0"].concat();
    let second = [&[0x00, 0, 0x40][..], &[6, 1, 7, 9], b"z\0\0\0"].concat();
    (codec, [first, second])
}

fn member() -> Value {
    Value::EnumMember(EnumMemberReference {
        enum_name: "E".to_string(),
        member: "A".to_string(),
    })
}

#[test]
fn views_read_single_fields() {
    let (codec, [first, second]) = parts();
    for data in [&first, &second] {
        let all = codec.decode(data).unwrap();
        let view = codec.view(data).unwrap();
        let names: Vec<_> = all.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(view.names(), names);
        for (name, value) in all {
            assert!(view.contains(&name));
            assert_eq!(view.get(&name).unwrap(), Some(value));
        }
    }

    let view = codec.view(first.clone()).unwrap();
    assert_eq!(view.get("head.size.n").unwrap(), Some(int(2)));
    assert_eq!(view.get("bits").unwrap(), Some(ints(&[1, 2])));
    assert_eq!(view.get("body").unwrap(), Some(text("hi")));
    assert_eq!(view.get("point.e").unwrap(), Some(member()));
    for missing in [
        "",
        "nope",
        "body.x",
        "point.nope",
        "points.x",
        "head.",
        ".head",
        "x",
    ] {
        assert_eq!(view.get(missing).unwrap(), None, "{missing}");
        assert!(!view.contains(missing));
    }
    let view = codec.view(&second).unwrap();
    assert_eq!(view.get("body.x").unwrap(), Some(int(6)));
}

#[test]
fn views_check_sizes_first_and_text_later() {
    let (codec, [mut data, _]) = parts();
    data.push(0);
    error(codec.view(&data), "", "1 bytes are left");
    data.pop();
    for end in 0..data.len() {
        let expected = codec.decode(&data[..end]).unwrap_err();
        assert_eq!(codec.view(&data[..end]).unwrap_err(), expected);
    }
    data[3] = 0xff;
    let view = codec.view(&data).unwrap();
    assert!(view.contains("body"));
    assert!(view.get("point").is_ok());
    assert_eq!(
        view.get("body").unwrap_err(),
        codec.decode(&data).unwrap_err()
    );
}

#[test]
fn many_values_and_columns() {
    let (codec, [first, second]) = parts();
    let stream = [&first[..], &second, &first].concat();
    let values = codec.decode_many(&stream).unwrap();
    let expected = [&first, &second, &first].map(|data| codec.decode(data).unwrap());
    assert_eq!(values, expected);

    let paths = [
        "body.x",
        "head.size.n",
        "head",
        "head.size",
        "body",
        "c",
        "head.size.n",
    ];
    let columns = codec.decode_columns(&stream, &paths).unwrap();
    assert_eq!(columns[0], [None, Some(int(6)), None]);
    for (path, column) in paths.iter().zip(&columns) {
        let views = [&first, &second, &first].map(|d| codec.view(d).unwrap().get(path).unwrap());
        assert_eq!(column[..], views, "{path}");
    }

    assert!(codec.decode_many(b"").unwrap().is_empty());
    assert_eq!(codec.decode_columns(b"", &["c"]).unwrap(), [[]]);
    let no_fields: [&str; 0] = [];
    assert!(codec
        .decode_columns(&stream, &no_fields)
        .unwrap()
        .is_empty());
    for unknown in ["", "nope", "points.x", "head.kind.x", "x"] {
        error(
            codec.decode_columns(b"", &[unknown]),
            unknown,
            "no such field",
        );
    }
}

#[test]
fn errors_in_many_values_have_an_index_and_an_offset() {
    let (codec, [first, _]) = parts();
    let mut stream = first.repeat(3);
    stream.pop();
    let many = codec.decode_many(&stream).unwrap_err();
    assert_eq!(
        (many.path(), many.offset()),
        ("[2].name", Some(first.len() * 3 - 4))
    );
    assert_eq!(codec.decode_columns(&stream, &["c"]).unwrap_err(), many);

    stream = first.repeat(2);
    stream[first.len() + 3] = 0xff;
    let many = codec.decode_many(&stream).unwrap_err();
    assert_eq!(
        (many.path(), many.offset()),
        ("[1].body", Some(first.len() + 3))
    );
    assert_eq!(codec.decode_columns(&stream, &["body"]).unwrap_err(), many);
    assert!(codec.decode_columns(&stream, &["c"]).is_ok());
}

#[test]
fn values_without_bytes_cannot_follow_each_other() {
    let codec = codec("scheme S { array<uint8_be, 0> a; }", "S");
    error(codec.decode_many(b"x"), "[0]", "takes no bytes");
    error(codec.decode_columns(b"x", &["a"]), "[0]", "takes no bytes");
}

#[test]
fn many_values_are_written_one_at_a_time() {
    // The offset counts from the start of each value.
    let source = "scheme S { uint8_be size; uint8_be o; string_utf8<$size> text;
                  bit3 b; at ($o) uint8_be end; }";
    let codec = codec(source, "S");
    let value = |word: &str| {
        let o = int(word.len() as i128 + 4);
        fields([
            ("text", text(word)),
            ("b", int(5)),
            ("o", o),
            ("end", int(9)),
        ])
    };
    let values = ["", "ab", "xyz"].map(value);
    let mut output = Vec::new();
    codec.encode_to(&mut output, &values).unwrap();
    let expected = b"\x00\x04\xa0\x00\x09\x02\x06ab\xa0\x00\x09\x03\x07xyz\xa0\x00\x09";
    assert_eq!(output, expected);
    assert_eq!(codec.decode_many(&output).unwrap().len(), 3);

    // Each value is written before the next one is taken from the iterator.
    let written = Cell::new(0);
    struct Count<'a>(&'a Cell<usize>);
    impl Write for Count<'_> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.set(self.0.get() + data.len());
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let values = (0..3).map(|i| {
        assert_eq!(written.get(), i * 5);
        value("")
    });
    codec.encode_to(Count(&written), values).unwrap();
    assert_eq!(written.get(), 15);

    codec.encode_to(&mut output, [[]; 0]).unwrap();
    assert_eq!(output, expected);
}

#[test]
fn errors_in_written_values_have_an_index() {
    let codec = codec("scheme S { uint8_be n; array<uint8_be, $n> a; }", "S");
    let good = fields([("a", Value::Bytes(vec![7]))]);
    let bad = fields([("a", ints(&[1, 256]))]);
    let mut output = Vec::new();
    let result = codec.encode_to(&mut output, [&good, &good, &bad, &good]);
    let Err(WriteError::Codec(problem)) = result else {
        panic!("{result:?}");
    };
    assert_eq!(problem.path(), "[2].a[1]");
    assert_eq!(output, [1, 7, 1, 7]);

    let mut full = [0; 3];
    let result = codec.encode_to(&mut full[..], [&good, &good]);
    assert!(matches!(result, Err(WriteError::Io(_))), "{result:?}");

    let empty = self::codec("scheme S { array<uint8_be, 0> a; }", "S");
    let value = fields([("a", Value::Bytes(vec![]))]);
    assert!(empty.encode(&value).unwrap().is_empty());
    let result = empty.encode_to(io::sink(), [&value]);
    let Err(WriteError::Codec(problem)) = result else {
        panic!("{result:?}");
    };
    error::<()>(Err(problem), "[0]", "takes no bytes");
}

#[test]
fn skipped_values_have_the_same_limits() {
    let source = "scheme A { uint8_be x; } scheme B { A a; } scheme E { array<uint8_be, 0> e; }
                  scheme S { uint8_be n; array<B, $n> bs; array<array<E, 3>, $n> es; }";
    let codec = codec(source, "S");
    let data = [2, 1, 1];
    assert!(codec.view(data).is_ok());
    let limits = [(2, 65536), (3, 2), (3, 3)].map(|(max_depth, max_empty_elements)| Limits {
        max_depth,
        max_empty_elements,
        ..Limits::default()
    });
    for (limits, valid) in limits.into_iter().zip([false, false, true]) {
        let codec = codec.clone().with_limits(limits);
        let decoded = codec.decode(&data);
        assert_eq!(decoded.is_ok(), valid);
        assert_eq!(codec.view(data).err(), decoded.err());
    }
}

/// One byte must not stand for millions of values, also when no single array is too long.
#[test]
fn values_without_bytes_are_limited_in_total() {
    // An empty scheme, an empty array and an empty string as elements, and schemes alone.
    let source = "scheme E { let x = 1; } scheme F { E a; E b; E c; E d; }
        scheme A { uint8_be n; array<array<E, 60000>, $n> x; }
        scheme B { uint8_be n; array<array<array<uint8_be, 0>, 60000>, $n> x; }
        scheme C { uint8_be n; uint8_be size; array<array<string_utf8<$size>, 60000>, $n> x; }
        scheme D { uint8_be n; array<array<F, 10000>, $n> x; }";
    for (scheme, rest) in [("A", 0), ("B", 0), ("C", 1), ("D", 0)] {
        let codec = codec(source, scheme);
        let data = |n| {
            vec![n; 1]
                .into_iter()
                .chain(vec![0; rest])
                .collect::<Vec<u8>>()
        };
        assert!(codec.decode(&data(1)).is_ok(), "{scheme}");
        let error = codec.decode(&data(255)).unwrap_err();
        assert!(error.message().contains("take no bytes"), "{error}");
        assert_eq!(codec.view(data(255)).err(), Some(error));
    }
    // More bytes allow more of them, so that long data with optional parts can be read.
    let source = "scheme E { let x = 1; } scheme S { uint8_be n; array<E, $n> x; E y; }";
    let many = codec(source, "S").with_limits(Limits {
        max_empty_elements: 10,
        ..Limits::default()
    });
    assert!(many.decode_many(&[7; 1000]).is_ok());
    let error = many.decode_many(&[9; 1000]).unwrap_err();
    assert!(
        error.message().contains("more than 8010 schemes"),
        "{error}"
    );
}

#[test]
fn long_bit_fields() {
    // The flags and the fragment offset of IPv4, and the first word of IPv6.
    let v4 = codec("scheme S { bit3 flags; bit13 offset; }", "S");
    both_ways(
        &v4,
        fields([("flags", int(2)), ("offset", int(0x1234))]),
        &[0x52, 0x34],
    );
    let v6 = codec("scheme S { bit4 v; bit8 class; bit20 flow; }", "S");
    let value = fields([("v", int(6)), ("class", int(0xab)), ("flow", int(0x12345))]);
    both_ways(&v6, value, &[0x6a, 0xb1, 0x23, 0x45]);
    // 64 bits that are spread over nine bytes.
    let wide = codec("scheme S { bit1 a; bit64 b; array<bit64, 1> c; }", "S");
    let max = i128::from(u64::MAX);
    let value = fields([("a", int(0)), ("b", int(max)), ("c", ints(&[max - 1]))]);
    let mut bytes = [0xff; 17];
    (bytes[0], bytes[16]) = (0x7f, 0);
    both_ways(&wide, value, &bytes);
    let raw = codec("scheme S { array<bit12, 2> pixels; }", "S");
    both_ways(
        &raw,
        fields([("pixels", ints(&[0xabc, 0x123]))]),
        &[0xab, 0xc1, 0x23],
    );
    error(
        v4.encode(&fields([("offset", int(0x2000))])),
        "offset",
        "out of range",
    );
}

#[test]
fn integers_with_24_bits() {
    let codec = codec("scheme S { uint24_be a; int24_le b; }", "S");
    let value = fields([("a", int(0x010203)), ("b", int(-2))]);
    both_ways(&codec, value, &[1, 2, 3, 0xfe, 0xff, 0xff]);
}

#[test]
fn variable_length_integers() {
    // The values and bytes are those of the specification, of DWARF 5 (7.6) and of the
    // Protocol Buffers documentation.
    let cases: [(&str, i128, &[u8]); 26] = [
        ("uint16_leb128", 1, &[1]),
        ("uint16_leb128", 64, &[0x40]),
        ("uint16_leb128", 300, &[0xac, 2]),
        ("int16_leb128", 1, &[1]),
        ("int16_leb128", -1, &[0x7f]),
        ("int16_leb128", 64, &[0xc0, 0]),
        ("int16_leb128", 300, &[0xac, 2]),
        ("int16_zigzag", 1, &[2]),
        ("int16_zigzag", -1, &[1]),
        ("int16_zigzag", 64, &[0x80, 1]),
        ("int16_zigzag", 300, &[0xd8, 4]),
        ("uint32_leb128", 12857, &[0xb9, 0x64]),
        ("int32_leb128", -127, &[0x81, 0x7f]),
        ("int32_leb128", -128, &[0x80, 0x7f]),
        ("int32_leb128", 129, &[0x81, 1]),
        ("int32_leb128", -129, &[0xff, 0x7e]),
        ("uint8_leb128", 255, &[0xff, 1]),
        ("int8_leb128", -128, &[0x80, 0x7f]),
        ("int24_zigzag", -0x80_0000, &[0xff, 0xff, 0xff, 7]),
        ("uint32_leb128", 0xffff_ffff, &[0xff, 0xff, 0xff, 0xff, 15]),
        ("int32_zigzag", 0x7fff_ffff, &[0xfe, 0xff, 0xff, 0xff, 15]),
        (
            "uint64_leb128",
            u64::MAX as i128,
            &[255, 255, 255, 255, 255, 255, 255, 255, 255, 1],
        ),
        (
            "int64_leb128",
            i64::MIN as i128,
            &[128, 128, 128, 128, 128, 128, 128, 128, 128, 0x7f],
        ),
        (
            "int64_leb128",
            i64::MAX as i128,
            &[255, 255, 255, 255, 255, 255, 255, 255, 255, 0],
        ),
        (
            "int64_zigzag",
            i64::MIN as i128,
            &[255, 255, 255, 255, 255, 255, 255, 255, 255, 1],
        ),
        ("uint64_leb128", 0, &[0]),
    ];
    for (ty, value, bytes) in cases {
        let codec = codec(&format!("scheme S {{ {ty} x; }}"), "S");
        both_ways(&codec, fields([("x", int(value))]), bytes);
        error(codec.decode(&bytes[..bytes.len() - 1]), "x", "data ends");
    }
}

#[test]
fn limits_of_variable_length_integers() {
    let read = |ty: &str, bytes: &[u8]| {
        let codec = codec(&format!("scheme S {{ {ty} x; }}"), "S");
        codec.decode(bytes).map(|mut fields| fields.remove(0).1)
    };
    // Longer than necessary, but not longer than the type allows.
    assert_eq!(
        read("uint32_leb128", &[0x81, 0x80, 0x80, 0x80, 0]),
        Ok(int(1))
    );
    assert_eq!(read("int16_leb128", &[0xff, 0xff, 0x7f]), Ok(int(-1)));
    let too_long = [0x81, 0x80, 0x80, 0x80, 0x80, 0];
    error(read("uint32_leb128", &too_long), "x", "more than 5 bytes");
    error(
        read("uint64_leb128", &[0x80; 30]),
        "x",
        "more than 10 bytes",
    );
    // The last byte has more bits than the type.
    error(
        read("uint8_leb128", &[0x80, 2]),
        "x",
        "256 is out of range (0 to 255)",
    );
    error(
        read("int8_leb128", &[0x80, 1]),
        "x",
        "128 is out of range (-128 to 127)",
    );
    error(read("int8_zigzag", &[0x80, 2]), "x", "128 is out of range");
    let error_64 = read(
        "uint64_leb128",
        &[255, 255, 255, 255, 255, 255, 255, 255, 255, 2],
    );
    error(error_64, "x", "out of range (0 to 18446744073709551615)");

    let small = codec("scheme S { uint8_leb128 x; }", "S");
    error(
        small.encode(&fields([("x", int(256))])),
        "x",
        "out of range",
    );
    error(small.encode(&fields([("x", int(-1))])), "x", "out of range");
}

#[test]
fn variable_length_integers_everywhere() {
    let codec = codec(
        "enum E : uint16_leb128 { A = 1, B = 300 }
         scheme S { const uint16_leb128 magic = 200; bit3 b; uint32_leb128 n; array<E, $n> es;
                    int32_zigzag size; if (n & 1) { sized<array<int64_leb128, ...>, $size> xs; }
                    uint8_leb128 d = 7; string_utf8<$d - 5> s; }",
        "S",
    );
    let bytes = [
        0xc8, 1, 0xa0, 3, 1, 0xac, 2, 5, 6, 0xff, 0, 0x7f, 7, b'h', b'i',
    ];
    let value = codec.decode(&bytes).unwrap();
    let member = |name: &str| {
        Value::EnumMember(EnumMemberReference {
            enum_name: "E".to_string(),
            member: name.to_string(),
        })
    };
    let expected = fields([
        ("magic", int(200)),
        ("b", int(5)),
        ("n", int(3)),
        ("es", Value::Array(vec![member("A"), member("B"), int(5)])),
        ("size", int(3)),
        ("xs", ints(&[127, -1])),
        ("d", int(7)),
        ("s", text("hi")),
    ]);
    both_ways(&codec, expected, &bytes);
    // Sizes and constants can be left out.
    let given = ["b", "es", "xs", "s"];
    let given: Vec<_> = value
        .into_iter()
        .filter(|(name, _)| given.contains(&name.as_str()))
        .collect();
    assert_eq!(codec.encode(&given).unwrap(), bytes);
    error(codec.decode(&[0xc9, 1]), "magic", "must be 200, but is 201");
    // The count is checked before the elements are read.
    let huge = [0xc8, 1, 0, 0xff, 0xff, 0xff, 0xff, 15, 1];
    error(
        codec.decode(&huge),
        "es",
        "need at least 4294967295 bytes, but only 1 are left",
    );
}

#[test]
fn calculated_sizes() {
    let udp = codec(
        "scheme S { uint16_be length; array<uint8_be, $length - 2> data; }",
        "S",
    );
    let data = Value::Bytes(vec![7, 8]);
    both_ways(
        &udp,
        fields([("length", int(4)), ("data", data.clone())]),
        &[0, 4, 7, 8],
    );
    assert_eq!(
        udp.encode(&fields([("data", data.clone())])).unwrap(),
        [0, 4, 7, 8]
    );
    error(
        udp.encode(&fields([("length", int(3)), ("data", data)])),
        "data",
        "has 2 elements, but `$length - 2` is 1",
    );
    error(
        udp.decode(&[0, 1]),
        "data",
        "the size `$length - 2` is negative (-1)",
    );
}

#[test]
fn several_values_are_computed_together() {
    // `total` comes first, but needs `words`.
    let ip = codec(
        "scheme S { uint8_be total; uint8_be words; array<uint8_be, ($words - 1) * 4> options;
                    array<uint8_be, $total - $words * 4> data; }",
        "S",
    );
    let value = |options: &[u8]| {
        fields([
            ("options", Value::Bytes(options.into())),
            ("data", Value::Bytes(vec![9])),
        ])
    };
    assert_eq!(ip.encode(&value(&[1; 4])).unwrap(), [9, 2, 1, 1, 1, 1, 9]);
    error(
        ip.encode(&value(&[1; 3])),
        "options",
        "has 3 elements, but `($words - 1) * 4` is 0",
    );
    // Of two missing values, the one with a default value takes it.
    let image = codec(
        "scheme S { uint8_be h; uint8_be w = 2; array<uint8_be, $w * $h> px; }",
        "S",
    );
    let px = fields([("px", Value::Bytes(vec![1; 6]))]);
    assert_eq!(image.encode(&px).unwrap()[..2], [3, 2]);
    // A division gives the value closest to 0, and `%` nothing.
    let half = codec(
        "scheme S { uint8_be n; array<uint8_be, $n / 2> x; array<uint8_be, 7 / $n> y; }",
        "S",
    );
    let value = fields([
        ("x", Value::Bytes(vec![1; 2])),
        ("y", Value::Bytes(vec![1])),
    ]);
    assert_eq!(half.encode(&value).unwrap(), [4, 1, 1, 1]);
    let rest = codec("scheme S { uint8_be n; array<uint8_be, $n % 2> x; }", "S");
    error(
        rest.encode(&fields([("x", Value::Bytes(vec![1]))])),
        "x",
        "is 0",
    );
    error(half.decode(&[0]), "y", "division by zero");
}

#[test]
fn bit_operators() {
    let source = "scheme S(p) { int8_be a; int8_be b; if ($C) { uint8_be yes; } }";
    let holds = |condition: &str, a: i8, b: i8| {
        let codec = codec(&source.replace("$C", condition), "S");
        let codec = codec.with_parameters(&[("p", i128::MAX)]).unwrap();
        let bytes = [a as u8, b as u8, 1];
        codec.decode_prefix(&bytes).map(|(_, size)| size == 3)
    };
    assert_eq!(holds("a & 0x80", 0x7f, 0), Ok(false));
    // A negative number has endless ones in front.
    assert_eq!(holds("a & 0xFF0 == 0xFF0", -1, 0), Ok(true));
    assert_eq!(holds("(a | b) == -1", -2, 1), Ok(true));
    assert_eq!(holds("(a ^ b) == -4", 1, -3), Ok(true));
    // `>>` rounds down, `/` rounds towards zero.
    assert_eq!(holds("a >> b == -3", -5, 1), Ok(true));
    assert_eq!(holds("a / 2 == -2", -5, 1), Ok(true));
    assert_eq!(holds("a >> 1000 == -1", -5, 1), Ok(true));
    assert_eq!(holds("a << b == -40", -5, 3), Ok(true));
    assert_eq!(holds("a << 1000 == 0", 0, 0), Ok(true));
    error(holds("a << b", 1, 127), "", "too large");
    error(holds("p << 1", 1, 0), "", "too large");
    for shift in ["a << b", "a >> b"] {
        error(holds(shift, 1, -1), "", "shift by a negative number");
    }
}

#[test]
fn sizes_with_bit_operators() {
    let encode = |size: &str, count: usize| {
        let source = format!("scheme S {{ uint16_be x; array<uint8_be, {size}> data; }}");
        let data = Value::Bytes(vec![7; count]);
        let codec = codec(&source, "S");
        let bytes = codec.encode(&fields([("data", data)]))?;
        assert!(codec.decode(&bytes).is_ok());
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    };
    assert_eq!(encode("$x << 2", 12), Ok(3));
    assert_eq!(encode("$x >> 2", 3), Ok(12));
    assert_eq!(encode("1 << $x", 8), Ok(3));
    assert_eq!(encode("3 * (2 << $x)", 48), Ok(3));
    assert_eq!(encode("100 >> $x", 12), Ok(3));
    assert_eq!(encode("100 >> $x", 0), Ok(7));
    error(encode("$x << 2", 13), "data", "has 13 elements, but");
    error(encode("1 << $x", 9), "data", "has 9 elements, but");
    // The other bits are not known.
    for size in ["$x & 3", "$x | 0", "$x ^ 0"] {
        error(encode(size, 2), "data", "has 2 elements, but");
    }

    let frame = codec(
        "scheme S { uint16_be x; array<uint8_be, $x & 0x0FFF> data; }",
        "S",
    );
    let value = |x| fields([("x", int(x)), ("data", Value::Bytes(vec![8, 9]))]);
    both_ways(&frame, value(0x5002), &[0x50, 2, 8, 9]);
    error(
        frame.encode(&value(0x5003)),
        "data",
        "has 2 elements, but `$x & 4095` is 3",
    );
}

#[test]
fn sizes_are_computed_through_divisions() {
    let encode = |size: &str, n: i128, count: usize| {
        let source = format!("scheme S {{ int8_be n; int8_be x; array<uint8_be, {size}> data; }}");
        let data = Value::Bytes(vec![7; count]);
        let result = codec(&source, "S").encode(&fields([("n", int(n)), ("data", data)]));
        result.map(|bytes| i8::from_be_bytes([bytes[1]]))
    };
    // Negative values.
    assert_eq!(encode("$n / $x", -10, 3), Ok(-3));
    assert_eq!(encode("$n / $x", -10, 0), Ok(11));
    assert_eq!(encode("$x / $n", -10, 3), Ok(-30));
    assert_eq!(encode("0 - $x * $n", 2, 6), Ok(-3));
    // 6, 7 and 8 divided by 3 are 2, but only 8 is a multiple of 4.
    assert_eq!(encode("$x * 4 / 3", 0, 2), Ok(2));
    assert_eq!(encode("$x * 4 / 3", 0, 5), Ok(4));
    assert_eq!(encode("100 / ($x * 7)", 0, 4), Ok(3));
    // No multiple of 4 divided by 3 is 3.
    error(encode("$x * 4 / 3", 0, 3), "data", "has 3 elements, but");
    error(encode("$n / $x", 7, 5), "data", "has 5 elements, but");
}

#[test]
fn sizes_in_a_branch_that_depends_on_a_size() {
    let source = "scheme S { uint8_be kind; uint8_be n;
                    if (kind == 1) { array<uint8_be, $n - 1> d; } else { array<uint8_be, $n * 2> d; }
                    if (n > 2) { uint8_be m; array<uint8_be, $m> e; } }";
    let codec = codec(source, "S");
    let value = |kind, d: &[u8]| {
        fields([
            ("kind", int(kind)),
            ("d", Value::Bytes(d.into())),
            ("e", Value::Bytes(vec![5])),
        ])
    };
    assert_eq!(
        codec.encode(&value(1, &[0, 0])).unwrap(),
        [1, 3, 0, 0, 1, 5]
    );
    assert_eq!(
        codec.encode(&value(2, &[0; 6])).unwrap(),
        [2, 3, 0, 0, 0, 0, 0, 0, 1, 5]
    );
}

/// Schemes with only such sizes are written in a faster way, unless the sizes depend on
/// the branch.
#[test]
fn plain_sizes_in_branches() {
    let sizes_differ = codec(
        "scheme S { uint8_be a; uint8_be n;
                    if (a) { string_utf8<$n> t; } else { string_utf8<3> t; } }",
        "S",
    );
    let value = |a| fields([("a", int(a)), ("t", text("hi"))]);
    assert_eq!(sizes_differ.encode(&value(1)).unwrap(), b"\x01\x02hi");
    assert_eq!(sizes_differ.encode(&value(0)).unwrap(), b"\x00\x00hi\0");

    let has_default = codec(
        "scheme S { uint8_be a; uint8_be n; if (a) { string_utf8<$n> t = \"abc\"; } }",
        "S",
    );
    let encode = |a| has_default.encode(&fields([("a", int(a))])).unwrap();
    assert_eq!(encode(1), b"\x01\x03abc");
    assert_eq!(encode(0), b"\x00\x00");

    let header = codec(
        "scheme H { uint8_be n; uint8_be m; }
         scheme S { H h; if (h.m > 1) { string_utf8<$h.n> t; } }",
        "S",
    );
    let value = |h| fields([("h", h), ("t", text("hi"))]);
    let given = header.encode(&value(scheme([("m", int(2))])));
    assert_eq!(given.unwrap(), b"\x02\x02hi");
    let wrong = header.encode(&value(scheme([("n", int(1)), ("m", int(2))])));
    error(wrong, "t", "has 2 bytes, but `h.n` is 1");
    let inactive = header.encode(&value(scheme([("m", int(1))])));
    error(inactive, "t", "must not be set");

    // The inner scheme has to know the value that the caller gives.
    let inner_looks_ahead = codec(
        "scheme H { uint8_be n; sized<I, $n + 1> i; } scheme I { string_utf8<2> t; }
         scheme S { H h; array<uint8_be, $h.n> d; }",
        "S",
    );
    let h = scheme([("i", scheme([("t", text("hi"))]))]);
    let value = fields([("h", h), ("d", Value::Bytes(vec![7]))]);
    assert_eq!(inner_looks_ahead.encode(&value).unwrap(), b"\x01hi\x07");
}

#[test]
fn columns_for_a_scheme_and_its_fields() {
    let codec = codec(
        "scheme H { bit3 a; bit5 n; } scheme S { H h; string_utf8<$h.n> t; }",
        "S",
    );
    let columns = codec.decode_columns(b"\x22hi\x01x", &["h.n", "t", "h", "h.n", "t"]);
    let columns = columns.unwrap();
    let header = |a, n| Some(scheme([("a", int(a)), ("n", int(n))]));
    assert_eq!(columns[0], [Some(int(2)), Some(int(1))]);
    assert_eq!(columns[1], [Some(text("hi")), Some(text("x"))]);
    assert_eq!(columns[2], [header(1, 2), header(0, 1)]);
    assert_eq!(columns[3], columns[0]);
    assert_eq!(columns[4], columns[1]);
}

#[test]
fn rest_of_the_data() {
    let codec = codec(
        "scheme P { uint8_be n; string_utf8<$n> s; } scheme S { array<P, ...> ps; }
         scheme T { uint8_be id; string_utf16_be<...> text; }
         scheme U { array<uint16_be, ...> xs; }",
        "S",
    );
    let p = |text_: &str| scheme([("n", int(text_.len() as i128)), ("s", text(text_))]);
    both_ways(
        &codec,
        fields([("ps", Value::Array(vec![p("ab"), p("")]))]),
        b"\x02ab\x00",
    );
    both_ways(&codec, fields([("ps", Value::Array(vec![]))]), b"");
    error(codec.decode(b"\x00\x02a"), "ps[1].s", "needs 2 bytes");
    let source = "scheme T { uint8_be id; string_utf16_be<...> text; } scheme U { array<uint16_be, ...> xs; }";
    both_ways(
        &self::codec(source, "T"),
        fields([("id", int(1)), ("text", text("a\0"))]),
        &[1, 0, b'a', 0, 0],
    );
    let u = self::codec(source, "U");
    both_ways(&u, fields([("xs", ints(&[1, 2]))]), &[0, 1, 0, 2]);
    error(u.decode(&[0, 1, 0]), "xs[1]", "needs 2 bytes");
    // Nothing would ever end this.
    let empty = self::codec(
        "scheme E { array<uint8_be, 0> e; } scheme S { array<E, ...> es; }",
        "S",
    );
    error(empty.decode(&[1]), "es[0]", "takes no bytes");
    assert!(empty.decode(&[]).is_ok());
}

#[test]
fn elements_until_a_condition() {
    let source = "scheme C { uint8_be type; uint8_be n; array<uint8_be, $n> d; }
                  scheme S { array<C, until (type == 0xFF && n == 0)> cs; uint8_be after; }";
    let codec = codec(source, "S");
    let c = |kind, d: &[u8]| {
        scheme([
            ("type", int(kind)),
            ("n", int(d.len() as i128)),
            ("d", Value::Bytes(d.into())),
        ])
    };
    let value = |cs| fields([("cs", Value::Array(cs)), ("after", int(9))]);
    both_ways(
        &codec,
        value(vec![c(1, &[7]), c(255, &[])]),
        &[1, 1, 7, 255, 0, 9],
    );
    error(
        codec.encode(&value(vec![c(255, &[]), c(255, &[])])),
        "cs[0]",
        "ends the array",
    );
    error(
        codec.encode(&value(vec![c(1, &[])])),
        "cs[0]",
        "is the last element, but not `(type == 255) && (n == 0)`",
    );
    error(codec.encode(&value(vec![])), "cs", "at least one");
    error(codec.decode(&[1, 0]), "cs[1].type", "needs 1 bytes");
    // Far more elements than schemes can be nested.
    let many = [[1, 0].repeat(100_000), vec![255, 0, 9]].concat();
    assert_eq!(codec.encode(&codec.decode(&many).unwrap()).unwrap(), many);
}

#[test]
fn zero_terminated_strings() {
    let codec = codec(
        "scheme S { string_utf8<until 0> a; string_utf16_le<until 0> b; uint8_be c; }",
        "S",
    );
    let value = |a| fields([("a", text(a)), ("b", text("\u{100}")), ("c", int(1))]);
    both_ways(&codec, value("hi"), &[b'h', b'i', 0, 0x00, 0x01, 0, 0, 1]);
    error(codec.encode(&value("h\0i")), "a", "contains a zero");
    error(codec.decode(b"hi"), "a", "is missing");
}

#[test]
fn regions() {
    let source =
        "scheme O { uint8_be kind; if (kind > 1) { uint8_be n; array<uint8_be, $n - 2> d; } }
                  scheme S { bit4 words; bit4 x; sized<array<O, ...>, $words * 4 - 1> options;
                             array<uint8_be, ...> data; }";
    let codec = codec(source, "S");
    let option = |d: &[u8]| {
        scheme([
            ("kind", int(2)),
            ("n", int(d.len() as i128 + 2)),
            ("d", Value::Bytes(d.into())),
        ])
    };
    let nop = || scheme([("kind", int(1))]);
    let options = Value::Array(vec![option(&[5, 6]), nop(), nop(), nop()]);
    let value = fields([
        ("words", int(2)),
        ("x", int(3)),
        ("options", options),
        ("data", Value::Bytes(vec![8])),
    ]);
    let bytes = [0x23, 2, 4, 5, 6, 1, 1, 1, 8];
    both_ways(&codec, value.clone(), &bytes);
    // The size is computed too.
    assert_eq!(codec.encode(&value[1..]).unwrap(), bytes);
    error(
        codec.decode(&[0x10, 2, 4, 5, 6]),
        "options[0].d",
        "2 elements need at least 2 bytes, but only 1 are left",
    );
    error(codec.decode(&[0x10, 1]), "options", "needs 3 bytes");
}

#[test]
fn regions_must_be_used_up() {
    let source = "scheme P { uint8_be a; } scheme S { uint8_be n; sized<P, $n> p; uint8_be z; }";
    let codec = codec(source, "S");
    let value = fields([("n", int(1)), ("p", scheme([("a", int(4))])), ("z", int(5))]);
    both_ways(&codec, value, &[1, 4, 5]);
    let e = codec.decode(&[2, 4, 0, 5]).unwrap_err();
    assert_eq!((e.path(), e.offset()), ("p", Some(2)));
    assert!(e.message().contains("1 bytes of the region are left"));
    assert_eq!(codec.view([1, 4, 5]).unwrap().get("p.a"), Ok(Some(int(4))));
}

#[test]
fn nested_regions_are_written_once() {
    // Writing a region again to find its size would double the work on every level.
    let source = "scheme S { uint8_be more; uint16_be n; if (more) { sized<S, $n> s; } }";
    let codec = codec(source, "S");
    let mut value = scheme([("more", int(0))]);
    for _ in 0..60 {
        value = scheme([("more", int(1)), ("s", value)]);
    }
    let Value::Scheme(value) = value else {
        unreachable!();
    };
    let bytes = codec.encode(&value).unwrap();
    assert_eq!((bytes.len(), &bytes[..3]), (61 * 3, &[1, 0, 180][..]));
    assert!(codec.decode(&bytes).is_ok());
}

#[test]
fn constants() {
    let source = "enum E : uint8_be { A = 3 }
                  scheme S { const uint32_be magic = 0x89504E47; const bit4 v = 4; bit4 x;
                             const E e = E.A; const string_utf8<4> tag = \"ab\"; }";
    let codec = codec(source, "S");
    let bytes = [0x89, 0x50, 0x4e, 0x47, 0x41, 3, b'a', b'b', 0, 0];
    assert_eq!(codec.encode(&fields([("x", int(1))])).unwrap(), bytes);
    let value = codec.decode(&bytes).unwrap();
    assert_eq!(codec.encode(&value).unwrap(), bytes);
    for (index, path) in [(0, "magic"), (4, "v"), (5, "e"), (6, "tag")] {
        let mut wrong = bytes;
        wrong[index] = 0x70;
        let e = codec.decode(&wrong).unwrap_err();
        assert_eq!((e.path(), e.offset()), (path, Some(index)), "{e}");
        assert_eq!(codec.view(wrong).unwrap_err(), e);
        assert_eq!(
            codec.decode_columns(&wrong, &["x"]).unwrap_err().offset(),
            Some(index)
        );
    }
    error(
        codec.encode(&fields([("magic", int(1))])),
        "magic",
        "must be 2303741511, not 1",
    );
    error(
        codec.encode(&fields([("tag", text("b"))])),
        "tag",
        "must be",
    );
}

const TIFF: &str = "
    scheme Entry { uint16_dyn tag; float32_dyn value; }
    scheme Directory { uint16_dyn count; array<Entry, $count> entries; uint16_dyn next;
                       if (next != 0) { at ($next) Directory directory; } }
    scheme S { uint16_be order;
               if (order == 0x4949) { endian = le; } else { endian = be; }
               uint16_dyn first; at ($first) Directory directory; }";

fn directory(tag: i128, next: i128) -> Vec<(String, Value)> {
    let entry = scheme([("tag", int(tag)), ("value", Value::Float(1.0))]);
    fields([
        ("count", int(1)),
        ("entries", Value::Array(vec![entry])),
        ("next", int(next)),
    ])
}

#[test]
fn byte_order_and_offsets() {
    let codec = codec(TIFF, "S");
    let mut first = directory(0x0102, 6);
    first.push(("directory".into(), Value::Scheme(directory(5, 0))));
    let value = |order| {
        fields([
            ("order", int(order)),
            ("first", int(16)),
            ("directory", Value::Scheme(first.clone())),
        ])
    };
    let little = [
        &[0x49, 0x49, 16, 0, 0, 0][..],
        &[1, 0, 5, 0, 0, 0, 0x80, 0x3f, 0, 0],
        &[1, 0, 2, 1, 0, 0, 0x80, 0x3f, 6, 0],
    ]
    .concat();
    let big = [
        &[0x4d, 0x4d, 0, 16, 0, 0][..],
        &[0, 1, 0, 5, 0x3f, 0x80, 0, 0, 0, 0],
        &[0, 1, 1, 2, 0x3f, 0x80, 0, 0, 0, 6],
    ]
    .concat();
    both_ways(&codec, value(0x4949), &little);
    both_ways(&codec, value(0x4d4d), &big);
    let view = codec.view(&little).unwrap();
    assert_eq!(view.get("directory.directory.count"), Ok(Some(int(1))));
    // Offsets count from the start of each value.
    let twice = [little.clone(), big].concat();
    let columns = codec.decode_columns(&twice, &["directory.next"]).unwrap();
    assert_eq!(columns, [[Some(int(6)), Some(int(6))]]);
    error(codec.decode(&little[..10]), "directory", "outside");
    // A circle ends at the depth limit.
    let mut circle = little;
    circle[14] = 16;
    assert!(codec.decode(&circle).is_err());
    let inner = self::codec(TIFF, "Directory");
    error(inner.decode(&[1, 0]), "count", "no `endian` statement");
    error(inner.encode(&directory(1, 0)), "count", "no `endian`");
}

#[test]
fn offsets_when_writing() {
    let source = "scheme S { uint8_be a; uint8_be b; at ($a) uint16_be x; at ($b) uint16_be y; uint8_be z; }";
    let codec = codec(source, "S");
    let value = |a, b, x, y| {
        fields([
            ("a", int(a)),
            ("b", int(b)),
            ("x", int(x)),
            ("y", int(y)),
            ("z", int(3)),
        ])
    };
    both_ways(&codec, value(5, 3, 0x0102, 0x0304), &[5, 3, 3, 3, 4, 1, 2]);
    // Gaps are zeros, and the same bytes may overlap.
    both_ways(
        &codec,
        value(5, 6, 0x0102, 0x0203),
        &[5, 6, 3, 0, 0, 1, 2, 3],
    );
    error(
        codec.encode(&value(5, 6, 0x0102, 0x0404)),
        "y",
        "overlaps other data at byte 6",
    );
    error(codec.encode(&value(2, 6, 0, 0)), "x", "at byte 2");
    error(codec.encode(&value(5, 3, 1, 2)[1..]), "x", "needs a value");
    // Ignored bytes do not survive, but the value does.
    let gap = [5, 6, 3, 9, 9, 1, 2, 3];
    assert_eq!(codec.decode(&gap).unwrap(), value(5, 6, 0x0102, 0x0203));
}

#[test]
fn offsets_count_from_the_region() {
    let source = "scheme P { uint8_be o; at ($o) uint8_be x; }
                  scheme S { uint8_be n; sized<P, $n> p; uint8_be z; }";
    let codec = codec(source, "S");
    let p = scheme([("o", int(2)), ("x", int(7))]);
    let value = fields([("n", int(3)), ("p", p), ("z", int(1))]);
    both_ways(&codec, value.clone(), &[3, 2, 0, 7, 1]);
    assert_eq!(codec.encode(&value[1..]).unwrap(), [3, 2, 0, 7, 1]);
    error(
        codec.decode(&[2, 3, 0, 7, 1]),
        "p.x",
        "outside of the 2 bytes",
    );
}

#[test]
fn data_at_offsets_cannot_extend_open_fields() {
    let source = "scheme S { uint8_be o; array<uint8_be, ...> r; at ($o) uint8_be x; }";
    let codec = codec(source, "S");
    let value = |o| {
        fields([
            ("o", int(o)),
            ("r", Value::Bytes(vec![4, 5])),
            ("x", int(5)),
        ])
    };
    both_ways(&codec, value(2), &[2, 4, 5]);
    error(codec.encode(&value(3)), "", "1 bytes at offsets follow");
}

#[test]
fn overlapping_data_is_limited() {
    let source = "scheme E { uint8_be o; at ($o) array<uint8_be, 200> x; }
                  scheme S { array<E, 100> es; array<uint8_be, 200> rest; }";
    let codec = codec(source, "S");
    let data = [1; 300];
    let message = "more than 8 times the size of the input";
    error(codec.decode(&data), "es[12].x", message);
    error(codec.view(data).map(|_| ()), "es[12].x", message);
    let codec = codec.with_limits(Limits {
        max_overlap: 67,
        ..Limits::default()
    });
    assert!(codec.decode(&data).is_ok());
    // Two paths on every level would be 2^64 paths without a limit.
    let tree = self::codec(
        "scheme S { uint8_be o; if (o == 0) { at (0) S a; at (0) S b; } }",
        "S",
    );
    assert!(tree.decode(&[0]).is_err());
}

#[test]
fn gaps_are_limited() {
    let limited = |source, max_gap_bytes| {
        codec(source, "S").with_limits(Limits {
            max_gap_bytes,
            ..Limits::default()
        })
    };
    let source = "scheme S { uint64_be o; at ($o) uint8_be x; }";
    let value = |o: i128| fields([("o", int(o)), ("x", int(1))]);
    let size = 16 << 20;
    let codec = codec(source, "S");
    let written = codec.encode(&value(8 + size)).unwrap();
    assert_eq!(written.len() as i128, 8 + size + 1);
    let message = "more than 16777216 bytes belong to no field";
    for o in [8 + size + 1, 1 << 32, (1 << 63) - 1] {
        error(codec.encode(&value(o)), "x", message);
    }
    assert!(limited(source, 0).encode(&value(8)).is_ok());
    error(
        limited(source, 0).encode(&value(9)),
        "x",
        "more than 0 bytes",
    );

    // All gaps count together, also those in regions, but not the bytes of fields.
    let source = "scheme P { uint8_be o; at ($o) array<uint8_be, 9> x; }
                  scheme S { array<P, 1> first; uint8_be n; sized<P, $n> a; sized<P, 13> b; }";
    let p = |o| Value::Scheme(fields([("o", int(o)), ("x", Value::Bytes(vec![7; 9]))]));
    let value = fields([
        ("first", Value::Array(vec![p(40)])),
        ("a", p(3)),
        ("b", p(4)),
    ]);
    // 2 and 3 bytes in the regions, and 40 - (1 + 1 + 12 + 13) at the end.
    assert!(limited(source, 18).encode(&value).is_ok());
    error(
        limited(source, 17).encode(&value),
        "x",
        "more than 17 bytes",
    );
}

#[test]
fn zero_bits_are_limited() {
    let message = "the 0 bits of the numbers take more than 16777216 bytes";
    let numbers = codec("scheme S { unary x; rice<0> y; }", "S");
    for x in [(8 + (16 << 20) + 1) * 8, 1 << 40, (1 << 63) - 1] {
        let value = |x, y| fields([("x", int(x)), ("y", int(y))]);
        error(numbers.encode(&value(x, 0)), "x", message);
        error(numbers.encode(&value(0, x)), "y", message);
    }

    // 8 bytes of each number do not count, and the others count together.
    let limited = |max_gap_bytes| {
        codec("scheme S { array<unary, 3> x; }", "S").with_limits(Limits {
            max_gap_bytes,
            ..Limits::default()
        })
    };
    let value = |x: i128| fields([("x", Value::Array(vec![int(x); 3]))]);
    assert_eq!(limited(0).encode(&value(63)).unwrap().len(), 24);
    assert!(limited(6).encode(&value(79)).is_ok());
    error(limited(5).encode(&value(79)), "x[2]", "more than 5 bytes");
}

#[test]
fn gaps_count_once() {
    // The variable in `p` is found out by writing `p` before its place.
    let source = "scheme B { uint8_be o; at ($o) uint8_be x; }
                  scheme P { sized<B, 5> b; uint8_be k; let v = k + 1; }
                  scheme S { P p; uint8_be total; array<uint8_be, $total - $p.v> d; }";
    let b = Value::Scheme(fields([("o", int(4)), ("x", int(1))]));
    let p = Value::Scheme(fields([("b", b), ("k", int(2))]));
    let value = fields([("p", p), ("d", Value::Bytes(vec![9]))]);
    let limited = |max_gap_bytes| {
        codec(source, "S").with_limits(Limits {
            max_gap_bytes,
            ..Limits::default()
        })
    };
    let written = limited(3).encode(&value).unwrap();
    assert_eq!(written, [4, 0, 0, 0, 1, 2, 4, 9]);
    error(limited(2).encode(&value), "p.b.x", "more than 2 bytes");
}

#[test]
fn parameters() {
    let source = "enum T : uint8_be { SIZE = 1, TEXT = 2 }
                  scheme Body(type, extra) { if (type == T.SIZE) { uint16_be w; }
                                             else { string_utf8<...> text; }
                                             }
                  scheme S { T type; uint8_be n; sized<Body($type, $type * -2), $n> body; }
                  scheme Image(w, h) { array<array<uint8_be, $w>, $h> px; }";
    let blocks = codec(source, "S");
    let member = |name: &str| {
        Value::EnumMember(EnumMemberReference {
            enum_name: "T".into(),
            member: name.into(),
        })
    };
    let value = |kind, n, body| fields([("type", member(kind)), ("n", int(n)), ("body", body)]);
    let first = value("SIZE", 2, scheme([("w", int(3))]));
    both_ways(&blocks, first.clone(), &[1, 2, 0, 3]);
    let second = value("TEXT", 1, scheme([("text", text("a"))]));
    both_ways(&blocks, second, &[2, 1, b'a']);
    assert_eq!(
        blocks
            .encode(&[first[0].clone(), first[2].clone()])
            .unwrap(),
        [1, 2, 0, 3]
    );
    let columns = blocks.decode_columns(&[1, 2, 0, 3, 2, 1, b'a'], &["body.w", "body.text"]);
    let expected = [[Some(int(3)), None], [None, Some(text("a"))]];
    assert_eq!(columns.unwrap(), expected);

    let image = codec(source, "Image");
    assert_eq!(image.missing_parameters(), ["w", "h"]);
    error(image.decode(&[1]), "", "the parameter `w` has no value");
    error(
        image.clone().with_parameters(&[("x", 1)]),
        "",
        "no parameter `x`",
    );
    let image = image.with_parameters(&[("w", 2), ("h", 2)]).unwrap();
    let px = vec![Value::Bytes(vec![1, 2]), Value::Bytes(vec![3, 4])];
    both_ways(&image, fields([("px", Value::Array(px))]), &[1, 2, 3, 4]);
    assert_eq!(image.decode_many(&[0; 8]).unwrap().len(), 2);
    assert!(image.view([1, 2, 3, 4]).is_ok());
}

fn partial_readers_agree(codec: &Codec, bytes: &[u8]) {
    let view = codec.view(bytes);
    match codec.decode(bytes) {
        Ok(value) => {
            let view = view.unwrap();
            assert!(view
                .names()
                .into_iter()
                .eq(value.iter().map(|(name, _)| name)));
            for (name, value) in value {
                assert_eq!(view.get(&name).unwrap(), Some(value));
            }
        }
        // A view does not check the text.
        Err(e) if e.message().contains("the text is not valid") => {}
        Err(e) => assert_eq!(view.unwrap_err(), e),
    }
    if let Ok(values) = codec.decode_many(bytes) {
        let names: Vec<_> = values.iter().flatten().map(|(name, _)| name).collect();
        let columns = codec.decode_columns(bytes, &names).unwrap();
        for (name, column) in names.iter().zip(columns) {
            let expected = values.iter().map(|fields| {
                let mut fields = fields.iter();
                fields
                    .find(|(n, _)| n == *name)
                    .map(|(_, value)| value.clone())
            });
            assert!(column.into_iter().eq(expected), "{name}");
        }
    }
}

fn random_numbers() -> impl FnMut() -> u64 {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state >> 16
    }
}

/// Like `random_input`, for schemas whose data can be cut off or have gaps.
#[test]
fn random_input_with_regions_and_offsets() {
    let sources = [
        "scheme O { bit2 k; bit9 v; if (k > 0) { uint8_be n; array<uint8_be, $n / 2> d; } }
         scheme B(k, n) { if (k % 2 == 1) { array<O, ...> os; } else { string_utf8<until 0> s; } }
         scheme S { uint8_be k; uint8_be n; sized<B($k, $n), $n + 1> b; array<O, until (k == 0)> u;
                    endian = le; uint16_dyn r; }",
        "scheme D { uint16_dyn n; if (n < 9) { at ($n + 1) D d; } else { uint8_be x; } }
         scheme S { uint8_be o; if (o > 2) { endian = be; } else { endian = le; }
                    at ($o) D d; const bit1 c = 0; bit10 f; at ($o + 3) array<uint8_be, ...> r; }",
        "scheme P { uint8_be o; at ($o) uint8_be n; array<uint8_be, $n> d; }
         scheme S { uint8_be n; sized<P, $n> p; uint8_be m; array<uint8_be, $m * $p.o> x; }",
    ];
    let mut random = random_numbers();
    for source in sources {
        let codec = codec(source, "S");
        let (mut read, mut written) = (0, 0);
        for _ in 0..30_000 {
            let bytes: Vec<_> = (0..random() % 24).map(|_| (random() % 5) as u8).collect();
            partial_readers_agree(&codec, &bytes);
            let Ok((value, size)) = codec.decode_prefix(&bytes) else {
                continue;
            };
            read += 1;
            partial_readers_agree(&codec, &bytes[..size]);
            // Only data that overlaps ignored bits cannot be written again.
            match codec.encode(&value) {
                Ok(bytes) => {
                    written += 1;
                    assert_eq!(codec.decode(&bytes).unwrap(), value);
                }
                Err(e) => assert!(e.message().contains("overlaps"), "{e} {value:?}"),
            }
        }
        assert!(written > 1000, "{written} of {read}");
    }
}

/// Whatever the input is, decoding ends without a panic, and what it returns can be
/// written again to the same value.
#[test]
fn random_input() {
    let sources = [
        BRANCHES,
        PARTS,
        "enum E : uint8_be { A = 1 } scheme P { bit3 a; bit2 b; string_utf8<$b> s; E e; }
         scheme S { uint8_be n; array<P, $n> ps; array<bit3, $n> bs; float32 f; string_utf16_le<4> u;
                    if (n < 3) { S next; } else { int16_le z; } }",
        "enum E : int8_zigzag { A = 1 }
         scheme S { uint8_leb128 n; array<int64_leb128, $n & 3> a; E e; array<E, $n >> 2> es;
                    if (n > 1) { S next; } string_utf8<1 << $n> s; }",
    ];
    let mut random = random_numbers();
    for source in sources {
        let codec = codec(source, "S");
        let mut read = 0;
        for _ in 0..20_000 {
            let bytes: Vec<_> = (0..random() % 40).map(|_| (random() % 5) as u8).collect();
            partial_readers_agree(&codec, &bytes);
            let Ok((value, size)) = codec.decode_prefix(&bytes) else {
                continue;
            };
            partial_readers_agree(&codec, &bytes[..size]);
            read += 1;
            let written = codec.encode(&value).unwrap();
            assert_eq!(written.len(), size);
            assert_eq!(codec.decode(&written).unwrap(), value);
            for end in 0..written.len() {
                assert!(codec.decode(&written[..end]).is_err());
            }
        }
        assert!(read > 1000, "only {read} inputs were valid");
    }
}

#[test]
fn arrays_of_numbers() {
    let source = "scheme A { uint8_be little; if (little) { endian = le; } else { endian = be; }
                  array<uint24_dyn, 2> a; array<int16_le, 2> b; array<float32_dyn, 1> c; }
                  scheme B { array<uint16_dyn, ...> a; }";
    let integers =
        |values: &[i128]| Value::Array(values.iter().map(|&value| Value::Integer(value)).collect());
    let value = |little, a: &[i128]| {
        vec![
            ("little".to_string(), Value::Integer(little)),
            ("a".to_string(), integers(a)),
            ("b".to_string(), integers(&[-2, 1])),
            ("c".to_string(), Value::Array(vec![Value::Float(1.0)])),
        ]
    };
    let a = codec(source, "A");
    let big = [0, 0, 0, 1, 2, 3, 4, 0xFE, 0xFF, 1, 0, 0x3F, 0x80, 0, 0];
    let little = [1, 1, 0, 0, 4, 3, 2, 0xFE, 0xFF, 1, 0, 0, 0, 0x80, 0x3F];
    assert_eq!(a.encode(&value(0, &[1, 0x020304])).unwrap(), big);
    assert_eq!(a.encode(&value(1, &[1, 0x020304])).unwrap(), little);
    let error = a.encode(&value(0, &[1, 1 << 24])).unwrap_err();
    assert_eq!(error.path(), "a[1]");
    let error = a.encode(&value(0, &[1])).unwrap_err();
    assert_eq!(error.message(), "has 1 elements, but needs 2");

    let b = codec(source, "B");
    let field = |values: &[i128]| vec![("a".to_string(), integers(values))];
    let error = b.encode(&field(&[1])).unwrap_err();
    assert_eq!(error.path(), "a[0]");
    assert!(error.message().contains("byte order"), "{error}");
    assert!(b.encode(&field(&[])).unwrap().is_empty());
}

#[test]
fn sizes_from_the_remaining_bytes() {
    let source =
        "scheme S { uint8_be kind; array<uint8_be, remaining() - 4> data; uint32_be crc; }";
    let codec = codec(source, "S");
    let value = fields([
        ("kind", int(1)),
        ("data", Value::Bytes(vec![2, 3])),
        ("crc", int(4)),
    ]);
    both_ways(&codec, value, &[1, 2, 3, 0, 0, 0, 4]);
    error(codec.decode(&[1, 2]), "data", "is negative (-3)");
    // The bytes at the end do not fit the size.
    let value = fields([
        ("kind", int(1)),
        ("data", Value::Bytes(vec![2, 3])),
        ("crc", int(4)),
    ]);
    let wrong = "scheme S { uint8_be kind; array<uint8_be, remaining() - 3> data; uint32_be crc; }";
    let wrong = self::codec(wrong, "S");
    error(
        wrong.encode(&value),
        "data",
        "has 2 elements, but `remaining() - 3` is 3",
    );
}

#[test]
fn conditions_with_the_remaining_bytes() {
    let source = "scheme S { uint8_be a; if (remaining() >= 2) { uint16_be b; } else if (remaining()) { uint8_be c; } }";
    let codec = codec(source, "S");
    both_ways(&codec, fields([("a", int(1))]), &[1]);
    both_ways(&codec, fields([("a", int(1)), ("c", int(2))]), &[1, 2]);
    both_ways(&codec, fields([("a", int(1)), ("b", int(2))]), &[1, 0, 2]);
    let both = fields([("a", int(1)), ("b", int(2)), ("c", int(2))]);
    error(codec.encode(&both), "c", "condition does not apply");
    // The names tell the branch apart, also when one has more of them.
    let source =
        "scheme S { if (remaining() >= 2) { uint8_be a; uint8_be b; } else { uint8_be a; } }";
    let codec = self::codec(source, "S");
    both_ways(&codec, fields([("a", int(1))]), &[1]);
    both_ways(&codec, fields([("a", int(1)), ("b", int(2))]), &[1, 2]);
    // Constants do not have to be given.
    let source =
        "scheme S { if (remaining()) { const uint8_be mark = 255; array<uint8_be, ...> rest; } }";
    let codec = self::codec(source, "S");
    let value = fields([("rest", Value::Bytes(vec![7]))]);
    assert_eq!(codec.encode(&value).unwrap(), [255, 7]);
    assert_eq!(codec.encode(&[]).unwrap(), []);
    // A branch that cannot be right for the size of the data.
    let source = "scheme S { if (remaining() == 3) { uint16_be a; } }";
    let codec = self::codec(source, "S");
    error(
        codec.encode(&fields([("a", int(1))])),
        "",
        "`remaining() == 3`, which does not apply",
    );
    // What is known decides before the names do.
    let source = "scheme S { uint8_be n; if (n && remaining()) { uint8_be a; } else { uint8_be a; uint8_be b = 9; } }";
    let codec = self::codec(source, "S");
    let value = |n| fields([("n", int(n)), ("a", int(1))]);
    assert_eq!(codec.encode(&value(0)).unwrap(), [0, 1, 9]);
    assert_eq!(codec.encode(&value(1)).unwrap(), [1, 1]);
}

#[test]
fn arrays_end_with_the_region() {
    // The options of CoAP: up to a mark, or the end of the data.
    let source = "scheme Option { bit4 delta; bit4 length; if (delta != 15) { array<uint8_be, $length> value; } }
        scheme S { if (remaining()) { array<Option, until (delta == 15 || remaining() == 0)> options; }
                   if (remaining()) { array<uint8_be, ...> payload; } }";
    let codec = codec(source, "S");
    let option = || {
        scheme([
            ("delta", int(1)),
            ("length", int(1)),
            ("value", Value::Bytes(vec![9])),
        ])
    };
    let mark = || scheme([("delta", int(15)), ("length", int(15))]);
    both_ways(&codec, fields([]), &[]);
    both_ways(
        &codec,
        fields([("options", Value::Array(vec![option()]))]),
        &[0x11, 9],
    );
    let payload = Value::Bytes(vec![1, 2]);
    let options = Value::Array(vec![option(), mark()]);
    both_ways(
        &codec,
        fields([("options", options), ("payload", payload.clone())]),
        &[0x11, 9, 0xff, 1, 2],
    );
    let options = Value::Array(vec![option()]);
    error(
        codec.encode(&fields([("options", options), ("payload", payload)])),
        "options[0]",
        "is the last element, but not",
    );
}

#[test]
fn offsets_from_the_end() {
    // RTP: the last byte is the size of the padding.
    let source = "scheme S { bit1 padded; bit7 kind;
        if (padded) { at (end() - 1) uint8_be padding; array<uint8_be, remaining() - $padding> body; array<uint8_be, $padding - 1> zeros; }
        else { array<uint8_be, ...> rest; } }";
    let codec = codec(source, "S");
    let value = fields([
        ("padded", int(1)),
        ("kind", int(2)),
        ("padding", int(3)),
        ("body", Value::Bytes(vec![7, 8])),
        ("zeros", Value::Bytes(vec![0, 0])),
    ]);
    both_ways(&codec, value, &[0x82, 7, 8, 0, 0, 3]);
    // Two fields at the end, and one with a place of its own.
    let source = "scheme S { uint8_be a; at (end() - 3) uint16_be b; at (end() - 1) uint8_be c; at (2) uint8_be d; }";
    let codec = self::codec(source, "S");
    let value = fields([("a", int(1)), ("b", int(2)), ("c", int(3)), ("d", int(4))]);
    both_ways(&codec, value, &[1, 0, 4, 0, 2, 3]);
    // A field that lies in what is there.
    let source = "scheme S { array<uint8_be, ...> all; at (end() - 1) uint8_be last; }";
    let codec = self::codec(source, "S");
    let value = |last| fields([("all", Value::Bytes(vec![1, 2])), ("last", int(last))]);
    both_ways(&codec, value(2), &[1, 2]);
    error(codec.encode(&value(3)), "last", "overlaps other data");
    let source = "scheme S { array<uint8_be, remaining()> all; at (end() - 1) uint8_be last; }";
    both_ways(&self::codec(source, "S"), value(2), &[1, 2]);
    // Nothing can follow `b`, so it cannot be 2 bytes before the end.
    let codec = self::codec("scheme S { at (end() - 2) uint8_be b; }", "S");
    error(
        codec.encode(&fields([("b", int(1))])),
        "",
        "the offsets need it to end at 2",
    );
    error(codec.decode(&[1]), "b", "the offset -1 is outside");
}

#[test]
fn the_end_is_that_of_the_region() {
    let source = "scheme Body { at (1) Inner inner; uint8_be x; }
        scheme Inner { uint8_be left; array<uint8_be, remaining()> data; }
        scheme S { uint8_be a; sized<Body, 4> body; uint8_be b; }";
    let codec = codec(source, "S");
    let inner = scheme([("left", int(6)), ("data", Value::Bytes(vec![7, 8]))]);
    let body = scheme([("inner", inner), ("x", int(5))]);
    let value = fields([("a", int(1)), ("body", body), ("b", int(2))]);
    both_ways(&codec, value, &[1, 5, 6, 7, 8, 2]);
    // A box whose size is 0 reaches to the end, and others compute it.
    let source = "scheme Body { uint8_be t; array<uint8_be, remaining()> data; }
        scheme Box { uint8_be size; if (size == 0) { sized<Body, remaining()> last; } else { sized<Body, $size - 1> body; } }
        scheme S { array<Box, ...> boxes; }";
    let codec = self::codec(source, "S");
    let body = || scheme([("t", int(1)), ("data", Value::Bytes(vec![2, 3]))]);
    let boxes = Value::Array(vec![
        scheme([("size", int(4)), ("body", body())]),
        scheme([("size", int(0)), ("last", body())]),
    ]);
    both_ways(
        &codec,
        fields([("boxes", boxes)]),
        &[4, 1, 2, 3, 0, 1, 2, 3],
    );
    let omitted = Value::Array(vec![scheme([("size", int(4)), ("body", body())])]);
    let bytes = codec.encode(&fields([("boxes", omitted)])).unwrap();
    assert_eq!(bytes, [4, 1, 2, 3]);
    let first = Value::Array(vec![
        scheme([("size", int(0)), ("last", body())]),
        scheme([("size", int(0)), ("last", body())]),
    ]);
    error(
        codec.encode(&fields([("boxes", first)])),
        "boxes[0].last",
        "has 3 bytes, but `remaining()` is 7",
    );
}

#[test]
fn elements_of_arrays() {
    // Every element has the size that another array gives.
    let source = "scheme Part(n) { array<uint8_be, $n> data; }
        scheme S { uint8_be n; array<uint8_be, $n> sizes; array<Part($sizes[index()]), $n> parts;
                   array<string_utf8<$sizes[index()]>, $n> names; array<array<uint8_be, $sizes[index()] * 2>, $n> rows;
                   if (sizes[n - 1] == 2) { uint8_be two; } }";
    let codec = codec(source, "S");
    let part = |bytes: &[u8]| scheme([("data", Value::Bytes(bytes.to_vec()))]);
    let value = || {
        fields([
            ("n", int(2)),
            ("sizes", Value::Bytes(vec![1, 2])),
            ("parts", Value::Array(vec![part(&[7]), part(&[8, 9])])),
            ("names", Value::Array(vec![text("a"), text("bc")])),
            (
                "rows",
                Value::Array(vec![Value::Bytes(vec![1; 2]), Value::Bytes(vec![2; 4])]),
            ),
            ("two", int(5)),
        ])
    };
    let bytes = b"\x02\x01\x02\x07\x08\x09abc\x01\x01\x02\x02\x02\x02\x05";
    both_ways(&codec, value(), bytes);
    // The count is still computed.
    assert_eq!(codec.encode(&value()[1..]).unwrap(), bytes);
    let mut wrong = value();
    wrong[2].1 = Value::Array(vec![part(&[7]), part(&[8])]);
    error(codec.encode(&wrong), "parts[1].data", "has 1 elements, but");
    let view = codec.view(bytes).unwrap();
    assert_eq!(view.get("two").unwrap(), Some(int(5)));
    assert_eq!(view.get("names").unwrap(), Some(value()[3].1.clone()));
    let columns = codec.decode_columns(&[&bytes[..], bytes].concat(), &["two", "parts"]);
    let columns = columns.unwrap();
    assert_eq!(columns[0], [Some(int(5)), Some(int(5))]);
    assert_eq!(columns[1][1], Some(value()[2].1.clone()));
}

#[test]
fn elements_of_every_type() {
    let source = "enum E : uint8_leb128 { A = 1, B = 200 }
        scheme Entry { uint8_be x; uint8_be size; array<uint8_be, $size> skipped; }
        scheme S { array<bit3, 3> bits; bit3 more; array<int16_le, 2> shorts; array<uint16_leb128, 2> varints; array<E, 2> enums;
                   sized<array<Entry, ...>, 5> region; array<Entry, until (x == 0)> entries; array<Entry, 2> fixed;
                   if (bits[1] == 6 && more == 5 && shorts[1] == -2 && varints[1] == 300 && enums[1] == E.B) { uint8_be all; }
                   array<uint8_be, $region[1].size> a; array<uint8_be, $entries[0].size + $fixed[1].size> b; }";
    let codec = codec(source, "S");
    let member = |name: &str| {
        Value::EnumMember(EnumMemberReference {
            enum_name: "E".to_string(),
            member: name.to_string(),
        })
    };
    let entry = |x, skipped: &[u8]| {
        scheme([
            ("x", int(x)),
            ("size", int(skipped.len() as i128)),
            ("skipped", Value::Bytes(skipped.to_vec())),
        ])
    };
    let value = fields([
        ("bits", ints(&[1, 6, 2])),
        ("more", int(5)),
        ("shorts", ints(&[1, -2])),
        ("varints", ints(&[1, 300])),
        ("enums", Value::Array(vec![member("A"), member("B")])),
        ("region", Value::Array(vec![entry(1, &[]), entry(2, &[9])])),
        ("entries", Value::Array(vec![entry(1, &[9]), entry(0, &[])])),
        (
            "fixed",
            Value::Array(vec![entry(0, &[]), entry(0, &[8, 8])]),
        ),
        ("all", int(1)),
        ("a", Value::Bytes(vec![4])),
        ("b", Value::Bytes(vec![1, 2, 3])),
    ]);
    let bytes = [
        &[0b0011_1001, 0b0101_0000][..],
        &[1, 0, 0xfe, 0xff],
        &[1, 0xac, 2],
        &[1, 0xc8, 1],
        &[1, 0, 2, 1, 9],
        &[1, 1, 9, 0, 0],
        &[0, 0, 0, 2, 8, 8],
        &[1, 4, 1, 2, 3],
    ]
    .concat();
    both_ways(&codec, value.clone(), &bytes);
    let view = codec.view(&bytes).unwrap();
    for (name, value) in value {
        assert_eq!(view.get(&name).unwrap(), Some(value), "{name}");
    }
}

#[test]
fn elements_through_other_schemes() {
    // The offsets of TrueType: an element lies between two values of a table.
    let source = "scheme Table { uint8_be n; array<uint8_be, $n + 1> offsets; }
        scheme Glyph(from, to) { at ($from) array<uint8_be, $to - $from> data; }
        scheme S { Table table; array<Glyph($table.offsets[index()], $table.offsets[index() + 1]), $table.n> glyphs; }";
    let codec = codec(source, "S");
    let glyph = |bytes: &[u8]| scheme([("data", Value::Bytes(bytes.to_vec()))]);
    let table = scheme([("n", int(2)), ("offsets", Value::Bytes(vec![4, 5, 7]))]);
    let glyphs = Value::Array(vec![glyph(&[1]), glyph(&[2, 3])]);
    let value = fields([("table", table), ("glyphs", glyphs)]);
    both_ways(&codec, value, &[2, 4, 5, 7, 1, 2, 3]);
    error(codec.decode(&[0, 4, 9]), "", "left after the value");
    // Lists of elements do not get mixed up with those of other elements.
    let source = "scheme Row { uint8_be n; array<uint8_be, $n> sizes; array<array<uint8_be, $sizes[index()]>, $n> parts; }
        scheme S { array<uint8_be, 2> first; array<Row, 2> rows; array<uint8_be, $first[1]> last; }";
    let codec = self::codec(source, "S");
    let row = |sizes: &[u8]| {
        let parts = sizes
            .iter()
            .map(|n| Value::Bytes(vec![*n; usize::from(*n)]));
        scheme([
            ("n", int(sizes.len() as i128)),
            ("sizes", Value::Bytes(sizes.to_vec())),
            ("parts", Value::Array(parts.collect())),
        ])
    };
    let value = fields([
        ("first", Value::Bytes(vec![0, 1])),
        ("rows", Value::Array(vec![row(&[1, 2]), row(&[3])])),
        ("last", Value::Bytes(vec![6])),
    ]);
    let bytes = [0, 1, 2, 1, 2, 1, 2, 2, 1, 3, 3, 3, 3, 6];
    both_ways(&codec, value, &bytes);
}

#[test]
fn elements_that_are_not_there() {
    let source =
        "scheme S { uint8_be n; array<uint8_be, 2> sizes; array<uint8_be, $sizes[$n]> data; }";
    let codec = codec(source, "S");
    error(codec.decode(&[2, 1, 1, 5]), "data", "outside of the array");
    let value = |n| {
        fields([
            ("n", int(n)),
            ("sizes", ints(&[1, 1])),
            ("data", ints(&[5])),
        ])
    };
    assert_eq!(codec.encode(&value(1)).unwrap(), [1, 1, 1, 5]);
    error(codec.encode(&value(2)), "data", "outside of the array");
    // The elements themselves are not computed.
    error(codec.encode(&value(1)[2..]), "sizes", "a value is missing");
    // A size that an element has computed can be used after the array.
    let source = "scheme E { uint8_be n; array<uint8_be, $n> data; } scheme S { array<E, 1> a; array<uint8_be, $a[0].n> b; }";
    let codec = self::codec(source, "S");
    let a = Value::Array(vec![scheme([("data", ints(&[3, 4]))])]);
    let value = fields([("a", a), ("b", ints(&[5, 6]))]);
    assert_eq!(codec.encode(&value).unwrap(), [2, 3, 4, 5, 6]);
}

#[test]
fn only_what_is_written_reaches_to_the_end() {
    let source = "scheme S { uint8_be a; at (2) uint8_be b; if (a) { array<uint8_be, ...> c; } }";
    let codec = codec(source, "S");
    both_ways(&codec, fields([("a", int(0)), ("b", int(7))]), &[0, 0, 7]);
    let value = fields([("a", int(1)), ("b", int(7)), ("c", ints(&[]))]);
    error(codec.encode(&value), "", "2 bytes at offsets follow");
}

/// The value without its calculated variables, also in nested schemes.
fn without(value: &[(String, Value)], variables: &[&str]) -> Fields {
    fn inner(value: &Value, variables: &[&str]) -> Value {
        match value {
            Value::Scheme(fields) => Value::Scheme(without(fields, variables)),
            Value::Array(items) => {
                Value::Array(items.iter().map(|item| inner(item, variables)).collect())
            }
            other => other.clone(),
        }
    }
    let fields = value.iter();
    let fields = fields.filter(|(name, _)| !variables.contains(&name.as_str()));
    fields
        .map(|(name, value)| (name.clone(), inner(value, variables)))
        .collect()
}

const WEB_SOCKET: &str = "scheme S { bit1 fin; bit3 rsv; bit4 opcode; bit1 mask; bit7 len;
    if (len == 126) { uint16_be len16; } if (len == 127) { uint64_be len64; }
    let length = len < 126 ? len : len == 126 ? len16 : len64;
    if (mask) { uint32_be key; } array<uint8_be, $length> payload; }";

#[test]
fn a_variable_takes_no_bytes() {
    let codec = codec(WEB_SOCKET, "S");
    let frame = |len: i128, extra: Option<(&str, i128)>, size: usize| {
        let mut value = fields([
            ("fin", int(1)),
            ("rsv", int(0)),
            ("opcode", int(2)),
            ("mask", int(0)),
            ("len", int(len)),
        ]);
        value.extend(extra.map(|(name, value)| (name.to_string(), int(value))));
        value.extend(fields([
            ("length", int(size as i128)),
            ("payload", Value::Bytes(vec![7; size])),
        ]));
        value
    };
    let data = |head: &[u8], size: usize| [head, &vec![7; size]].concat();
    let long = frame(126, Some(("len16", 300)), 300);
    for (value, bytes) in [
        (frame(3, None, 3), data(&[0x82, 3], 3)),
        (long.clone(), data(&[0x82, 126, 1, 44], 300)),
        (
            frame(127, Some(("len64", 2)), 2),
            data(&[0x82, 127, 0, 0, 0, 0, 0, 0, 0, 2], 2),
        ),
    ] {
        both_ways(&codec, value.clone(), &bytes);
        let value = without(&value, &["length"]);
        assert_eq!(codec.encode(&value).unwrap(), bytes);
        partial_readers_agree(&codec, &bytes);
    }

    // What is given has to be the result.
    let mut wrong = long.clone();
    wrong[6].1 = int(301);
    error(
        codec.encode(&wrong),
        "length",
        "is calculated as 300, but 301 is given",
    );
    wrong[6].1 = text("300");
    error(codec.encode(&wrong), "length", "expected an integer");
    // The other tests for missing parts are in `parts.rs`.
    let parts = without(&long, &["length", "len", "len16"]);
    assert_eq!(
        codec.encode(&parts).unwrap(),
        data(&[0x82, 126, 1, 44], 300)
    );
}

#[test]
fn variables_do_not_end_a_run_of_bits() {
    let source = "scheme S { bit3 a; let b = a * 2; bit5 c; let d = b + c; uint8_be e; }";
    let value = fields([
        ("a", int(5)),
        ("b", int(10)),
        ("c", int(3)),
        ("d", int(13)),
        ("e", int(9)),
    ]);
    both_ways(&codec(source, "S"), value, &[0b1010_0011, 9]);
}

#[test]
fn steps_of_a_calculation_are_hidden() {
    let source = "scheme H { uint8_be a; let _b = a + 1; let c = _b * 2; uint8_be _d; }
        scheme S { H h; array<uint8_be, $h._b> x; }";
    let codec = codec(source, "S");
    let h = scheme([("a", int(1)), ("c", int(4)), ("_d", int(9))]);
    let value = fields([("h", h), ("x", ints(&[5, 6]))]);
    let bytes = [1, 9, 5, 6];
    assert_eq!(codec.encode(&value).unwrap(), bytes);
    partial_readers_agree(&codec, &bytes);
    let decoded = codec.decode(&bytes).unwrap();
    assert_eq!(decoded[0], value[0]);

    let view = codec.view(&bytes).unwrap();
    assert_eq!(view.get("h.c").unwrap(), Some(int(4)));
    assert_eq!(view.get("h._b").unwrap(), None);
    assert_eq!(view.get("h._d").unwrap(), Some(int(9)));
    error(
        codec.decode_columns(&bytes, &["h._b"]),
        "h._b",
        "no such field",
    );
    let given = fields([("h", scheme([("a", int(1)), ("_b", int(2)), ("_d", int(9))]))]);
    error(codec.encode(&given), "h._b", "no such field");
}

#[test]
fn problems_with_variables() {
    // Only the side that is chosen matters.
    let source = "scheme S { uint8_be a; if (a) { uint8_be b; } let x = a ? 100 / b : 7; }";
    let codec = codec(source, "S");
    both_ways(&codec, fields([("a", int(0)), ("x", int(7))]), &[0]);
    both_ways(
        &codec,
        fields([("a", int(1)), ("b", int(9)), ("x", int(11))]),
        &[1, 9],
    );
    error(codec.decode(&[1, 0]), "x", "division by zero");
    let value = fields([("a", int(1)), ("b", int(0))]);
    error(codec.encode(&value), "x", "division by zero");

    let source = "scheme S { uint8_be a; if (a) { uint8_be b; } let x = b; }";
    let codec = self::codec(source, "S");
    assert_eq!(codec.decode(&[1, 0]).unwrap()[2].1, int(0));
    error(codec.decode(&[0]), "x", "a field that is not there");
    error(
        codec.encode(&fields([("a", int(0))])),
        "x",
        "a field that is not there",
    );

    // Every value of an integer field fits, and nothing else.
    let source = "scheme S { uint64_be a; int64_be b; uint8_be n; let x = a + n; let y = b - n; }";
    let codec = self::codec(source, "S");
    let bytes = |n| [&[0xff; 8][..], &[0x80, 0, 0, 0, 0, 0, 0, 0, n]].concat();
    let value = codec.decode(&bytes(0)).unwrap();
    assert_eq!(value[3].1, int(u64::MAX.into()));
    assert_eq!(value[4].1, int(i64::MIN.into()));
    assert_eq!(codec.encode(&value).unwrap(), bytes(0));
    error(codec.decode(&bytes(1)), "x", "out of range");
    let value = fields([("b", int(i64::MIN.into())), ("n", int(1))]);
    error(codec.encode(&value), "y", "out of range");
}

#[test]
fn branches_with_the_same_name() {
    let source = "enum E : uint8_be { A = 1 } scheme P { uint8_be n; }
        scheme S { uint8_be k;
            if (k == 0) { uint8_be v; uint8_be pad; } else if (k == 1) { E v; } else if (k == 2) { let v = k * 50; }
            else { if (k == 3) { uint16_be v; } }
            let x = v + 1;
            if (k == 1) { array<uint8_be, 2> list; P p; } else { P p; array<uint16_be, 2> list; }
            let y = list[1] + p.n;
            array<uint8_be, $y> data; }";
    let codec = codec(source, "S");
    for (bytes, x, y) in [
        (&[0, 7, 0, 1, 0, 5, 0, 2, 3, 3, 3][..], 8, 3),
        (&[1, 1, 9, 1, 1, 4, 4], 2, 2),
        (&[2, 0, 0, 0, 0, 1, 4], 101, 1),
        (&[3, 1, 0, 0, 0, 0, 0, 0], 257, 0),
    ] {
        let value = codec.decode(bytes).unwrap();
        let get = |name: &str| value.iter().find(|(n, _)| n == name).unwrap().1.clone();
        assert_eq!((get("x"), get("y")), (int(x), int(y)));
        assert_eq!(codec.encode(&value).unwrap(), bytes);
        assert_eq!(codec.encode(&without(&value, &["x", "y"])).unwrap(), bytes);
        partial_readers_agree(&codec, bytes);
    }
    error(codec.decode(&[4, 0, 0, 0, 0, 0]), "x", "not there");
}

/// Variables of an inner scheme are found out before the sizes that depend on them.
#[test]
fn variables_of_other_schemes_when_writing() {
    let number = "scheme N { bit2 size; bit6 high; if (size == 1) { uint8_be low; }
            let value = size == 0 ? high : (high << 8) + low; }";
    let n = |value: i128| {
        if value < 64 {
            scheme([("high", int(value))])
        } else {
            scheme([
                ("size", int(1)),
                ("high", int(value >> 8)),
                ("low", int(value & 255)),
            ])
        }
    };
    // The size `m` is computed, in the branch that the variable chooses.
    let source = format!(
        "{number} scheme S {{ N kind; if (kind.value == 300) {{ uint8_be m; sized<N, $m> a; }}
           else {{ uint16_be l; array<uint8_be, $l> b; }} N count; array<N, $count.value> ns; }}"
    );
    let codec = self::codec(&source, "S");
    let value = fields([
        ("kind", n(300)),
        ("a", n(5)),
        ("count", n(2)),
        ("ns", Value::Array(vec![n(1), n(64)])),
    ]);
    let bytes = [0x41, 44, 1, 5, 2, 1, 0x40, 64];
    assert_eq!(codec.encode(&value).unwrap(), bytes);
    let decoded = codec.decode(&bytes).unwrap();
    assert_eq!(codec.encode(&decoded).unwrap(), bytes);
    let value = fields([
        ("kind", n(5)),
        ("b", ints(&[7, 8])),
        ("count", n(0)),
        ("ns", ints(&[])),
    ]);
    assert_eq!(codec.encode(&value).unwrap(), [5, 0, 2, 7, 8, 0]);
    error(
        codec.encode(&fields([
            ("kind", n(5)),
            ("b", ints(&[])),
            ("count", n(1)),
            ("ns", ints(&[])),
        ])),
        "ns",
        "has 0 elements, but `count.value` is 1",
    );

    // Through elements of an array, and a size that is computed from a part of the sum.
    let source = format!(
        "{number} scheme S {{ uint8_be c; array<N, $c> sizes; array<array<uint8_be, $sizes[index()].value>, $c> parts;
           N head; uint8_be total; array<uint8_be, $total - $head.value> rest; }}"
    );
    let codec = self::codec(&source, "S");
    let value = fields([
        ("sizes", Value::Array(vec![n(1), n(2)])),
        ("parts", Value::Array(vec![ints(&[1]), ints(&[2, 3])])),
        ("head", n(4)),
        ("rest", ints(&[9])),
    ]);
    assert_eq!(codec.encode(&value).unwrap(), [2, 1, 2, 1, 2, 3, 4, 5, 9]);
    // A variable that depends on a size that is computed first.
    let source = "scheme H { uint8_be n; let twice = n * 2; }
        scheme S { H h; array<uint8_be, $h.n> a; if (h.twice == 4) { uint8_be m; array<uint8_be, $m> b; } }";
    let codec = self::codec(source, "S");
    let value = fields([
        ("h", scheme([])),
        ("a", ints(&[1, 1])),
        ("b", ints(&[3, 3, 3])),
    ]);
    assert_eq!(codec.encode(&value).unwrap(), [2, 1, 1, 3, 3, 3, 3]);
}

#[test]
fn variables_and_computed_sizes() {
    let source = "scheme S { uint8_be n; let half = n / 2; array<uint8_be, $n> a;
        if (half > 1) { uint8_be m; array<uint8_be, $m> b; } uint8_be k = 3; let j = k + n; array<uint8_be, $j> c; }";
    let codec = codec(source, "S");
    let value = fields([
        ("a", ints(&[0; 4])),
        ("b", ints(&[1])),
        ("c", ints(&[2; 7])),
    ]);
    let bytes = [4, 0, 0, 0, 0, 1, 1, 3, 2, 2, 2, 2, 2, 2, 2];
    assert_eq!(codec.encode(&value).unwrap(), bytes);
    // A wrong value is reported where it is given.
    let mut value = codec.decode(&bytes).unwrap();
    value[1].1 = int(1);
    error(codec.encode(&value), "half", "calculated as 2");
    // Offsets need values, also through a variable.
    let source = "scheme S { uint8_be o; let p = o + 1; at ($p) uint8_be x; }";
    let codec = self::codec(source, "S");
    both_ways(
        &codec,
        fields([("o", int(1)), ("p", int(2)), ("x", int(8))]),
        &[1, 0, 8],
    );
    error(codec.encode(&fields([("x", int(8))])), "x", "needs a value");
}

#[test]
fn choices_that_depend_on_the_end() {
    let source =
        "scheme S { uint8_be a; if (a ? remaining() > 2 : remaining() == 1) { uint8_be b; }
        array<uint8_be, ...> rest; }";
    let codec = codec(source, "S");
    for bytes in [&[0, 1][..], &[1, 2, 3, 4]] {
        let value = codec.decode(bytes).unwrap();
        assert!(value.iter().any(|(name, _)| name == "b"));
        assert_eq!(codec.encode(&value).unwrap(), bytes);
    }
    let value = fields([("a", int(1)), ("b", int(2)), ("rest", ints(&[]))]);
    error(codec.encode(&value), "", "which does not apply");
}

#[test]
fn numbers_in_text() {
    let source = "scheme H { string_utf8<8> octal; sized<string_utf16_le<4>, 4> hex; }
        scheme S { H h; const string_utf8<2> two = \"12\"; string_utf8<3> d = \"3\"; uint8_be k;
            if (k) { string_utf8<until 0> z; }
            let size = number(h.octal, 8); let x = number(h.hex, 16) + number(two) + number(two, 3);
            let y = k ? number(z) : number(d);
            array<uint8_be, $size> data; }";
    let codec = codec(source, "S");
    let value = fields([
        (
            "h",
            scheme([("octal", text("000002 ")), ("hex", text("fF"))]),
        ),
        ("k", int(1)),
        ("z", text("-77")),
        ("data", ints(&[1, 2])),
    ]);
    let bytes = b"000002 \0f\0F\x00123\0\0\x01-77\0\x01\x02";
    assert_eq!(codec.encode(&value).unwrap(), bytes);
    let decoded = codec.decode(bytes).unwrap();
    for (name, expected) in [("size", 2), ("x", 255 + 12 + 5), ("y", -77)] {
        assert!(
            decoded.contains(&(name.to_string(), int(expected))),
            "{name}"
        );
    }
    assert_eq!(codec.encode(&decoded).unwrap(), bytes);
    partial_readers_agree(&codec, bytes);

    // Text that is not a number is only a problem when the number is used.
    let source = "scheme S { uint8_be k; string_utf8<3> t; let n = k ? number(t) : 0; }";
    let codec = self::codec(source, "S");
    both_ways(
        &codec,
        fields([("k", int(0)), ("t", text("abc")), ("n", int(0))]),
        b"\0abc",
    );
    error(codec.decode(b"\x01abc"), "n", "the text is not a number");
    error(codec.view(b"\x01abc"), "n", "the text is not a number");
    let value = fields([("k", int(1)), ("t", text("abc"))]);
    error(codec.encode(&value), "n", "the text is not a number");
    assert_eq!(codec.decode(b"\x01\0\0\0").unwrap()[2].1, int(0));
    error(codec.decode(b"\0\xff12"), "t", "not valid UTF-8");
}

/// Each level finds out the variable of the next one before it writes it. That must not
/// double the work at every level.
#[test]
fn nested_variables_take_linear_time() {
    let source = "scheme S { uint8_be n; if (n) { S next; } let depth = n ? next.depth + 1 : 0;
        if (depth > 3) { uint8_be m; array<uint8_be, $m> data; } }";
    let codec = codec(source, "S");
    let mut value = fields([("n", int(0))]);
    for depth in 1..60 {
        value = fields([("n", int(1)), ("next", Value::Scheme(value))]);
        if depth > 3 {
            value.push(("data".to_string(), ints(&[5])));
        }
    }
    let bytes = codec.encode(&value).unwrap();
    assert_eq!(bytes.len(), 60 + 56 * 2);
    let decoded = codec.decode(&bytes).unwrap();
    assert!(decoded.contains(&("depth".to_string(), int(59))));
    assert_eq!(codec.encode(&decoded).unwrap(), bytes);
}

/// What is read can be written again, with and without the variables.
#[test]
fn random_input_with_variables() {
    let sources = [
        "scheme N { bit1 long; bit7 high; if (long) { uint8_be low; } let value = long ? high * 256 + low : high; }
         scheme S { N a; N b; let sum = a.value + b.value; if (sum < 3) { uint8_be c; } else if (sum < 5) { let c = sum; }
                    else { N c; } array<N, $b.value> ns; let _x = b.value ? ns[0].value : sum;
                    if (_x & 1) { uint8_be m; sized<array<uint8_be, ...>, $m> d; } }",
        "scheme P(n) { bit2 k; let j = k + n; bit6 l; string_utf8<2> t; let u = k == 1 ? number(t, 2) : 2;
                       array<uint8_be, $u> v; }
         scheme S { uint8_be n; array<P($n), $n> ps; let w = n > 1 ? ps[1].u - ps[0].j : 0;
                    if (w > 0) { uint8_be o; at ($w) uint8_be at_w; } let z = w > 0 ? o : n; array<uint8_be, $z> e; }",
    ];
    let variables = ["value", "sum", "j", "u", "w", "z"];
    let mut random = random_numbers();
    for source in sources {
        let codec = codec(source, "S");
        let (mut read, mut solved) = (0, 0);
        for _ in 0..30_000 {
            let bytes: Vec<_> = (0..random() % 24)
                .map(|_| [0, 1, 2, 3, 0x80, b'0', b'1', 0x40][(random() % 8) as usize])
                .collect();
            partial_readers_agree(&codec, &bytes);
            let Ok((value, size)) = codec.decode_prefix(&bytes) else {
                continue;
            };
            partial_readers_agree(&codec, &bytes[..size]);
            read += 1;
            let written = match codec.encode(&value) {
                Ok(written) => written,
                // Other data lies at the offset.
                Err(e) => {
                    assert!(e.message().contains("overlaps"), "{e} {value:?}");
                    continue;
                }
            };
            assert_eq!(codec.decode(&written).unwrap(), value);
            let value = without(&value, &variables);
            assert_eq!(codec.encode(&value).unwrap(), written, "{value:?}");
            // The variables tell these again, but not always the same.
            let value = codec.decode(&written).unwrap();
            let less = without(
                &value,
                [&["long", "low"], &["high", "low"], &["k", "l"]][read % 3],
            );
            if let Ok(shorter) = codec.encode(&less) {
                let again = codec.decode(&shorter).unwrap();
                let names = ["long", "high", "low", "k", "l"];
                assert_eq!(without(&again, &names), without(&value, &names), "{less:?}");
                solved += 1;
            }
        }
        assert!(read > 1000, "only {read} inputs were valid");
        assert!(solved > 1000, "only {solved} of {read} could be computed");
    }
}

#[test]
fn float16_numbers() {
    let codec = codec(
        "scheme S { float16 a; float16_le b; array<float16_be, 2> c; float16 d = 0.5; }",
        "S",
    );
    let value = fields([
        ("a", Value::Float(1.0)),
        ("b", Value::Float(-2.0)),
        (
            "c",
            Value::Array(vec![Value::Float(65504.0), Value::Float(2_f64.powi(-24))]),
        ),
        ("d", Value::Float(0.5)),
    ]);
    let bytes = [0x3C, 0, 0, 0xC0, 0x7B, 0xFF, 0, 1, 0x38, 0];
    both_ways(&codec, value.clone(), &bytes);
    assert_eq!(codec.encode(&value[..3]).unwrap(), bytes);
    let mut large = value;
    large[0].1 = Value::Float(65520.0);
    error(codec.encode(&large), "a", "out of range for a 16-bit float");
    large[0].1 = Value::Float(0.1);
    assert_eq!(codec.encode(&large).unwrap()[..2], [0x2E, 0x66]);
}

#[test]
fn integers_with_the_highest_bits_first() {
    let read = |ty: &str, bytes: &[u8]| {
        let codec = codec(&format!("scheme S {{ {ty} x; }}"), "S");
        codec.decode(bytes).map(|fields| fields[0].1.clone())
    };
    let both = |ty: &str, value: i128, bytes: &[u8]| {
        let codec = codec(&format!("scheme S {{ {ty} x; }}"), "S");
        both_ways(&codec, fields([("x", int(value))]), bytes);
    };
    // The examples in the specification of MIDI files.
    both("uint32_vlq", 0, &[0]);
    both("uint32_vlq", 0x7F, &[0x7F]);
    both("uint32_vlq", 0x80, &[0x81, 0]);
    both("uint32_vlq", 0x3FFF, &[0xFF, 0x7F]);
    both("uint32_vlq", 0x1F_FFFF, &[0xFF, 0xFF, 0x7F]);
    both("uint32_vlq", 0x0FFF_FFFF, &[0xFF, 0xFF, 0xFF, 0x7F]);
    let max = [0x81, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F];
    both("uint64_vlq", u64::MAX.into(), &max);
    assert_eq!(read("uint8_vlq", &[0x80, 5]), Ok(int(5)));
    error(read("uint8_vlq", &[0x82, 0]), "x", "256 is out of range");
    error(
        read("uint8_vlq", &[0x80, 0x80, 0]),
        "x",
        "more than 2 bytes",
    );
    error(read("uint16_vlq", &[0x80, 0x80]), "x", "the data ends");

    for ty in ["uint64_sqlite", "int64_sqlite"] {
        both(ty, 300, &[0x82, 0x2C]);
        both(
            ty,
            (1 << 56) - 1,
            &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F],
        );
        let ninth = [0x80, 0xC0, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01];
        both(ty, (1 << 56) + 1, &ninth);
        error(read(ty, &[0xFF; 8]), "x", "the data ends");
    }
    both("uint64_sqlite", u64::MAX.into(), &[0xFF; 9]);
    both("int64_sqlite", -1, &[0xFF; 9]);
    let min = [0xC0, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0];
    both("int64_sqlite", i64::MIN.into(), &min);
}

#[test]
fn bit_types_with_a_size() {
    let source = "scheme S { bit4 n; sbit<$n> a; sbit<4> b; unary c; rice<2> d; rice<$n - 3> e;
                             bit<$n> f; uint8_be g; }";
    let codec = codec(source, "S");
    let value = fields([
        ("n", int(3)),
        ("a", int(-3)),
        ("b", int(3)),
        ("c", int(3)),
        ("d", int(-3)),
        ("e", int(3)),
        ("f", int(5)),
        ("g", int(0xAB)),
    ]);
    // n 0011, a 101, b 0011, c 0001, d 01 01, e 0000001, f 101
    let bytes = [0b0011_1010, 0b0110_0010, 0b1010_0000, 0b0110_1000, 0xAB];
    both_ways(&codec, value.clone(), &bytes);
    partial_readers_agree(&codec, &bytes);

    let change = |index: usize, number: i128| {
        let mut value = value.clone();
        value[index].1 = int(number);
        codec.encode(&value)
    };
    error(change(1, 4), "a", "out of range (-4 to 3)");
    error(change(1, -5), "a", "out of range (-4 to 3)");
    error(change(6, 8), "f", "out of range (0 to 7)");
    error(change(3, -1), "c", "out of range");
    error(change(0, 2), "a", "out of range (-2 to 1)");
    error(
        codec.decode(&[0b0011_1010, 0b0110_0000]),
        "c",
        "the data ends",
    );
    error(codec.decode(&[0b0011_1010]), "b", "bytes");
}

/// The table in 4.1.6 of the specification.
#[test]
fn bit_types_in_the_specification() {
    for (ty, value, bits) in [
        ("sbit<4>", 0, "0000"),
        ("sbit<4>", 3, "0011"),
        ("sbit<4>", -3, "1101"),
        ("unary", 0, "1"),
        ("unary", 3, "0001"),
        ("rice<0>", 0, "1"),
        ("rice<0>", 3, "0000001"),
        ("rice<0>", -3, "000001"),
        ("rice<2>", 0, "100"),
        ("rice<2>", 3, "0110"),
        ("rice<2>", -3, "0101"),
    ] {
        let codec = codec(&format!("scheme S {{ {ty} x; }}"), "S");
        let byte = u8::from_str_radix(bits, 2).unwrap() << (8 - bits.len());
        both_ways(&codec, fields([("x", int(value))]), &[byte]);
    }
}

#[test]
fn bit_types_without_bits() {
    let codec = codec(
        "scheme S { bit4 n; array<sbit<$n>, 3> a; bit<$n> b; bit4 c; }",
        "S",
    );
    let value = fields([
        ("n", int(0)),
        ("a", ints(&[0, 0, 0])),
        ("b", int(0)),
        ("c", int(9)),
    ]);
    both_ways(&codec, value.clone(), &[9]);
    let mut wrong = value;
    wrong[2].1 = int(1);
    error(codec.encode(&wrong), "b", "out of range (0 to 0)");

    let codec = self::codec("scheme S { uint16_be n; array<bit<$n>, $n> a; }", "S");
    error(codec.decode(&[0, 65, 1]), "a", "65 elements need at least");
    let long = [&[0, 65][..], &[0; 600]].concat();
    error(codec.decode(&long), "a[0]", "65 bits is more than 64");
}

#[test]
fn the_largest_bit_numbers() {
    let codec = codec(
        "scheme S { uint8_be n; array<bit<$n>, 2> a; array<sbit<$n>, 1> b; array<rice<63>, 2> c; }",
        "S",
    );
    let value = fields([
        ("n", int(64)),
        ("a", ints(&[5, u64::MAX.into()])),
        ("b", ints(&[i64::MIN.into()])),
        ("c", ints(&[i64::MIN.into(), i64::MAX.into()])),
    ]);
    let bytes = codec.encode(&value).unwrap();
    assert_eq!(codec.decode(&bytes).unwrap(), value);

    let codec = self::codec("scheme S { rice<63> x; }", "S");
    // 2 before the 1: twice 2^63.
    let bytes = [0b0010_0000, 0, 0, 0, 0, 0, 0, 0, 0];
    error(codec.decode(&bytes), "x", "does not fit 64 bits");
}

#[test]
fn long_unary_numbers() {
    let codec = codec("scheme S { bit3 a; unary b; bit5 c; }", "S");
    for b in 0..40 {
        let value = fields([("a", int(7)), ("b", int(b)), ("c", int(21))]);
        let bits = format!("111{}1{:05b}", "0".repeat(b as usize), 21);
        let bits = format!("{bits:0<width$}", width = bits.len().div_ceil(8) * 8);
        let bytes: Vec<u8> = bits
            .as_bytes()
            .chunks(8)
            .map(|byte| u8::from_str_radix(std::str::from_utf8(byte).unwrap(), 2).unwrap())
            .collect();
        both_ways(&codec, value, &bytes);
    }
}

#[test]
fn packed_schemes_continue_a_run() {
    let source = "scheme S { bit3 a; P b; array<P, 2> c; bit2 d; uint8_be e; }
        packed scheme P { bit1 more; if (more) { bit2 x; } else { bit1 y; } let z = more + 1; }";
    let codec = codec(source, "S");
    let p = |more, name, value| {
        scheme([
            ("more", int(more)),
            (name, int(value)),
            ("z", int(more + 1)),
        ])
    };
    let value = fields([
        ("a", int(0b101)),
        ("b", p(1, "x", 0b01)),
        ("c", Value::Array(vec![p(0, "y", 1), p(1, "x", 0b11)])),
        ("d", int(0b10)),
        ("e", int(7)),
    ]);
    // 101 1 01 0 1 | 1 11 10 000
    let bytes = [0b1011_0101, 0b1111_0000, 7];
    both_ways(&codec, value, &bytes);
    partial_readers_agree(&codec, &bytes);
    assert_eq!(
        codec.view(bytes).unwrap().get("b.x").unwrap(),
        Some(int(0b01))
    );
    error(
        codec.decode(&[0b1011_0101]),
        "c",
        "2 elements need at least 4 bits",
    );

    // On its own, and in a region, it starts and ends at a full byte.
    let codec = self::codec(source, "P");
    both_ways(
        &codec,
        fields([("more", int(0)), ("y", int(1)), ("z", int(1))]),
        &[0b0100_0000],
    );
    assert_eq!(codec.decode_many(&[0b0100_0000; 3]).unwrap().len(), 3);
}

#[test]
fn what_ends_a_run_in_a_packed_scheme() {
    let source = "scheme S { bit3 a; P b; bit1 c; }
        packed scheme P { bit1 d; uint8_be e; bit2 f; if (f == 1) { uint8_be g; } bit2 h;
                          endian = le; bit1 i; sized<Q, 1> j; bit1 k; at (0) Q l; bit1 m; }
        packed scheme Q { bit1 x; }";
    let codec = codec(source, "S");
    let q = || scheme([("x", int(1))]);
    let value = fields([
        ("a", int(0b110)),
        (
            "b",
            scheme([
                ("d", int(1)),
                ("e", int(0xEE)),
                ("f", int(1)),
                ("g", int(0x77)),
                ("h", int(0b10)),
                ("i", int(1)),
                ("j", q()),
                ("k", int(1)),
                ("l", q()),
                ("m", int(1)),
            ]),
        ),
        ("c", int(1)),
    ]);
    let bytes = [
        0b1101_0000,
        0xEE,
        0b0100_0000,
        0x77,
        0b1000_0000,
        0b1000_0000,
        0b1000_0000,
        0b1000_0000,
        0b1100_0000,
    ];
    // `l` is written as a byte of its own, which has to be the same as the first one.
    let read = codec.decode(&bytes).unwrap();
    assert_eq!(read, value);
    error(codec.encode(&value), "l", "overlaps other data");
    // Without a conditional block, the run goes on after it.
    let codec = self::codec(
        "scheme S { bit1 a; P b; } packed scheme P { bit1 f; if (f) { uint8_be g; } bit2 h; }",
        "S",
    );
    let value = fields([
        ("a", int(1)),
        ("b", scheme([("f", int(0)), ("h", int(0b11))])),
    ]);
    both_ways(&codec, value, &[0b1011_0000]);
}

#[test]
fn packed_schemes_have_a_size_in_bits() {
    let source = "scheme S { uint16_be n; array<P, $n> a; } packed scheme P { bit2 x; bit1 y; }
                  scheme T { uint16_be n; array<Q, $n> a; } packed scheme Q { bit1 x; if (x) { unary y; } }
                  scheme U { array<Q, until (x == 0)> a; }";
    let codec = codec(source, "S");
    error(
        codec.decode(&[0, 3, 0]),
        "a",
        "3 elements need at least 9 bits",
    );
    assert!(codec.decode(&[0, 2, 0]).is_ok());
    // More than the limit for elements that can be empty.
    let bytes = [&[0xFF, 0xFF][..], &vec![0; 65535 * 3_usize.div_ceil(8)]].concat();
    assert!(codec.decode_prefix(&bytes).is_ok());
    let codec = self::codec(source, "T");
    error(
        codec.decode(&[0, 9, 0]),
        "a",
        "9 elements need at least 9 bits",
    );
    let codec = self::codec(source, "U");
    let q = |y| scheme([("x", int(1)), ("y", int(y))]);
    let value = fields([("a", Value::Array(vec![q(0), q(2), scheme([("x", int(0))])]))]);
    both_ways(&codec, value, &[0b1110_0100]);
}

/// Values of bit types in sizes and in arrays that expressions refer to.
#[test]
fn bit_numbers_in_expressions() {
    let codec = codec(
        "scheme S { unary n; array<rice<1>, $n> a; array<sbit<$a[index()]>, count($a)> b;
                    let sum = a[0] + b[1]; }",
        "S",
    );
    let value = fields([
        ("n", int(2)),
        ("a", ints(&[3, 2])),
        ("b", ints(&[-4, 1])),
        ("sum", int(4)),
    ]);
    // 001, 0001 0, 001 0, 100, 01
    both_ways(
        &codec,
        value.clone(),
        &[0b0010_0010, 0b0010_1000, 0b1000_0000],
    );
    let computed = codec.encode(&value[1..]).unwrap();
    assert_eq!(computed, [0b0010_0010, 0b0010_1000, 0b1000_0000]);
}

#[test]
fn numbers_of_elements() {
    let source =
        "scheme S { uint8_be n; sized<Inner, $n> inner; array<uint8_be, count($inner.a)> b;
                             if (count(b) > 1) { uint8_be c; } let d = count(inner.a) * 10; }
                  scheme Inner { array<Item, ...> a; }
                  scheme Item { uint8_be n; array<uint8_be, $n> x; }";
    let codec = codec(source, "S");
    let item = |x: &[u8]| scheme([("n", int(x.len() as i128)), ("x", Value::Bytes(x.to_vec()))]);
    let items = Value::Array(vec![item(&[5]), item(&[]), item(&[6, 7])]);
    let value = fields([
        ("n", int(6)),
        ("inner", scheme([("a", items)])),
        ("b", Value::Bytes(vec![1, 2, 3])),
        ("c", int(9)),
        ("d", int(30)),
    ]);
    let bytes = [6, 1, 5, 0, 2, 6, 7, 1, 2, 3, 9];
    both_ways(&codec, value.clone(), &bytes);
    partial_readers_agree(&codec, &bytes);
    assert_eq!(codec.encode(&value[1..4]).unwrap(), bytes);
    let mut wrong = value;
    wrong[2].1 = Value::Bytes(vec![1, 2]);
    error(codec.encode(&wrong), "b", "`count($inner.a)` is 3");
    // An array of every other kind.
    for (ty, bytes, count) in [
        ("array<uint8_be, 3>", &[0; 3][..], 3),
        ("array<uint16_be, ...>", &[0; 4], 2),
        ("array<bit3, 4>", &[0; 2], 4),
        ("array<unary, 9>", &[0xFF, 0x80], 9),
        ("array<string_utf8<until 0>, 2>", &[0; 2], 2),
        ("array<array<uint8_be, 4>, 2>", &[0; 8], 2),
        ("array<Item, until (n == 0)>", &[1, 1, 0], 2),
        ("array<Item, 0>", &[], 0),
    ] {
        let codec = self::codec(
            &format!(
                "scheme S {{ {ty} a; let n = count(a); }}
                 scheme Item {{ uint8_be n; array<uint8_be, $n> x; }}"
            ),
            "S",
        );
        let value = codec.decode(bytes).unwrap();
        assert_eq!(value[1].1, int(count), "{ty}");
        assert_eq!(codec.encode(&value).unwrap(), bytes, "{ty}");
    }
}

#[test]
fn values_of_the_element_before() {
    let source = "scheme S { array<Event, 3> a; Event b; array<array<Event, 2>, 2> c; }
                  scheme Event { uint8_be delta; let time = previous(time, 100) + delta; }";
    let codec = codec(source, "S");
    let event = |delta, time| scheme([("delta", int(delta)), ("time", int(time))]);
    let value = fields([
        (
            "a",
            Value::Array(vec![event(1, 101), event(2, 103), event(3, 106)]),
        ),
        ("b", event(4, 104)),
        (
            "c",
            Value::Array(vec![
                Value::Array(vec![event(5, 105), event(6, 111)]),
                Value::Array(vec![event(7, 107), event(8, 115)]),
            ]),
        ),
    ]);
    let bytes = [1, 2, 3, 4, 5, 6, 7, 8];
    both_ways(&codec, value, &bytes);
    partial_readers_agree(&codec, &bytes);
    // Values that follow each other are not elements of an array.
    let codec = self::codec(source, "Event");
    let many = codec.decode_many(&[1, 2]).unwrap();
    assert_eq!(many[1][1].1, int(102));
}

#[test]
fn elements_that_depend_on_the_one_before() {
    // The second place of a constant is an element without data, as in Java class files.
    let source = "scheme S { uint8_be count; array<Constant, $count - 1> pool; uint8_be wides; }
        scheme Constant {
            let _skipped = previous(wide, 0);
            if (_skipped == 0) { uint8_be tag; if (tag == 5) { uint16_be long; } else { uint8_be short; } }
            let wide = _skipped ? 0 : tag == 5;
        }";
    let codec = codec(source, "S");
    let constant = |tag, name, value| {
        scheme([
            ("tag", int(tag)),
            (name, int(value)),
            ("wide", int(i128::from(tag == 5))),
        ])
    };
    let skipped = || scheme([("wide", int(0))]);
    let value = fields([
        ("count", int(6)),
        (
            "pool",
            Value::Array(vec![
                constant(5, "long", 258),
                skipped(),
                constant(1, "short", 9),
                constant(5, "long", 1),
                skipped(),
            ]),
        ),
        ("wides", int(0)),
    ]);
    let bytes = [6, 5, 1, 2, 1, 9, 5, 0, 1, 0];
    both_ways(&codec, value.clone(), &bytes);
    let mut without = value;
    without.remove(0);
    assert_eq!(codec.encode(&without).unwrap(), bytes);
}

/// The element before, when the elements are schemes that contain each other, in lists that
/// expressions use, and in an array with a condition.
#[test]
fn the_element_before_in_nested_arrays() {
    let source = "scheme S { array<Node, until (sum > 9)> a; array<uint8_be, $a[1].sum> b; }
                  scheme Node { uint8_be n; uint8_be size; array<Node, $size> inner; Node2 field;
                                let sum = previous(sum, 0) + n; }
                  scheme Node2 { uint8_be x; let y = previous(x, 50); }";
    let codec = codec(source, "S");
    let bytes = [
        1, 2, 20, 0, 0, 30, 0, 0, 7, // the first node with two others in it
        3, 0, 8, // 1 + 3
        6, 0, 9, // 1 + 3 + 6
        1, 1, 1, 1,
    ];
    let value = codec.decode(&bytes).unwrap();
    let Value::Array(nodes) = &value[0].1 else {
        panic!("{value:?}");
    };
    let number = |node: &Value, name: &str| match node {
        Value::Scheme(fields) => fields.iter().find(|f| f.0 == name).unwrap().1.clone(),
        _ => panic!("{node:?}"),
    };
    let sums: Vec<_> = nodes.iter().map(|node| number(node, "sum")).collect();
    assert_eq!(sums, [int(1), int(4), int(10)]);
    let Value::Array(inner) = number(&nodes[0], "inner") else {
        panic!("{value:?}");
    };
    assert_eq!(number(&inner[1], "sum"), int(50));
    assert_eq!(number(&number(&nodes[1], "field"), "y"), int(50));
    assert_eq!(codec.encode(&value).unwrap(), bytes);
    partial_readers_agree(&codec, &bytes);
}

#[test]
fn random_input_with_bit_streams() {
    let source = "scheme S { bit4 n; bit4 k; array<P(index(), $k), $n> a; uint8_be end;
                             array<E, until (stop)> e; array<uint8_be, count($e)> f; }
        packed scheme P(i, k) { bit1 x; if (x) { array<rice<$k>, $i + 1> r; } else { unary u; sbit<$k> s; }
                                let total = previous(total, 0) + x; }
        scheme E { bit1 stop; bit<7> v; uint16_vlq w; let t = previous(w, 1); }";
    let codec = codec(source, "S");
    let mut random = random_numbers();
    let mut valid = 0;
    for _ in 0..20_000 {
        let length = random() % 24 + 2;
        let mut bytes: Vec<_> = (0..length).map(|_| random() as u8).collect();
        bytes[0] &= 0x3F;
        let Ok((value, end)) = codec.decode_prefix(&bytes) else {
            continue;
        };
        valid += 1;
        let written = codec.encode(&value).unwrap();
        assert!(written.len() <= end);
        assert_eq!(codec.decode(&written).unwrap(), value);
        partial_readers_agree(&codec, &written);
    }
    assert!(valid > 1000, "{valid}");
}
