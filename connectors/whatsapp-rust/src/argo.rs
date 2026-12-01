//! Argo, the binary GraphQL encoding WhatsApp answers an Android client's MEX
//! queries in (`<result format="argo">`), decoded against a wire schema into
//! the same JSON shape a WhatsApp Web client is sent.
//!
//! An Argo message carries no field names or types: its reader walks the
//! query's selection set, in the query's order, with each field's nullability
//! (spec: <https://msolomon.github.io/argo/versions/1.2/spec>). A message is
//! a header bitset, then length-prefixed blocks of scalar values (one block
//! per GraphQL scalar or enum type, in the order the types are first met),
//! then the length-prefixed core: the structure, made of labels (zig-zag
//! LEB128 integers) and record fields in order.
//!
//! WhatsApp sets the header's SelfDescribing bit, yet writes a typed core;
//! the bit is ignored. Only what WhatsApp sends is read: no InlineEverything,
//! and a reply carrying GraphQL errors is refused rather than guessed at.

use std::collections::HashMap;
use std::fmt;

use serde_json::{Map, Value};

/// A field's or list entry's type and whether it may be null.
#[derive(Debug, Clone, Copy)]
pub struct Ty {
    pub wire: Wire,
    pub nullable: bool,
}

/// How a value is written.
#[derive(Debug, Clone, Copy)]
pub enum Wire {
    /// A string (also an ID, an enum, a custom scalar) in the named block.
    Str(&'static str),
    /// A boolean, written as a label in the core. (No schema here has one
    /// yet; Argo's core types are all read so the next query needs only
    /// its schema.)
    #[allow(dead_code)]
    Bool,
    /// An integer, written zig-zag in the core.
    #[allow(dead_code)]
    Varint,
    /// The fields, in the query's selection order.
    Record(&'static [Field]),
    /// A list of entries of one type.
    Array(&'static Ty),
}

/// A record's field. An omittable one sits behind `@include`/`@skip` and may
/// be absent; it is left out of the decoded object.
#[derive(Debug, Clone, Copy)]
pub struct Field {
    pub name: &'static str,
    pub ty: Ty,
    pub omittable: bool,
}

/// Shorthands for writing schemas as constants.
pub const fn nullable(wire: Wire) -> Ty {
    Ty {
        wire,
        nullable: true,
    }
}

pub const fn required(wire: Wire) -> Ty {
    Ty {
        wire,
        nullable: false,
    }
}

pub const fn field(name: &'static str, ty: Ty) -> Field {
    Field {
        name,
        ty,
        omittable: false,
    }
}

pub const fn omittable(name: &'static str, ty: Ty) -> Field {
    Field {
        name,
        ty,
        omittable: true,
    }
}

/// Why a message could not be read with a schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgoError {
    /// The bytes ran out, or a length pointed past them.
    Truncated,
    /// A label means nothing where it was read (the schema and the message
    /// disagree).
    Unexpected { label: i64, at: &'static str },
    /// A block or string is not what its schema says.
    Invalid(&'static str),
    /// The message uses a mode this reader does not.
    Unsupported(&'static str),
    /// The server reported GraphQL errors.
    ServerErrors,
    /// The core holds more than the schema read (the schema is wrong).
    Trailing(usize),
}

impl fmt::Display for ArgoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(f, "the Argo message ends early"),
            Self::Unexpected { label, at } => {
                write!(f, "unexpected Argo label {label} at {at}")
            }
            Self::Invalid(what) => write!(f, "invalid Argo {what}"),
            Self::Unsupported(mode) => write!(f, "unsupported Argo mode: {mode}"),
            Self::ServerErrors => write!(f, "the Argo reply carries GraphQL errors"),
            Self::Trailing(left) => {
                write!(
                    f,
                    "{left} Argo core bytes left over: the wire schema is wrong"
                )
            }
        }
    }
}

impl std::error::Error for ArgoError {}

const NULL: i64 = -1;
const ABSENT: i64 = -2;
const ERROR: i64 = -3;
/// The first backreference: the first value its block holds.
const BACKREF_BASE: i64 = -4;

const INLINE_EVERYTHING: u64 = 1 << 0;
const NULL_TERMINATED_STRINGS: u64 = 1 << 4;
const HAS_USER_FLAGS: u64 = 1 << 6;

struct Bytes<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Bytes<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn left(&self) -> usize {
        self.bytes.len() - self.at
    }

    fn byte(&mut self) -> Result<u8, ArgoError> {
        let byte = *self.bytes.get(self.at).ok_or(ArgoError::Truncated)?;
        self.at += 1;
        Ok(byte)
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], ArgoError> {
        let end = self.at.checked_add(length).ok_or(ArgoError::Truncated)?;
        let taken = self.bytes.get(self.at..end).ok_or(ArgoError::Truncated)?;
        self.at = end;
        Ok(taken)
    }

    /// A zig-zag LEB128 integer.
    fn label(&mut self) -> Result<i64, ArgoError> {
        let mut value: u64 = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok((value >> 1) as i64 ^ -((value & 1) as i64));
            }
        }
        Err(ArgoError::Invalid("label"))
    }

    fn length(&mut self, at: &'static str) -> Result<usize, ArgoError> {
        let label = self.label()?;
        usize::try_from(label).map_err(|_| ArgoError::Unexpected { label, at })
    }

    /// A variable-length bitset: 7 bits a byte, the low bit says more follow.
    fn bitset(&mut self) -> Result<u64, ArgoError> {
        let mut bits = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            bits |= u64::from(byte >> 1) << shift;
            if byte & 1 == 0 {
                return Ok(bits);
            }
        }
        Err(ArgoError::Invalid("header"))
    }
}

