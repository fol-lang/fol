//! JSON encoding and decoding built on the standard library only.

mod error;
mod impls;
mod macros;
mod raw;
mod read;
mod ryu;
mod value;
mod write;

#[cfg(test)]
mod tests;

use std::io;

pub use self::error::{Category, Error, Result, Unexpected};
#[doc(hidden)]
pub use self::error::{ErrorCode, ExpectedInSeq, WithLen};
pub use self::raw::{to_raw_value, RawValue};
pub use self::read::{Body, EnumForm, MapIter, Mark, Mode, Reader, SeqIter, StructForm};
pub use self::value::{Index, Map, Number, Value};
#[doc(hidden)]
pub use self::write::__plain;
pub use self::write::{Compound, Writer};

/// A type that can be written as JSON.
pub trait ToJson {
    fn to_json(&self, out: &mut Writer);

    /// Builds the [Value] directly; `None` makes [to_value] go through text.
    #[doc(hidden)]
    fn to_value_direct(&self) -> Option<Value> {
        None
    }
}

/// A type written as the members of an enclosing object (internally tagged newtype variants).
pub trait ToJsonFields {
    fn to_json_fields(&self, out: &mut Writer, state: &mut Compound);
}

/// A type that can be read from JSON.
pub trait FromJson: Sized {
    fn from_json(input: &mut Reader<'_>) -> Result<Self>;

    /// Value used when a struct field is absent.
    fn from_missing(field: &'static str) -> Result<Self> {
        Err(Error::missing_field(field))
    }

    /// Reads an owned [Value], by default through its text; `content` selects the semantics
    /// of buffered enum content.
    #[doc(hidden)]
    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        __from_value_text(value, content, Self::from_json)
    }
}

/// A type usable as an object key when writing.
pub trait ToJsonKey {
    fn to_json_key(&self, out: &mut Writer);

    /// The key as a [Value] map key; `None` makes [to_value] go through text.
    #[doc(hidden)]
    fn to_key_direct(&self) -> Option<String> {
        None
    }
}

/// A type usable as an object key when reading.
pub trait FromJsonKey: Sized {
    fn from_json_key(input: &mut Reader<'_>) -> Result<Self>;

    /// Reads an owned [Value] map key, by default through its text.
    #[doc(hidden)]
    fn from_key_owned(key: String, content: bool) -> Result<Self> {
        __key_from_text(&key, content, Self::from_json_key)
    }
}

// Serialization to bytes, strings or an `io::Write`, compact or pretty.
#[inline]
pub fn to_vec<T: ?Sized + ToJson>(value: &T) -> Result<Vec<u8>> {
    let mut out = Writer::new();
    value.to_json(&mut out);
    out.finish()
}

#[inline]
pub fn to_vec_pretty<T: ?Sized + ToJson>(value: &T) -> Result<Vec<u8>> {
    let mut out = Writer::pretty();
    value.to_json(&mut out);
    out.finish()
}

#[inline]
pub fn to_string<T: ?Sized + ToJson>(value: &T) -> Result<String> {
    to_vec(value).map(into_string)
}

#[inline]
pub fn to_string_pretty<T: ?Sized + ToJson>(value: &T) -> Result<String> {
    to_vec_pretty(value).map(into_string)
}

#[allow(unsafe_code)]
fn into_string(bytes: Vec<u8>) -> String {
    // SAFETY: the writer only appends ASCII and the bytes of `&str` values.
    unsafe { String::from_utf8_unchecked(bytes) }
}

pub fn to_writer<W: io::Write, T: ?Sized + ToJson>(mut writer: W, value: &T) -> Result<()> {
    let bytes = to_vec(value)?;
    writer.write_all(&bytes).map_err(Error::io)
}

pub fn to_writer_pretty<W: io::Write, T: ?Sized + ToJson>(mut writer: W, value: &T) -> Result<()> {
    let bytes = to_vec_pretty(value)?;
    writer.write_all(&bytes).map_err(Error::io)
}

/// Converts any [ToJson] type into a [Value].
pub fn to_value<T: ToJson>(value: T) -> Result<Value> {
    if let Some(direct) = value.to_value_direct() {
        return Ok(direct);
    }
    __value_via_text(|out| value.to_json(out))
}

/// Builds a [Value] from the text that `write` produces.
#[doc(hidden)]
pub fn __value_via_text(write: impl FnOnce(&mut Writer)) -> Result<Value> {
    let mut out = Writer::for_value();
    write(&mut out);
    let bytes = out.finish()?;
    Reader::for_to_value(&bytes).read_value()
}

/// Direct conversion when the type has one, else through text; `None` on error.
#[doc(hidden)]
pub fn __value_of<T: ?Sized + ToJson>(value: &T) -> Option<Value> {
    match value.to_value_direct() {
        Some(direct) => Some(direct),
        None => __value_via_text(|out| value.to_json(out)).ok(),
    }
}

/// Deserializes an instance of `T` from a [Value].
pub fn from_value<T: FromJson>(value: Value) -> Result<T> {
    T::from_value_owned(value, false)
}

/// Reads `value` with `read` from its compact text.
#[doc(hidden)]
pub fn __from_value_text<T>(
    value: Value,
    content: bool,
    read: impl FnOnce(&mut Reader<'_>) -> Result<T>,
) -> Result<T> {
    let mut out = Writer::new();
    value::write_owned(value, &mut out);
    let bytes = out.finish()?;
    read(&mut Reader::for_value_part(&bytes, content))
}

/// Reads the map key `key` with `read` from its text.
#[doc(hidden)]
pub fn __key_from_text<K>(
    key: &str,
    content: bool,
    read: impl FnOnce(&mut Reader<'_>) -> Result<K>,
) -> Result<K> {
    let mut out = Writer::new();
    out.write_str(key);
    let bytes = out.finish()?;
    read(&mut Reader::for_value_part(&bytes, content))
}

// Deserialization from bytes, text or an `io::Read` (read to the end first).
pub fn from_slice<T: FromJson>(v: &[u8]) -> Result<T> {
    let mut input = Reader::from_slice(v);
    let value = T::from_json(&mut input)?;
    input.end()?;
    Ok(value)
}

pub fn from_str<T: FromJson>(s: &str) -> Result<T> {
    let mut input = Reader::from_str(s);
    let value = T::from_json(&mut input)?;
    input.end()?;
    Ok(value)
}

pub fn from_reader<R: io::Read, T: FromJson>(mut reader: R) -> Result<T> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).map_err(Error::io)?;
    from_slice(&bytes)
}
