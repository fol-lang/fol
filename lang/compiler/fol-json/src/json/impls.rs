use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::{self, Display};
use std::hash::{BuildHasher, Hash};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use super::error::{Error, ErrorCode, Result, Unexpected};
use super::read::{Mode, Reader};
use super::value::{Map, Number, Value};
use super::write::Writer;
use super::{FromJson, FromJsonKey, ToJson, ToJsonKey};

/* ------------------------------------------------------------ serialization */

impl ToJson for bool {
    #[inline]
    fn to_json(&self, out: &mut Writer) {
        out.write_bool(*self);
    }

    fn to_value_direct(&self) -> Option<Value> {
        Some(Value::Bool(*self))
    }
}

macro_rules! to_json_unsigned {
    ($($ty:ty)*) => {$(
        impl ToJson for $ty {
            #[inline]
            fn to_json(&self, out: &mut Writer) {
                out.write_u64(*self as u64);
            }

            fn to_value_direct(&self) -> Option<Value> {
                Some(Value::Number(Number::from(*self as u64)))
            }
        }

        impl ToJsonKey for $ty {
            #[inline]
            fn to_json_key(&self, out: &mut Writer) {
                out.write_raw("\"");
                out.write_u64(*self as u64);
                out.write_raw("\"");
            }

            fn to_key_direct(&self) -> Option<String> {
                Some(self.to_string())
            }
        }
    )*};
}

macro_rules! to_json_signed {
    ($($ty:ty)*) => {$(
        impl ToJson for $ty {
            #[inline]
            fn to_json(&self, out: &mut Writer) {
                out.write_i64(*self as i64);
            }

            fn to_value_direct(&self) -> Option<Value> {
                Some(Value::Number(Number::from(*self as i64)))
            }
        }

        impl ToJsonKey for $ty {
            #[inline]
            fn to_json_key(&self, out: &mut Writer) {
                out.write_raw("\"");
                out.write_i64(*self as i64);
                out.write_raw("\"");
            }

            fn to_key_direct(&self) -> Option<String> {
                Some(self.to_string())
            }
        }
    )*};
}

to_json_unsigned!(u8 u16 u32 u64 usize);
to_json_signed!(i8 i16 i32 i64 isize);

impl ToJson for u128 {
    fn to_json(&self, out: &mut Writer) {
        out.write_u128(*self);
    }
}

impl ToJson for i128 {
    fn to_json(&self, out: &mut Writer) {
        out.write_i128(*self);
    }
}

impl ToJsonKey for u128 {
    fn to_json_key(&self, out: &mut Writer) {
        out.write_str(&self.to_string());
    }
}

impl ToJsonKey for i128 {
    fn to_json_key(&self, out: &mut Writer) {
        out.write_str(&self.to_string());
    }
}

fn float_value(value: f64) -> Option<Value> {
    Some(Number::from_f64(value).map_or(Value::Null, Value::Number))
}

impl ToJson for f32 {
    #[inline]
    fn to_json(&self, out: &mut Writer) {
        out.write_f32(*self);
    }

    fn to_value_direct(&self) -> Option<Value> {
        float_value(*self as f64)
    }
}

impl ToJson for f64 {
    #[inline]
    fn to_json(&self, out: &mut Writer) {
        out.write_f64(*self);
    }

    fn to_value_direct(&self) -> Option<Value> {
        float_value(*self)
    }
}

impl ToJsonKey for f32 {
    fn to_json_key(&self, out: &mut Writer) {
        if !self.is_finite() {
            out.fail(Error::syntax(ErrorCode::FloatKeyMustBeFinite, 0, 0));
            return;
        }
        let mut text = Vec::new();
        super::ryu::write_f32(*self, &mut text);
        out.write_str(&String::from_utf8_lossy(&text));
    }
}

impl ToJsonKey for f64 {
    fn to_json_key(&self, out: &mut Writer) {
        if !self.is_finite() {
            out.fail(Error::syntax(ErrorCode::FloatKeyMustBeFinite, 0, 0));
            return;
        }
        let mut text = Vec::new();
        super::ryu::write_f64(*self, &mut text);
        out.write_str(&String::from_utf8_lossy(&text));
    }
}

