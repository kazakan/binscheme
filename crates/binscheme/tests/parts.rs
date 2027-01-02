//! Fields that are computed from the calculated variables that depend on them.

use std::collections::BTreeMap;
use std::sync::Arc;

use binscheme::model::Value;
use binscheme::{parse_str, Codec, CodecError, Program};

fn codec(source: &str, scheme: &str) -> Codec {
    let schema = parse_str(source).unwrap_or_else(|e| panic!("{e}\n{source}"));
    Codec::new(Arc::new(Program::new(&schema)), scheme).unwrap()
}

type Fields = Vec<(String, Value)>;

fn fields<const N: usize>(fields: [(&str, Value); N]) -> Fields {
    fields.map(|(name, value)| (name.to_string(), value)).into()
}

fn ints<const N: usize>(values: [(&str, i128); N]) -> Fields {
    fields(values.map(|(name, value)| (name, int(value))))
}

fn int(value: i128) -> Value {
    Value::Integer(value)
}

fn scheme<const N: usize>(values: [(&str, Value); N]) -> Value {
    Value::Scheme(fields(values))
}

fn zeros(size: usize) -> Value {
    Value::Bytes(vec![0; size])
}

fn error(result: Result<Vec<u8>, CodecError>, path: &str, message: &str) {
    let error = result.unwrap_err();
    assert_eq!(error.path(), path, "{error}");
    assert!(error.message().contains(message), "{error}");
}

fn get(value: &[(String, Value)], name: &str) -> Option<Value> {
    let mut fields = value.iter();
    fields.find(|(n, _)| n == name).map(|(_, v)| v.clone())
}

const WEB_SOCKET: &str = "scheme S { bit1 fin; bit3 rsv; bit4 opcode; bit1 mask; bit7 len;
    if (len == 126) { uint16_be len16; } if (len == 127) { uint64_be len64; }
    let length = len < 126 ? len : len == 126 ? len16 : len64;
    if (mask) { uint32_be key; } array<uint8_be, $length> payload; }";

#[test]
fn the_shortest_form_of_a_length() {
    let codec = codec(WEB_SOCKET, "S");
    for (size, head) in [
        (0, &[0x80, 0][..]),
        (125, &[0x80, 125]),
        (126, &[0x80, 126, 0, 126]),
        (300, &[0x80, 126, 1, 44]),
        (65535, &[0x80, 126, 255, 255]),
        (65536, &[0x80, 127, 0, 0, 0, 0, 0, 1, 0, 0]),
    ] {
        let bytes = [head, &vec![0; size]].concat();
        // From the data, from the variable, and from both.
        let mut value = fields([("fin", int(1)), ("payload", zeros(size))]);
        assert_eq!(codec.encode(&value).unwrap(), bytes);
        value.extend(ints([("length", size as i128)]));
        assert_eq!(codec.encode(&value).unwrap(), bytes);
    }

    // What is given stays as it is.
    let mut value = fields([("len", int(127)), ("payload", zeros(3))]);
    let bytes = [0, 127, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0];
    assert_eq!(codec.encode(&value).unwrap(), bytes);
    value[0] = ("len16".into(), int(3));
    assert_eq!(codec.encode(&value).unwrap(), [0, 126, 0, 3, 0, 0, 0]);

    value[0].1 = int(4);
    error(codec.encode(&value), "len16", "must not be set");
    value[0] = ("len".into(), int(5));
    error(codec.encode(&value), "payload", "`length` is 5");
    value[0] = ("length".into(), int(5));
    error(codec.encode(&value), "payload", "`length` is 5");
}

#[test]
fn a_length_that_does_not_fit() {
    let source =
        "scheme S { uint8_be a; if (a == 255) { uint8_be b; } let n = a < 255 ? a : b + 255;
        array<uint8_be, $n> data; }";
    let codec = codec(source, "S");
    let value = |size| fields([("data", zeros(size))]);
    assert_eq!(codec.encode(&value(510)).unwrap()[..2], [255, 255]);
    error(
        codec.encode(&value(511)),
        "data",
        "has 511 elements, but `n` is 0, and the fields that are missing cannot be computed",
    );
    error(
        codec.encode(&ints([("n", 511)])),
        "n",
        "511 is given, but the fields that are missing cannot be computed from it",
    );
    error(codec.encode(&ints([("n", -1)])), "n", "-1 is given");

    let source =
        "scheme S { uint8_be a; let n = a + 1; array<uint8_be, $n> x; array<uint8_be, $n> y; }";
    let codec = self::codec(source, "S");
    let value = fields([("x", zeros(2)), ("y", zeros(2))]);
    assert_eq!(codec.encode(&value).unwrap(), [1, 0, 0, 0, 0]);
    let value = fields([("x", zeros(2)), ("y", zeros(3))]);
    error(codec.encode(&value), "n", "different sizes");
}

