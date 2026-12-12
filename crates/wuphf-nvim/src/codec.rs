//! msgpack-RPC framing: values read off a byte stream one at a time, and the
//! three message shapes (`[0, id, method, params]` request, `[1, id, error,
//! result]` response, `[2, method, params]` notification).

use rmpv::Value;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt};

#[derive(Debug, Error)]
pub enum CodecError {
    #[error("malformed msgpack: {0}")]
    Decode(#[from] rmpv::decode::Error),
    #[error("not a msgpack-RPC message: {0}")]
    Shape(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// A message from the peer.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Request {
        id: u64,
        method: String,
        params: Vec<Value>,
    },
    Notification {
        method: String,
        params: Vec<Value>,
    },
    /// A response to something we sent as a request. The sidecar sends none,
    /// so these are ignored.
    Response {
        id: u64,
    },
}

impl Incoming {
    pub fn decode(value: Value) -> Result<Self, CodecError> {
        let shape = || CodecError::Shape(value.to_string());
        let Value::Array(parts) = &value else {
            return Err(shape());
        };
        let kind = parts.first().and_then(Value::as_u64).ok_or_else(shape)?;
        let params = |index: usize| match parts.get(index) {
            Some(Value::Array(params)) => Ok(params.clone()),
            Some(Value::Nil) | None => Ok(Vec::new()),
            Some(_) => Err(shape()),
        };
        let string = |index: usize| {
            parts
                .get(index)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(shape)
        };
        match (kind, parts.len()) {
            (0, 4) => Ok(Self::Request {
                id: parts[1].as_u64().ok_or_else(shape)?,
                method: string(2)?,
                params: params(3)?,
            }),
            (1, 4) => Ok(Self::Response {
                id: parts[1].as_u64().ok_or_else(shape)?,
            }),
            (2, 3) => Ok(Self::Notification {
                method: string(1)?,
                params: params(2)?,
            }),
            _ => Err(shape()),
        }
    }
}

/// `[1, id, error, result]`: exactly one of error and result is nil.
pub fn response(id: u64, result: Result<Value, String>) -> Value {
    let (error, result) = match result {
        Ok(result) => (Value::Nil, result),
        Err(error) => (Value::from(error), Value::Nil),
    };
    Value::Array(vec![Value::from(1), Value::from(id), error, result])
}

/// `[2, method, params]`.
pub fn notification(method: &str, params: Vec<Value>) -> Value {
    Value::Array(vec![
        Value::from(2),
        Value::from(method),
        Value::Array(params),
    ])
}

pub fn encode(value: &Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    rmpv::encode::write_value(&mut bytes, value).expect("writing to a Vec cannot fail");
    bytes
}

/// Reads whole msgpack values off a byte stream, however the bytes arrive.
pub struct FrameReader<R> {
    reader: R,
    buffer: Vec<u8>,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            buffer: Vec::new(),
        }
    }

    /// The next value, or `None` at the end of the stream.
    pub async fn next(&mut self) -> Result<Option<Value>, CodecError> {
        loop {
            if !self.buffer.is_empty() {
                let mut cursor = std::io::Cursor::new(self.buffer.as_slice());
                match rmpv::decode::read_value(&mut cursor) {
                    Ok(value) => {
                        let used = cursor.position() as usize;
                        self.buffer.drain(..used);
                        return Ok(Some(value));
                    }
                    Err(error) if is_truncated(&error) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            let mut chunk = [0u8; 8192];
            let read = self.reader.read(&mut chunk).await?;
            if read == 0 {
                return if self.buffer.is_empty() {
                    Ok(None)
                } else {
                    Err(CodecError::Io(std::io::ErrorKind::UnexpectedEof.into()))
                };
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }
}

fn is_truncated(error: &rmpv::decode::Error) -> bool {
    use rmpv::decode::Error;
    match error {
        Error::InvalidMarkerRead(io) | Error::InvalidDataRead(io) => {
            io.kind() == std::io::ErrorKind::UnexpectedEof
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_the_three_shapes() {
        let request = Value::Array(vec![
            0.into(),
            7.into(),
            "hello".into(),
            Value::Array(vec![]),
        ]);
        assert_eq!(
            Incoming::decode(request).unwrap(),
            Incoming::Request {
                id: 7,
                method: "hello".into(),
                params: vec![]
            }
        );
        let notification = notification("call", vec![1.into()]);
        assert_eq!(
            Incoming::decode(notification).unwrap(),
            Incoming::Notification {
                method: "call".into(),
                params: vec![1.into()]
            }
        );
        let reply = response(3, Ok(Value::Nil));
        assert_eq!(
            Incoming::decode(reply).unwrap(),
            Incoming::Response { id: 3 }
        );
        assert!(Incoming::decode(Value::from("nope")).is_err());
        assert!(Incoming::decode(Value::Array(vec![9.into(), 1.into(), 2.into()])).is_err());
    }

    #[test]
    fn responses_carry_either_an_error_or_a_result() {
        assert_eq!(
            response(1, Err("boom".into())),
            Value::Array(vec![1.into(), 1.into(), "boom".into(), Value::Nil])
        );
        assert_eq!(
            response(2, Ok("ok".into())),
            Value::Array(vec![1.into(), 2.into(), Value::Nil, "ok".into()])
        );
    }

    #[tokio::test]
    async fn reads_values_split_and_joined_across_reads() {
        let first = encode(&notification("a", vec!["x".repeat(20_000).into()]));
        let second = encode(&notification("b", vec![]));
        let mut bytes = first.clone();
        bytes.extend(&second);
        let (mut writer, reader) = tokio::io::duplex(64);
        let feeder = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            for piece in bytes.chunks(1000) {
                writer.write_all(piece).await.unwrap();
            }
        });
        let mut frames = FrameReader::new(reader);
        let a = frames.next().await.unwrap().unwrap();
        let b = frames.next().await.unwrap().unwrap();
        feeder.await.unwrap();
        assert!(
            matches!(Incoming::decode(a).unwrap(), Incoming::Notification { method, .. } if method == "a")
        );
        assert!(
            matches!(Incoming::decode(b).unwrap(), Incoming::Notification { method, .. } if method == "b")
        );
        assert!(frames.next().await.unwrap().is_none());
    }
}