impl ToJsonKey for bool {
    fn to_json_key(&self, out: &mut Writer) {
        out.write_str(if *self { "true" } else { "false" });
    }
}

impl ToJson for char {
    fn to_json(&self, out: &mut Writer) {
        let mut buf = [0u8; 4];
        out.write_str(self.encode_utf8(&mut buf));
    }

    fn to_value_direct(&self) -> Option<Value> {
        Some(Value::String(self.to_string()))
    }
}

impl ToJsonKey for char {
    fn to_json_key(&self, out: &mut Writer) {
        self.to_json(out);
    }

    fn to_key_direct(&self) -> Option<String> {
        Some(self.to_string())
    }
}

impl ToJson for str {
    #[inline]
    fn to_json(&self, out: &mut Writer) {
        out.write_str(self);
    }

    fn to_value_direct(&self) -> Option<Value> {
        Some(Value::String(self.to_owned()))
    }
}

impl ToJsonKey for str {
    #[inline]
    fn to_json_key(&self, out: &mut Writer) {
        out.write_str(self);
    }

    fn to_key_direct(&self) -> Option<String> {
        Some(self.to_owned())
    }
}

impl ToJson for String {
    #[inline]
    fn to_json(&self, out: &mut Writer) {
        out.write_str(self);
    }

    fn to_value_direct(&self) -> Option<Value> {
        Some(Value::String(self.clone()))
    }
}

impl ToJsonKey for String {
    #[inline]
    fn to_json_key(&self, out: &mut Writer) {
        out.write_str(self);
    }

    fn to_key_direct(&self) -> Option<String> {
        Some(self.clone())
    }
}

impl ToJson for () {
    fn to_json(&self, out: &mut Writer) {
        out.write_null();
    }

    fn to_value_direct(&self) -> Option<Value> {
        Some(Value::Null)
    }
}

macro_rules! to_json_deref {
    ($($desc:ty),*) => {$(
        impl<T: ?Sized + ToJson> ToJson for $desc {
            #[inline]
            fn to_json(&self, out: &mut Writer) {
                (**self).to_json(out);
            }

            fn to_value_direct(&self) -> Option<Value> {
                (**self).to_value_direct()
            }
        }

        impl<T: ?Sized + ToJsonKey> ToJsonKey for $desc {
            #[inline]
            fn to_json_key(&self, out: &mut Writer) {
                (**self).to_json_key(out);
            }

            fn to_key_direct(&self) -> Option<String> {
                (**self).to_key_direct()
            }
        }
    )*};
}

to_json_deref!(&T, &mut T, Box<T>, Rc<T>, Arc<T>);

impl<T: ?Sized + ToOwned + ToJson> ToJson for Cow<'_, T> {
    fn to_json(&self, out: &mut Writer) {
        (**self).to_json(out);
    }

    fn to_value_direct(&self) -> Option<Value> {
        (**self).to_value_direct()
    }
}

impl<T: ?Sized + ToOwned + ToJsonKey> ToJsonKey for Cow<'_, T> {
    fn to_json_key(&self, out: &mut Writer) {
        (**self).to_json_key(out);
    }

    fn to_key_direct(&self) -> Option<String> {
        (**self).to_key_direct()
    }
}

impl<T: ToJson> ToJson for Option<T> {
    #[inline]
    fn to_json(&self, out: &mut Writer) {
        match self {
            Some(value) => value.to_json(out),
            None => out.write_null(),
        }
    }

    fn to_value_direct(&self) -> Option<Value> {
        match self {
            Some(value) => value.to_value_direct(),
            None => Some(Value::Null),
        }
    }
}

fn write_seq<'a, T: ToJson + 'a>(out: &mut Writer, items: impl IntoIterator<Item = &'a T>) {
    let mut state = out.begin_array();
    for item in items {
        out.element(&mut state, item);
    }
    out.end_array(state);
}

/// Array of converted items; gives up unless the first item converts directly.
fn seq_direct<'a, T: ToJson + 'a>(
    len: usize,
    items: impl IntoIterator<Item = &'a T>,
) -> Option<Value> {
    let mut items = items.into_iter();
    let mut out = Vec::new();
    if let Some(first) = items.next() {
        let first = first.to_value_direct()?;
        out.reserve_exact(len);
        out.push(first);
    }
    for item in items {
        out.push(super::__value_of(item)?);
    }
    Some(Value::Array(out))
}

