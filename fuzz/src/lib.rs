//! What the fuzz targets share: the promises that hold for every schema and every input.

use std::hash::{DefaultHasher, Hash, Hasher};

use binscheme::model::Value;
use binscheme::Codec;

/// A small generator of random numbers. The same input always gives the same numbers, so
/// that a crash can be repeated.
pub struct Random(u64);

impl Random {
    pub fn new(seed: impl Hash) -> Self {
        let mut hasher = DefaultHasher::new();
        seed.hash(&mut hasher);
        Self(hasher.finish() | 1)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % limit
    }
}

/// Text that is equal for equal values. NaN is not equal to itself, so `==` does not work.
fn text(value: &impl std::fmt::Debug) -> String {
    format!("{value:?}")
}

/// Reads the data in every way, writes what was read, and writes changed values.
pub fn check(codec: &Codec, data: &[u8]) {
    let prefix = codec.decode_prefix(data);
    let decoded = codec.decode(data);
    let many = codec.decode_many(data);
    let view = codec.view(data);
    let Ok((fields, end)) = prefix else {
        assert!(decoded.is_err());
        return;
    };
    assert!(end <= data.len());
    assert_eq!(decoded.is_ok(), end == data.len());
    if decoded.is_err() {
        return;
    }
    if !data.is_empty() {
        let many = many.expect("`decode` reads the same data");
        assert!(!many.is_empty());
        if many.len() == 1 {
            assert_eq!(text(&many[0]), text(&fields));
            let names: Vec<_> = fields.iter().map(|(name, _)| name).collect();
            let columns = codec.decode_columns(data, &names);
            let columns = columns.expect("`decode` reads the same data");
            for ((name, value), column) in fields.iter().zip(&columns) {
                assert_eq!(text(column), text(&[Some(value)]), "{name}");
            }
        }
    }
    let view = view.expect("`decode` reads the same data");
    for (name, value) in &fields {
        let found = view.get(name).expect("`decode` reads the same data");
        assert_eq!(text(&found), text(&Some(value)), "{name}");
    }

    if let Ok(written) = codec.encode(&fields) {
        let again = codec.decode(&written);
        let again = again.unwrap_or_else(|e| panic!("{e}: {written:?} from {fields:?}"));
        assert_eq!(text(&again), text(&fields), "{written:?}");
    }
    let mut random = Random::new(data);
    for _ in 0..4 {
        let mut changed = fields.clone();
        for _ in 0..=random.below(3) {
            change_fields(&mut changed, &mut random);
        }
        if let Ok(written) = codec.encode(&changed) {
            if let Err(e) = codec.decode(&written) {
                panic!("{e}: {written:?} from {changed:?}");
            }
        }
    }
}

/// Changed offsets are not in this range: the output really gets several GB for them.
const FAR: i128 = 1 << 22;
const MAX: i128 = (1 << 62) - 1;

fn change_fields(fields: &mut Vec<(String, Value)>, random: &mut Random) {
    if fields.is_empty() {
        return;
    }
    let at = random.below(fields.len());
    match random.below(8) {
        0..=2 => drop(fields.remove(at)),
        3 => {
            let other = fields[random.below(fields.len())].1.clone();
            if !matches!(other, Value::Integer(FAR..=MAX)) {
                fields[at].1 = other;
            }
        }
        _ => change(&mut fields[at].1, random),
    }
}

fn change(value: &mut Value, random: &mut Random) {
    match value {
        Value::Scheme(fields) => change_fields(fields, random),
        Value::Array(items) if !items.is_empty() => {
            let at = random.below(items.len());
            match random.below(4) {
                0 => drop(items.remove(at)),
                1 => items.insert(at, items[at].clone()),
                _ => change(&mut items[at], random),
            }
        }
        Value::Bytes(bytes) => match random.below(3) {
            0 => drop(bytes.pop()),
            1 => bytes.push(random.below(256) as u8),
            _ => bytes.iter_mut().for_each(|b| *b = b.wrapping_add(1)),
        },
        Value::String(text) => match random.below(3) {
            0 => drop(text.pop()),
            1 => text.push(['a', '0', '\0', 'é', '😀'][random.below(5)]),
            _ => text.clear(),
        },
        Value::Integer(number) => {
            *number = match random.below(5) {
                0 => number.wrapping_add(1),
                1 => number.wrapping_sub(1),
                2 => -*number,
                3 => 1 << [random.below(22), 62 + random.below(4)][random.below(2)],
                _ => random.below(300) as i128,
            }
        }
        Value::Float(number) => *number = [0.0, -1.5, f64::NAN, f64::MAX][random.below(4)],
        _ => *value = Value::Integer(random.below(300) as i128),
    }
}