const QUIC: &str = "scheme N { bit2 size; bit6 first;
    if (size == 1) { uint8_be rest1; } else if (size == 2) { uint24_be rest3; }
    else if (size == 3) { uint24_be high; uint32_be low; }
    let value = size == 0 ? first : size == 1 ? first << 8 | rest1
              : size == 2 ? first << 24 | rest3 : first << 56 | high << 32 | low; }";

/// The examples are those of RFC 9000, appendix A.1.
#[test]
fn parts_that_are_joined() {
    let codec = codec(QUIC, "N");
    for (value, bytes) in [
        (37, &[0x25][..]),
        (15293, &[0x7b, 0xbd]),
        (494_878_333, &[0x9d, 0x7f, 0x3e, 0x7d]),
        (
            151_288_809_941_952_652,
            &[0xc2, 0x19, 0x7c, 0x5e, 0xff, 0x14, 0xe8, 0x8c],
        ),
    ] {
        assert_eq!(codec.encode(&ints([("value", value)])).unwrap(), bytes);
    }
    let long = codec.encode(&ints([("size", 1), ("value", 37)]));
    assert_eq!(long.unwrap(), [0x40, 0x25]);
    error(codec.encode(&ints([("value", 1 << 62)])), "value", "given");
}

#[test]
fn parts_in_other_schemes() {
    let source =
        format!("{QUIC} scheme S {{ N kind; N length; array<uint8_be, $length.value> data; }}");
    let codec = codec(&source, "S");
    let kind = || ("kind", scheme([("value", int(70))]));
    let bytes = [&[0x40, 70, 0x40, 100][..], &[0; 100]].concat();
    for length in [
        scheme([]),
        scheme([("value", int(100))]),
        scheme([("size", int(1))]),
    ] {
        let value = fields([kind(), ("length", length), ("data", zeros(100))]);
        assert_eq!(codec.encode(&value).unwrap(), bytes);
    }
    let value = fields([kind(), ("data", zeros(100))]);
    assert_eq!(codec.encode(&value).unwrap(), bytes);
    let value = fields([
        kind(),
        ("length", scheme([("first", int(5))])),
        ("data", zeros(6)),
    ]);
    error(codec.encode(&value), "data", "has 6 elements");
    // Nothing tells the value of this one.
    let value = fields([("data", zeros(1))]);
    error(codec.encode(&value), "kind", "a value is missing");

    // A variable that depends on a variable and on a field of another scheme, in a region.
    let source = format!(
        "{QUIC} scheme H {{ uint8_be extra; N n; }}
         scheme S {{ H h; let size = h.n.value + 2; if (size > 3) {{ sized<array<uint16_be, ...>, $size - 1> a; }} }}"
    );
    let codec = self::codec(&source, "S");
    let value = fields([
        ("h", scheme([("extra", int(9)), ("n", scheme([]))])),
        ("size", int(5)),
        ("a", Value::Array(vec![int(1), int(2)])),
    ]);
    assert_eq!(codec.encode(&value).unwrap(), [9, 3, 0, 1, 0, 2]);
    // Fields of a scheme without variables.
    let source = "scheme H { bit4 a; bit4 b; } scheme S { H h; let n = h.a << 4 | h.b; }";
    let value = fields([("h", scheme([])), ("n", int(0x5a))]);
    assert_eq!(self::codec(source, "S").encode(&value).unwrap(), [0x5a]);
}