impl<T: ToJson> ToJson for [T] {
    #[inline]
    fn to_json(&self, out: &mut Writer) {
        write_seq(out, self);
    }

    fn to_value_direct(&self) -> Option<Value> {
        seq_direct(self.len(), self)
    }
}

impl<T: ToJson, const N: usize> ToJson for [T; N] {
    fn to_json(&self, out: &mut Writer) {
        write_seq(out, self);
    }

    fn to_value_direct(&self) -> Option<Value> {
        seq_direct(N, self)
    }
}

impl<T: ToJson> ToJson for Vec<T> {
    #[inline]
    fn to_json(&self, out: &mut Writer) {
        write_seq(out, self);
    }

    fn to_value_direct(&self) -> Option<Value> {
        seq_direct(self.len(), self)
    }
}

impl<T: ToJson> ToJson for BTreeSet<T> {
    fn to_json(&self, out: &mut Writer) {
        write_seq(out, self);
    }

    fn to_value_direct(&self) -> Option<Value> {
        seq_direct(self.len(), self)
    }
}

impl<T: ToJson, S> ToJson for HashSet<T, S> {
    fn to_json(&self, out: &mut Writer) {
        write_seq(out, self);
    }

    fn to_value_direct(&self) -> Option<Value> {
        seq_direct(self.len(), self)
    }
}

fn write_map<'a, K: ?Sized + ToJsonKey + 'a, V: ?Sized + ToJson + 'a>(
    out: &mut Writer,
    entries: impl IntoIterator<Item = (&'a K, &'a V)>,
) {
    let mut state = out.begin_object();
    for (key, value) in entries {
        out.begin_key(&mut state);
        key.to_json_key(out);
        out.begin_value();
        value.to_json(out);
        out.end_value();
    }
    out.end_object(state);
}

/// Object of converted entries; gives up unless keys and the first value convert directly.
fn map_direct<'a, K: ToJsonKey + 'a, V: ToJson + 'a>(
    entries: impl IntoIterator<Item = (&'a K, &'a V)>,
) -> Option<Value> {
    let mut map = Map::new();
    let mut first = true;
    for (key, value) in entries {
        let key = key.to_key_direct()?;
        let value = if first {
            value.to_value_direct()?
        } else {
            super::__value_of(value)?
        };
        first = false;
        map.insert(key, value);
    }
    Some(Value::Object(map))
}

impl<K: ToJsonKey, V: ToJson> ToJson for BTreeMap<K, V> {
    fn to_json(&self, out: &mut Writer) {
        write_map(out, self);
    }

    fn to_value_direct(&self) -> Option<Value> {
        map_direct(self)
    }
}

impl<K: ToJsonKey, V: ToJson, S> ToJson for HashMap<K, V, S> {
    fn to_json(&self, out: &mut Writer) {
        write_map(out, self);
    }

    fn to_value_direct(&self) -> Option<Value> {
        map_direct(self)
    }
}

impl ToJson for Path {
    fn to_json(&self, out: &mut Writer) {
        match self.to_str() {
            Some(s) => out.write_str(s),
            None => out.fail(Error::custom("path contains invalid UTF-8 characters")),
        }
    }
}

impl ToJson for PathBuf {
    fn to_json(&self, out: &mut Writer) {
        self.as_path().to_json(out);
    }
}

macro_rules! to_json_tuple {
    ($($name:ident)+) => {
        impl<$($name: ToJson),+> ToJson for ($($name,)+) {
            #[allow(non_snake_case)]
            fn to_json(&self, out: &mut Writer) {
                let ($($name,)+) = self;
                let mut state = out.begin_array();
                $(out.element(&mut state, $name);)+
                out.end_array(state);
            }
        }
    };
}

to_json_tuple!(T0);
to_json_tuple!(T0 T1);
to_json_tuple!(T0 T1 T2);
to_json_tuple!(T0 T1 T2 T3);
to_json_tuple!(T0 T1 T2 T3 T4);
to_json_tuple!(T0 T1 T2 T3 T4 T5);
to_json_tuple!(T0 T1 T2 T3 T4 T5 T6);
to_json_tuple!(T0 T1 T2 T3 T4 T5 T6 T7);

