use std::fmt::{self, Debug, Display};

use super::error::Result;
use super::read::Reader;
use super::write::Writer;
use super::{FromJson, ToJson};

/// Unparsed JSON text, kept byte for byte.
#[derive(Clone)]
pub struct RawValue {
    json: Box<str>,
}

impl RawValue {
    /// The exact JSON text.
    pub fn get(&self) -> &str {
        &self.json
    }

    /// Validates `json` as one JSON value; surrounding whitespace is dropped.
    pub fn from_string(json: String) -> Result<Box<RawValue>> {
        let trimmed = {
            let mut input = Reader::from_str(&json);
            let raw = input.read_raw()?;
            input.end()?;
            if raw.len() < json.len() {
                Some(Box::<str>::from(raw))
            } else {
                None
            }
        };
        Ok(Box::new(RawValue {
            json: trimmed.unwrap_or_else(|| json.into_boxed_str()),
        }))
    }
}

/// Serializes `value` to compact text wrapped as a [RawValue].
pub fn to_raw_value<T: ?Sized + ToJson>(value: &T) -> Result<Box<RawValue>> {
    let json = super::to_string(value)?;
    Ok(Box::new(RawValue {
        json: json.into_boxed_str(),
    }))
}

impl Debug for RawValue {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_tuple("RawValue")
            .field(&format_args!("{}", &self.json))
            .finish()
    }
}

impl Display for RawValue {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.json)
    }
}

impl ToJson for RawValue {
    fn to_json(&self, out: &mut Writer) {
        out.write_raw(&self.json);
    }
}

impl FromJson for RawValue {
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        Ok(RawValue {
            json: input.read_raw()?.into(),
        })
    }
}