#[test]
fn variables_that_share_a_field() {
    let source = "enum Wire : uint8_be { NUMBER = 0, BYTES = 2 }
        scheme S { uint32_leb128 tag; let number = tag >> 3; let wire = tag & 7;
            if (wire == Wire.NUMBER) { uint8_be n; }
            else if (wire == Wire.BYTES) { uint8_be len; array<uint8_be, $len> data; } }";
    let codec = codec(source, "S");
    let value = fields([("number", int(20)), ("wire", int(2)), ("data", zeros(1))]);
    assert_eq!(codec.encode(&value).unwrap(), [0xa2, 1, 1, 0]);
    let value = ints([("number", 20), ("n", 7)]);
    assert_eq!(codec.encode(&value).unwrap(), [0xa0, 1, 7]);
    error(codec.encode(&ints([("wire", 8)])), "wire", "8 is given");
    let wrong = ints([("tag", 17), ("number", 2), ("wire", 2)]);
    error(codec.encode(&wrong), "wire", "is calculated as 1, but 2");

    // One of the values is given, and the other one is computed from the data.
    let source = "scheme S { uint8_be x; let kind = x >> 4; let size = x % 16; array<uint8_be, $size> data; }";
    let value = fields([("kind", int(3)), ("data", zeros(2))]);
    assert_eq!(
        self::codec(source, "S").encode(&value).unwrap(),
        [0x32, 0, 0]
    );
}

/// The size is only found in a branch of which it is not known whether it applies.
#[test]
fn a_size_in_a_branch_that_depends_on_it() {
    let source = "scheme S { bit3 major; bit5 info;
        if (info == 31) { uint8_be other; } else {
            if (info == 24) { uint8_be a8; } else if (info == 25) { uint16_be a16; }
            let argument = info < 24 ? info : info == 24 ? a8 : a16;
            if (major == 2) { array<uint8_be, $argument> bytes; }
            else if (major == 3) { string_utf8<$argument> text; } } }";
    let codec = codec(source, "S");
    let text = |size: usize| fields([("major", int(3)), ("text", Value::String("a".repeat(size)))]);
    assert_eq!(codec.encode(&text(2)).unwrap(), b"\x62aa");
    assert_eq!(codec.encode(&text(31)).unwrap()[..3], *b"\x78\x1fa");
    assert_eq!(codec.encode(&text(256)).unwrap()[..4], *b"\x79\x01\0a");
    assert_eq!(codec.encode(&ints([("argument", 30)])).unwrap(), [24, 30]);
}

#[test]
fn steps_and_defaults() {
    // The steps in between are not known either.
    let source = "scheme S { bit4 a; uint16_be b; let _wide = a * 65536; let _all = _wide + b; let n = _all - 3; }";
    let codec = codec(source, "S");
    assert_eq!(
        codec.encode(&ints([("n", 0x2_0000)])).unwrap(),
        [0x20, 0, 3]
    );

    // A default value stays if it can.
    let source = "scheme S { uint8_be kind = 2; uint8_be x; let n = kind == 1 ? x : kind == 2 ? x * 2 : 99; }";
    let codec = self::codec(source, "S");
    assert_eq!(codec.encode(&ints([("n", 8)])).unwrap(), [2, 4]);
    assert_eq!(codec.encode(&ints([("n", 7)])).unwrap(), [1, 7]);
    assert_eq!(codec.encode(&ints([("n", 99)])).unwrap(), [1, 99]);
    assert_eq!(codec.encode(&ints([("x", 1)])).unwrap(), [2, 1]);
    let source = "scheme S { uint8_be a = 1; uint8_be b = 2; uint8_be c = 3; let n = a + b + c; }";
    let codec = self::codec(source, "S");
    assert_eq!(codec.encode(&ints([("n", 9)])).unwrap(), [1, 2, 6]);
    assert_eq!(
        codec.encode(&ints([("c", 5), ("n", 9)])).unwrap(),
        [1, 3, 5]
    );

    // Constants and enums
    let source = "enum E : uint8_be { SMALL = 3, LARGE = 5 }
        scheme S { const uint8_be c = 7; E e; if (e == E.LARGE) { uint16_be y; } else { uint8_be x; }
            let n = c + (e == E.LARGE ? y : x); }";
    let codec = self::codec(source, "S");
    assert_eq!(codec.encode(&ints([("n", 17)])).unwrap(), [7, 3, 10]);
    assert_eq!(codec.encode(&ints([("n", 263)])).unwrap(), [7, 5, 1, 0]);

    // Without a known value nothing changes.
    error(codec.encode(&ints([("x", 1)])), "e", "a value is missing");
}