/* ---------------------------------------------------------- deserialization */

impl FromJson for bool {
    #[inline]
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        input.read_bool()
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match value.as_bool() {
            Some(v) => Ok(v),
            None => text(value, content),
        }
    }
}

/// Reads `value` through its text, the fallback of every owned read.
fn text<T: FromJson>(value: Value, content: bool) -> Result<T> {
    super::__from_value_text(value, content, T::from_json)
}

macro_rules! from_json_unsigned {
    ($($ty:ident)*) => {$(
        impl FromJson for $ty {
            #[inline]
            fn from_json(input: &mut Reader<'_>) -> Result<Self> {
                input
                    .read_unsigned($ty::MAX as u64, stringify!($ty))
                    .map(|v| v as $ty)
            }

            fn from_value_owned(value: Value, content: bool) -> Result<Self> {
                match value.as_u64() {
                    Some(v) if v <= $ty::MAX as u64 => Ok(v as $ty),
                    _ => text(value, content),
                }
            }
        }

        impl FromJsonKey for $ty {
            fn from_json_key(input: &mut Reader<'_>) -> Result<Self> {
                input.numeric_key(&stringify!($ty), $ty::from_json)
            }
        }
    )*};
}

macro_rules! from_json_signed {
    ($($ty:ident)*) => {$(
        impl FromJson for $ty {
            #[inline]
            fn from_json(input: &mut Reader<'_>) -> Result<Self> {
                input
                    .read_signed($ty::MIN as i64, $ty::MAX as i64, stringify!($ty))
                    .map(|v| v as $ty)
            }

            fn from_value_owned(value: Value, content: bool) -> Result<Self> {
                match value.as_i64() {
                    Some(v) if ($ty::MIN as i64..=$ty::MAX as i64).contains(&v) => Ok(v as $ty),
                    _ => text(value, content),
                }
            }
        }

        impl FromJsonKey for $ty {
            fn from_json_key(input: &mut Reader<'_>) -> Result<Self> {
                input.numeric_key(&stringify!($ty), $ty::from_json)
            }
        }
    )*};
}

from_json_unsigned!(u8 u16 u32 u64 usize);
from_json_signed!(i8 i16 i32 i64 isize);

impl FromJson for u128 {
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        input.read_u128()
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match value.as_u64() {
            Some(v) if !content => Ok(v as u128),
            _ => text(value, content),
        }
    }
}

impl FromJson for i128 {
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        input.read_i128()
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match (value.as_u64(), value.as_i64()) {
            (Some(v), _) if !content => Ok(v as i128),
            (_, Some(v)) if !content => Ok(v as i128),
            _ => text(value, content),
        }
    }
}

impl FromJsonKey for u128 {
    fn from_json_key(input: &mut Reader<'_>) -> Result<Self> {
        input.numeric_key(&"u128", u128::from_json)
    }
}

impl FromJsonKey for i128 {
    fn from_json_key(input: &mut Reader<'_>) -> Result<Self> {
        input.numeric_key(&"i128", i128::from_json)
    }
}

impl FromJson for f64 {
    #[inline]
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        input.read_f64("f64")
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match value.as_f64() {
            Some(v) => Ok(v),
            None => text(value, content),
        }
    }
}

impl FromJson for f32 {
    #[inline]
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        input.read_f32()
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match (value.as_u64(), value.as_i64(), value.as_f64()) {
            (Some(v), _, _) => Ok(v as f32),
            (_, Some(v), _) => Ok(v as f32),
            (_, _, Some(v)) => Ok(super::read::narrow_f32(v)),
            _ => text(value, content),
        }
    }
}

impl FromJsonKey for f64 {
    fn from_json_key(input: &mut Reader<'_>) -> Result<Self> {
        input.numeric_key(&"f64", f64::from_json)
    }
}

impl FromJsonKey for f32 {
    fn from_json_key(input: &mut Reader<'_>) -> Result<Self> {
        input.numeric_key(&"f32", f32::from_json)
    }
}