/// A block's values, read in order, and those already read (for
/// backreferences).
struct Block<'a> {
    values: Bytes<'a>,
    seen: Vec<String>,
}

struct Reader<'a> {
    core: Bytes<'a>,
    /// The blocks not yet claimed, in message order.
    unclaimed: std::vec::IntoIter<&'a [u8]>,
    blocks: HashMap<&'static str, Block<'a>>,
    null_terminated: bool,
}

impl<'a> Reader<'a> {
    /// The next string from `key`'s block, the block claimed on first use.
    fn string(&mut self, key: &'static str, length: usize) -> Result<String, ArgoError> {
        let block = self.block(key)?;
        let bytes = block.values.take(length)?;
        let text = std::str::from_utf8(bytes)
            .map_err(|_| ArgoError::Invalid("UTF-8 string"))?
            .to_owned();
        if self.null_terminated {
            self.block(key)?.values.byte()?;
        }
        self.block(key)?.seen.push(text.clone());
        Ok(text)
    }

    fn block(&mut self, key: &'static str) -> Result<&mut Block<'a>, ArgoError> {
        if !self.blocks.contains_key(key) {
            let bytes = self.unclaimed.next().ok_or(ArgoError::Truncated)?;
            self.blocks.insert(
                key,
                Block {
                    values: Bytes::new(bytes),
                    seen: Vec::new(),
                },
            );
        }
        Ok(self.blocks.get_mut(key).expect("just inserted"))
    }

    /// A field's value, or `None` when an omittable field is absent.
    fn field(&mut self, field: &Field) -> Result<Option<Value>, ArgoError> {
        let labeled = matches!(field.ty.wire, Wire::Str(_) | Wire::Bool | Wire::Array(_));
        if labeled {
            return self.labeled(field.ty.wire, field.name);
        }
        if field.ty.nullable || field.omittable {
            match self.core.label()? {
                0 => {}
                NULL => return Ok(Some(Value::Null)),
                ABSENT => return Ok(None),
                label => {
                    return Err(ArgoError::Unexpected {
                        label,
                        at: field.name,
                    });
                }
            }
        }
        self.unlabeled(field.ty.wire, field.name).map(Some)
    }

    fn value(&mut self, ty: &Ty, at: &'static str) -> Result<Value, ArgoError> {
        let field = Field {
            name: at,
            ty: *ty,
            omittable: false,
        };
        self.field(&field)?
            .ok_or(ArgoError::Unexpected { label: ABSENT, at })
    }

    /// A string, boolean or list: one label says null, absent, or the value.
    fn labeled(&mut self, wire: Wire, at: &'static str) -> Result<Option<Value>, ArgoError> {
        let label = self.core.label()?;
        match label {
            NULL => return Ok(Some(Value::Null)),
            ABSENT => return Ok(None),
            ERROR => return Err(ArgoError::Unexpected { label, at }),
            _ => {}
        }
        let value = match wire {
            Wire::Str(key) if label <= BACKREF_BASE => {
                let index = usize::try_from(BACKREF_BASE - label).expect("non-negative");
                let block = self.block(key)?;
                Value::String(
                    block
                        .seen
                        .get(index)
                        .cloned()
                        .ok_or(ArgoError::Unexpected { label, at })?,
                )
            }
            Wire::Str(key) => Value::String(self.string(key, label as usize)?),
            Wire::Bool => match label {
                0 => Value::Bool(false),
                1 => Value::Bool(true),
                _ => return Err(ArgoError::Unexpected { label, at }),
            },
            Wire::Array(item) => {
                let count =
                    usize::try_from(label).map_err(|_| ArgoError::Unexpected { label, at })?;
                let mut items = Vec::with_capacity(count.min(1024));
                for _ in 0..count {
                    items.push(self.value(item, at)?);
                }
                Value::Array(items)
            }
            Wire::Varint | Wire::Record(_) => unreachable!("unlabeled"),
        };
        Ok(Some(value))
    }

    fn unlabeled(&mut self, wire: Wire, at: &'static str) -> Result<Value, ArgoError> {
        match wire {
            Wire::Varint => Ok(Value::from(self.core.label()?)),
            Wire::Record(fields) => {
                let mut object = Map::new();
                for field in fields {
                    if let Some(value) = self.field(field)? {
                        object.insert(field.name.to_owned(), value);
                    }
                }
                Ok(Value::Object(object))
            }
            Wire::Str(_) | Wire::Bool | Wire::Array(_) => self
                .labeled(wire, at)?
                .ok_or(ArgoError::Unexpected { label: ABSENT, at }),
        }
    }
}

/// A GraphQL response's `data`, read with its wire schema; `Value::Null` when
/// the server sent none.
pub fn decode(message: &[u8], data: &Ty) -> Result<Value, ArgoError> {
    let mut bytes = Bytes::new(message);
    let header = bytes.bitset()?;
    if header & INLINE_EVERYTHING != 0 {
        return Err(ArgoError::Unsupported("InlineEverything"));
    }
    if header & HAS_USER_FLAGS != 0 {
        bytes.bitset()?;
    }
    let mut parts = Vec::new();
    while bytes.left() > 0 {
        let length = bytes.length("a block length")?;
        parts.push(bytes.take(length)?);
    }
    let core = parts.pop().ok_or(ArgoError::Truncated)?;
    let mut reader = Reader {
        core: Bytes::new(core),
        unclaimed: parts.into_iter(),
        blocks: HashMap::new(),
        null_terminated: header & NULL_TERMINATED_STRINGS != 0,
    };
    let data = reader.value(data, "data")?;
    // The response's `errors` and `extensions`: absent, or refused.
    for _ in 0..2 {
        if reader.core.label()? != ABSENT {
            return Err(ArgoError::ServerErrors);
        }
    }
    match reader.core.left() {
        0 => Ok(data),
        left => Err(ArgoError::Trailing(left)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PERSON: Ty = nullable(Wire::Record(&[
        field("id", nullable(Wire::Str("ID"))),
        field("name", nullable(Wire::Str("String"))),
        field(
            "tags",
            nullable(Wire::Array(&required(Wire::Str("String")))),
        ),
        field("age", nullable(Wire::Varint)),
        field("admin", nullable(Wire::Bool)),
        omittable("extra", nullable(Wire::Record(&[]))),
    ]));

    /// A message from its blocks and core.
    fn message(header: u8, parts: &[&[u8]]) -> Vec<u8> {
        let mut bytes = vec![header];
        for part in parts {
            bytes.push((part.len() as u8) << 1);
            bytes.extend_from_slice(part);
        }
        bytes
    }

    #[test]
    fn a_record_reads_its_fields_and_backreferences() {
        // id "7"; name "Ann"; tags ["x", <backref to "Ann">, "x" again]
        // (backreferences count per block); age 41; admin true; extra absent.
        let core = [
            0x00, 0x02, 0x06, 0x06, 0x02, 0x07, 0x09, 0x00, 0x52, 0x02, 0x03, 0x03, 0x03,
        ];
        let bytes = message(0x00, &[b"7", b"Annx", &core]);
        let decoded = decode(&bytes, &PERSON).expect("decodes");
        assert_eq!(
            decoded,
            json!({"id": "7", "name": "Ann", "tags": ["x", "Ann", "x"], "age": 41, "admin": true})
        );
    }

    #[test]
    fn nulls_stay_and_absent_fields_go() {
        let core = [0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x03, 0x03, 0x03];
        let decoded = decode(&message(0x00, &[&core]), &PERSON).expect("decodes");
        assert_eq!(
            decoded,
            json!({"id": null, "name": null, "tags": null, "age": null, "admin": null})
        );
    }

    #[test]
    fn a_schema_that_reads_too_little_is_caught() {
        let core = [0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x03, 0x03, 0x03, 0x00];
        assert_eq!(
            decode(&message(0x00, &[&core]), &PERSON),
            Err(ArgoError::Trailing(1))
        );
    }

    #[test]
    fn server_errors_and_inline_messages_are_refused() {
        let core = [0x01, 0x00, 0x03];
        assert_eq!(
            decode(&message(0x00, &[&core]), &PERSON),
            Err(ArgoError::ServerErrors)
        );
        assert_eq!(
            decode(&[0x02, 0x01, 0x03, 0x03], &PERSON),
            Err(ArgoError::Unsupported("InlineEverything"))
        );
    }

    #[test]
    fn a_short_message_is_truncated_not_a_panic() {
        assert_eq!(
            decode(&[0x00, 0x08, 0x00], &PERSON),
            Err(ArgoError::Truncated)
        );
        assert_eq!(decode(&[], &PERSON), Err(ArgoError::Truncated));
    }
}