#[test]
fn what_is_not_computed() {
    let source = "scheme P(k) { uint8_be a; let n = k == 1 ? a : a + 10; }
        scheme S { uint8_be k; P($k) p; string_utf8<2> t; let m = number(t); uint8_be x; uint8_be y; let z = x * y; }";
    let codec = codec(source, "S");
    let t = || ("t", Value::String("07".into()));
    let value = fields([("p", scheme([("n", int(12))])), t(), ("z", int(0))]);
    assert_eq!(codec.encode(&value).unwrap(), b"\0\x0207\0\0");
    let value = fields([("p", scheme([("n", int(3))])), t()]);
    error(codec.encode(&value), "p.n", "3 is given");
    let value = fields([("p", scheme([])), ("m", int(7))]);
    error(codec.encode(&value), "t", "a value is missing");
    let value = fields([("p", scheme([])), t(), ("z", int(6))]);
    error(codec.encode(&value), "z", "6 is given");
}

/// Small schemes, for which all inputs can be read. So it is known which values the variable
/// can have and how short the data can be.
#[test]
fn every_solution_is_found_and_is_the_shortest() {
    let sources = [
        "bit2 s; bit6 f; if (s == 1) { uint8_be a; } let v = s == 0 ? f : s == 1 ? f << 8 | a : 70;",
        "uint8_be f; if (f & 0x80) { uint8_be a; } let v = f & 0x80 ? (f & 0x7F) * 256 + a : f;",
        "bit4 d; bit4 l; if (d == 13) { uint8_be e; } let v = d == 13 ? e + 13 : d;",
        "int8_be f; if (f < 0 && f != -5) { int8_be a; } let v = f < 0 && f != -5 ? a * 3 - 200 : f;",
        "bit3 k; bit5 x; if (k > 5 || k == 1) { bit4 a; bit4 b; } let v = k > 5 ? a ^ 5 : k == 1 ? b + a * 16 : x / 3;",
        "uint8_be a; if (a == 1) { uint8_be b; } else if (a > 200) { int8_be b; } let v = b + 1;",
        "uint8_leb128 a; if (a >= 64) { bit8 c; } let _b = a % 32; let v = a >= 64 ? c ^ 3 : _b | 64;",
        "bit1 a; bit7 b; if (a == 0) { uint8_be c; } let v = a ? b : b << 7 | c >> 1;",
        "uint8_be a; let v = a < 100 ? (a < 10 ? 100 / (a + 1) : 1 << a - 10) : a < 120 ? a : 0;",
    ];
    std::thread::scope(|threads| {
        for source in sources {
            threads.spawn(move || check_every_solution(source));
        }
    });
}

fn check_every_solution(source: &str) {
    let codec = codec(&format!("scheme S {{ {source} }}"), "S");
    let mut shortest = BTreeMap::new();
    let inputs = (0..0x100_u32).map(|n| vec![n as u8]);
    let inputs = inputs.chain((0..0x1_0000).map(|n| vec![(n >> 8) as u8, n as u8]));
    for bytes in inputs {
        let Ok(value) = codec.decode(&bytes) else {
            continue;
        };
        let Some(Value::Integer(v)) = get(&value, "v") else {
            panic!("`v` is always there");
        };
        let size = shortest.entry(v).or_insert(bytes.len());
        *size = bytes.len().min(*size);
        // Any part can be left out, and the others stay.
        if bytes.len() == 1 || v % 7 == 0 {
            for index in 0..value.len() {
                let mut less = value.clone();
                if less.remove(index).0 == "v" {
                    continue;
                }
                let Ok(written) = codec.encode(&less) else {
                    panic!("{source}: {less:?}");
                };
                let again = codec.decode(&written).unwrap();
                for (name, value) in &less {
                    assert_eq!(
                        get(&again, name).as_ref(),
                        Some(value),
                        "{source}: {less:?}"
                    );
                }
            }
        }
    }
    assert!(shortest.len() > 20, "{source}");
    for v in -600..40_000 {
        let value = ints([("v", v)]);
        match (codec.encode(&value), shortest.get(&v)) {
            (Ok(bytes), Some(size)) => {
                assert_eq!(bytes.len(), *size, "{source}: {v}");
                assert_eq!(get(&codec.decode(&bytes).unwrap(), "v"), Some(int(v)));
            }
            (Err(_), None) => {}
            (result, size) => panic!("{source}: {v} {result:?} {size:?}"),
        }
    }
}