impl FromJsonKey for bool {
    fn from_json_key(input: &mut Reader<'_>) -> Result<Self> {
        input.bool_key()
    }
}

impl FromJson for char {
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        let res = {
            let s = input.read_str(&"a character")?;
            let mut chars = s.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(c),
                _ => Err(Error::invalid_value(Unexpected::Str(s), &"a character")),
            }
        };
        res.map_err(|e| input.fix_position(e))
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        let single = value.as_str().and_then(|s| {
            let mut chars = s.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Some(c),
                _ => None,
            }
        });
        match single {
            Some(c) => Ok(c),
            None => text(value, content),
        }
    }
}

impl FromJsonKey for char {
    fn from_json_key(input: &mut Reader<'_>) -> Result<Self> {
        let res = {
            let s = input.string_key()?;
            let mut chars = s.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(c),
                _ => Err(Error::invalid_value(Unexpected::Str(s), &"a character")),
            }
        };
        res.map_err(|e| input.fix_position(e))
    }

    fn from_key_owned(key: String, content: bool) -> Result<Self> {
        let mut chars = key.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => Ok(c),
            _ => super::__key_from_text(&key, content, Self::from_json_key),
        }
    }
}

impl FromJson for String {
    #[inline]
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        input.read_str(&"a string").map(str::to_owned)
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match value.__into_string() {
            Ok(s) => Ok(s),
            Err(other) => text(other, content),
        }
    }
}

impl FromJsonKey for String {
    #[inline]
    fn from_json_key(input: &mut Reader<'_>) -> Result<Self> {
        input.string_key().map(str::to_owned)
    }

    fn from_key_owned(key: String, _content: bool) -> Result<Self> {
        Ok(key)
    }
}

impl FromJson for Box<str> {
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        input.read_str(&"a string").map(Box::from)
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match value.__into_string() {
            Ok(s) => Ok(s.into_boxed_str()),
            Err(other) => text(other, content),
        }
    }
}

impl FromJson for PathBuf {
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        input.read_str(&"path string").map(PathBuf::from)
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match value.__into_string() {
            Ok(s) => Ok(PathBuf::from(s)),
            Err(other) => text(other, content),
        }
    }
}

impl FromJson for () {
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        input.read_unit(&"unit")
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        if value.is_null() || (content && matches!(&value, Value::Object(map) if map.is_empty())) {
            Ok(())
        } else {
            text(value, content)
        }
    }
}

impl<T: FromJson> FromJson for Option<T> {
    #[inline]
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        if input.read_null()? {
            Ok(None)
        } else {
            T::from_json(input).map(Some)
        }
    }

    fn from_missing(_field: &'static str) -> Result<Self> {
        Ok(None)
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        if value.is_null() {
            Ok(None)
        } else {
            T::from_value_owned(value, content).map(Some)
        }
    }
}

macro_rules! from_json_wrapper {
    ($($wrapper:ident)*) => {$(
        impl<T: FromJson> FromJson for $wrapper<T> {
            #[inline]
            fn from_json(input: &mut Reader<'_>) -> Result<Self> {
                T::from_json(input).map($wrapper::new)
            }

            fn from_missing(field: &'static str) -> Result<Self> {
                T::from_missing(field).map($wrapper::new)
            }

            fn from_value_owned(value: Value, content: bool) -> Result<Self> {
                T::from_value_owned(value, content).map($wrapper::new)
            }
        }
    )*};
}

from_json_wrapper!(Box Rc Arc);

impl<'a, T> FromJson for Cow<'a, T>
where
    T: ?Sized + ToOwned,
    T::Owned: FromJson,
{
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        T::Owned::from_json(input).map(Cow::Owned)
    }

    fn from_missing(field: &'static str) -> Result<Self> {
        T::Owned::from_missing(field).map(Cow::Owned)
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        T::Owned::from_value_owned(value, content).map(Cow::Owned)
    }
}

/// Capacity preallocated for `len` known elements (at most 1 MiB).
fn cautious<T>(len: usize) -> usize {
    match std::mem::size_of::<T>() {
        0 => 0,
        size => len.min((1 << 20) / size),
    }
}

/// Fills `collection` from owned array items.
fn seq_from_value<T: FromJson, C>(
    items: Vec<Value>,
    content: bool,
    mut collection: C,
    mut push: impl FnMut(&mut C, T),
) -> Result<C> {
    for item in items {
        push(&mut collection, T::from_value_owned(item, content)?);
    }
    Ok(collection)
}

/// Fills `map` from owned object entries.
fn map_from_value<K: FromJsonKey, V: FromJson, C>(
    entries: Map<String, Value>,
    content: bool,
    mut map: C,
    mut insert: impl FnMut(&mut C, K, V),
) -> Result<C> {
    for (key, value) in entries {
        let key = K::from_key_owned(key, content)?;
        insert(&mut map, key, V::from_value_owned(value, content)?);
    }
    Ok(map)
}

fn read_seq<T: FromJson, C>(
    input: &mut Reader<'_>,
    mut push: impl FnMut(&mut C, T),
    mut collection: C,
) -> Result<C> {
    let mut it = input.begin_seq(&"a sequence")?;
    let res = (|| {
        while input.next_element(&mut it)? {
            push(&mut collection, T::from_json(input)?);
        }
        Ok(collection)
    })();
    input.end_seq(res, it)
}

/// Outside JSON text mode, trims capacity to the length (doubling from a 1 MiB preallocation).
fn fit_known_len<T>(input: &Reader<'_>, vec: &mut Vec<T>) {
    let size = std::mem::size_of::<T>();
    if input.mode() == Mode::Json || size == 0 || size > 1 << 20 {
        return;
    }
    let limit = (1 << 20) / size;
    let mut cap = limit.min(vec.len());
    while cap < vec.len() {
        cap *= 2;
    }
    if vec.capacity() > cap {
        vec.shrink_to(cap);
    }
}

impl<T: FromJson> FromJson for Vec<T> {
    #[inline]
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        let mut vec = read_seq(input, Vec::push, Vec::new())?;
        fit_known_len(input, &mut vec);
        Ok(vec)
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match value.__into_array() {
            Ok(items) => {
                let vec = Vec::with_capacity(cautious::<T>(items.len()));
                seq_from_value(items, content, vec, Vec::push)
            }
            Err(other) => text(other, content),
        }
    }
}

fn insert_set<T: Ord>(set: &mut BTreeSet<T>, v: T) {
    set.insert(v);
}

impl<T: FromJson + Ord> FromJson for BTreeSet<T> {
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        read_seq(input, insert_set, BTreeSet::new())
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match value.__into_array() {
            Ok(items) => seq_from_value(items, content, BTreeSet::new(), insert_set),
            Err(other) => text(other, content),
        }
    }
}

impl<T: FromJson + Eq + Hash, S: BuildHasher + Default> FromJson for HashSet<T, S> {
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        let mut set = read_seq(
            input,
            |set: &mut HashSet<T, S>, v| {
                set.insert(v);
            },
            HashSet::with_hasher(S::default()),
        )?;
        if input.mode() != Mode::Json {
            set.shrink_to_fit();
        }
        Ok(set)
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match value.__into_array() {
            Ok(items) => {
                let set =
                    HashSet::with_capacity_and_hasher(cautious::<T>(items.len()), S::default());
                seq_from_value(items, content, set, |set: &mut HashSet<T, S>, v| {
                    set.insert(v);
                })
            }
            Err(other) => text(other, content),
        }
    }
}

struct ArrayLen(usize);

impl Display for ArrayLen {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if self.0 == 0 {
            f.write_str("an empty array")
        } else {
            write!(f, "an array of length {}", self.0)
        }
    }
}

impl<T: FromJson, const N: usize> FromJson for [T; N] {
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        let exp = ArrayLen(N);
        let mut it = input.begin_seq(&exp)?;
        let res = (|| {
            let mut items = Vec::with_capacity(N);
            for index in 0..N {
                if !input.next_element(&mut it)? {
                    return Err(Error::invalid_length(index, &exp));
                }
                items.push(T::from_json(input)?);
            }
            Ok(items)
        })();
        let items = input.end_seq(res, it)?;
        match items.try_into() {
            Ok(array) => Ok(array),
            Err(_) => unreachable!(),
        }
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        if matches!(&value, Value::Array(items) if items.len() == N) {
            let items = value.__into_array().unwrap_or_default();
            let items = seq_from_value(items, content, Vec::with_capacity(N), Vec::push)?;
            match items.try_into() {
                Ok(array) => Ok(array),
                Err(_) => unreachable!(),
            }
        } else {
            text(value, content)
        }
    }
}