/// Many choices must not take forever.
#[test]
fn calculations_with_many_choices() {
    let bits: String = (0..40).map(|i| format!("bit1 b{i}; bit1 c{i}; ")).collect();
    let sum: Vec<_> = (0..40).map(|i| format!("(b{i} ? c{i} : 0)")).collect();
    let source = format!("scheme S {{ {bits} let v = {}; }}", sum.join(" + "));
    let codec = codec(&source, "S");
    error(codec.encode(&ints([("v", 41)])), "v", "41 is given");

    // Every level finds out the variable of the next one.
    let source = "scheme S { uint8_be n; if (n) { S next; } let depth = n ? next.depth + 1 : 0; }";
    let codec = self::codec(source, "S");
    let mut value = fields([]);
    for _ in 0..50 {
        value = fields([("next", Value::Scheme(value))]);
    }
    value.extend(ints([("depth", 50)]));
    assert_eq!(codec.encode(&value).unwrap(), [&[1; 50][..], &[0]].concat());
}

#[test]
fn fields_in_elements_that_refer_to_the_one_before() {
    let list = |elements: Vec<Fields>| {
        let elements = elements.into_iter().map(Value::Scheme).collect();
        fields([("e", Value::Array(elements))])
    };
    let source = "scheme E { uint32_vlq delta; let time = previous(time, 0) + delta; }
                  scheme S { array<E, 3> e; }";
    let codec = codec(source, "S");
    let times = |times: [i128; 3]| list(times.map(|time| ints([("time", time)])).into());
    assert_eq!(
        codec.encode(&times([5, 305, 306])).unwrap(),
        [5, 0x82, 44, 1]
    );
    error(codec.encode(&times([5, 4, 6])), "e[1].time", "4 is given");

    // The second element of a wide one has no data.
    let source = "scheme E { let second = previous(wide, 0);
                    if (second == 0) { bit1 w; bit7 len; let n = len + 1; array<uint8_be, $n> x; }
                    let wide = second ? 0 : w; }
                  scheme S { array<E, 3> e; }";
    let codec = self::codec(source, "S");
    let value = list(vec![
        fields([("w", int(1)), ("x", zeros(2))]),
        vec![],
        fields([("w", int(0)), ("x", zeros(1))]),
    ]);
    assert_eq!(codec.encode(&value).unwrap(), [0x81, 0, 0, 0, 0]);
    // `wide` tells `w`.
    let value = list(vec![
        fields([("x", zeros(2)), ("wide", int(1))]),
        vec![],
        fields([("x", zeros(1)), ("wide", int(0))]),
    ]);
    assert_eq!(codec.encode(&value).unwrap(), [0x81, 0, 0, 0, 0]);
}

#[test]
fn fields_in_packed_schemes() {
    // The elements start in the middle of a byte, also when one is written a second time.
    let source = "packed scheme P { bit3 a; let n = a + 1; array<bit2, $n> x; }
                  scheme S { bit1 first; array<P, 2> p; uint8_be last; }";
    let codec = codec(source, "S");
    let p = |n: usize| scheme([("x", Value::Array(vec![int(3); n]))]);
    let value = fields([
        ("first", int(1)),
        ("p", Value::Array(vec![p(3), p(1)])),
        ("last", int(7)),
    ]);
    // 1 010 11 11 11 000 11, and 1 bit of padding
    let bytes = [0b1010_1111, 0b1100_0110, 7];
    assert_eq!(codec.encode(&value).unwrap(), bytes);

    let source = "scheme S { bit3 a; let size = a + 1; rice<$size> x; sbit<$size> y; }";
    let value = ints([("size", 2), ("x", 1), ("y", -1)]);
    // 001 1 10 11
    assert_eq!(
        self::codec(source, "S").encode(&value).unwrap(),
        [0b0011_1011]
    );

    // Fields of these types are not computed.
    let source = "scheme S { sbit<4> a; let v = a + 1; }";
    error(
        self::codec(source, "S").encode(&ints([("v", 3)])),
        "v",
        "cannot be computed",
    );
}

#[test]
fn numbers_of_elements() {
    let source = "scheme S { uint8_be a; let n = a + 1; array<uint8_be, $n> x; let m = count(x);
                  array<uint8_be, count($x)> y; }";
    let codec = codec(source, "S");
    let value = fields([("x", zeros(3)), ("y", zeros(3))]);
    assert_eq!(codec.encode(&value).unwrap(), [2, 0, 0, 0, 0, 0, 0]);
    error(
        codec.encode(&fields([("x", zeros(3)), ("y", zeros(2))])),
        "y",
        "2 elements",
    );
}