fn read_map<K: FromJsonKey, V: FromJson, C>(
    input: &mut Reader<'_>,
    mut insert: impl FnMut(&mut C, K, V),
    mut map: C,
) -> Result<C> {
    let mut it = input.begin_map(&"a map")?;
    let res = (|| {
        while input.has_key(&mut it)? {
            let key = K::from_json_key(input)?;
            input.colon()?;
            let value = V::from_json(input)?;
            insert(&mut map, key, value);
        }
        Ok(map)
    })();
    input.end_map(res)
}

fn insert_btree<K: Ord, V>(map: &mut BTreeMap<K, V>, k: K, v: V) {
    map.insert(k, v);
}

impl<K: FromJsonKey + Ord, V: FromJson> FromJson for BTreeMap<K, V> {
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        read_map(input, insert_btree, BTreeMap::new())
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match value.__into_object() {
            Ok(entries) => map_from_value(entries, content, BTreeMap::new(), insert_btree),
            Err(other) => text(other, content),
        }
    }
}

impl<K: FromJsonKey + Eq + Hash, V: FromJson, S: BuildHasher + Default> FromJson
    for HashMap<K, V, S>
{
    fn from_json(input: &mut Reader<'_>) -> Result<Self> {
        let mut map = read_map(
            input,
            |map: &mut HashMap<K, V, S>, k, v| {
                map.insert(k, v);
            },
            HashMap::with_hasher(S::default()),
        )?;
        if input.mode() != Mode::Json {
            map.shrink_to_fit();
        }
        Ok(map)
    }

    fn from_value_owned(value: Value, content: bool) -> Result<Self> {
        match value.__into_object() {
            Ok(entries) => {
                let map = HashMap::with_capacity_and_hasher(
                    cautious::<(K, V)>(entries.len()),
                    S::default(),
                );
                map_from_value(entries, content, map, |map: &mut HashMap<K, V, S>, k, v| {
                    map.insert(k, v);
                })
            }
            Err(other) => text(other, content),
        }
    }
}

struct TupleLen(usize);

impl Display for TupleLen {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "a tuple of size {}", self.0)
    }
}

macro_rules! from_json_tuple {
    ($len:literal => $($name:ident)+) => {
        impl<$($name: FromJson),+> FromJson for ($($name,)+) {
            #[allow(non_snake_case)]
            fn from_json(input: &mut Reader<'_>) -> Result<Self> {
                let exp = TupleLen($len);
                let mut it = input.begin_seq(&exp)?;
                let res = (|| {
                    let mut index = 0;
                    $(
                        if !input.next_element(&mut it)? {
                            return Err(Error::invalid_length(index, &exp));
                        }
                        let $name = $name::from_json(input)?;
                        index += 1;
                    )+
                    let _ = index;
                    Ok(($($name,)+))
                })();
                input.end_seq(res, it)
            }

            #[allow(non_snake_case)]
            fn from_value_owned(value: Value, content: bool) -> Result<Self> {
                if matches!(&value, Value::Array(items) if items.len() == $len) {
                    let mut items = value.__into_array().unwrap_or_default().into_iter();
                    $(let $name = $name::from_value_owned(items.next().unwrap_or_default(), content)?;)+
                    Ok(($($name,)+))
                } else {
                    text(value, content)
                }
            }
        }
    };
}

from_json_tuple!(1 => T0);
from_json_tuple!(2 => T0 T1);
from_json_tuple!(3 => T0 T1 T2);
from_json_tuple!(4 => T0 T1 T2 T3);
from_json_tuple!(5 => T0 T1 T2 T3 T4);
from_json_tuple!(6 => T0 T1 T2 T3 T4 T5);
from_json_tuple!(7 => T0 T1 T2 T3 T4 T5 T6);
from_json_tuple!(8 => T0 T1 T2 T3 T4 T5 T6 T7);
