//! Runtime trait contracts for backend-generated aggregate types.
//!
//! Backend-generated Rust code is expected to:
//!
//! 1. define native `struct`/`enum` shapes for lowered records and entries
//! 2. implement [`FolRecord`] or [`FolEntry`] on those generated types
//! 3. forward display/echo hooks through [`render_record`] or [`render_entry`]
//!
//! Minimal pattern:
//!
//! ```no_run
//! use fol_runtime::memo::{
//!     render_record, FolEchoFormat, FolInt, FolNamedValue, FolRecord,
//! };
//!
//! struct Point {
//!     x: FolInt,
//!     y: FolInt,
//! }
//!
//! impl FolRecord for Point {
//!     fn fol_record_name(&self) -> &'static str {
//!         "Point"
//!     }
//!
//!     fn fol_record_fields(&self) -> Vec<FolNamedValue> {
//!         vec![
//!             FolNamedValue::new("x", self.x.to_string()),
//!             FolNamedValue::new("y", self.y.to_string()),
//!         ]
//!     }
//! }
//!
//! impl FolEchoFormat for Point {
//!     fn fol_echo_format(&self) -> String {
//!         render_record(self)
//!     }
//! }
//!
//! let point = Point { x: 3, y: 7 };
//! assert_eq!(point.fol_echo_format(), "Point { x: 3, y: 7 }");
//! ```

use crate::{
    containers::FolArray,
    memo::{FolMap, FolSeq, FolSet, FolStr, FolVec},
    shell::{FolError, FolOption},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolNamedValue {
    name: &'static str,
    rendered_value: String,
}

impl FolNamedValue {
    pub fn new(name: &'static str, rendered_value: impl Into<String>) -> Self {
        Self {
            name,
            rendered_value: rendered_value.into(),
        }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn rendered_value(&self) -> &str {
        &self.rendered_value
    }
}

pub trait FolRecord {
    fn fol_record_name(&self) -> &'static str;

    fn fol_record_fields(&self) -> Vec<FolNamedValue>;
}

pub trait FolEntry {
    fn fol_entry_name(&self) -> &'static str;

    fn fol_entry_variant_name(&self) -> &'static str;

    fn fol_entry_fields(&self) -> Vec<FolNamedValue>;
}

pub trait FolEchoFormat {
    fn fol_echo_format(&self) -> String;

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.fol_echo_format())
    }
}

pub struct FolEchoDisplay<'a, T: FolEchoFormat + ?Sized>(pub &'a T);

impl<T: FolEchoFormat + ?Sized> std::fmt::Display for FolEchoDisplay<'_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fol_echo_fmt(f)
    }
}

pub fn render_echo<T: FolEchoFormat + ?Sized>(value: &T) -> String {
    value.fol_echo_format()
}

fn join_named_values(values: &[FolNamedValue]) -> String {
    values
        .iter()
        .map(|value| format!("{}: {}", value.name(), value.rendered_value()))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn render_record<T: FolRecord>(value: &T) -> String {
    let fields = value.fol_record_fields();
    format!(
        "{} {{ {} }}",
        value.fol_record_name(),
        join_named_values(&fields)
    )
}

pub fn render_record_debug<T: FolRecord>(value: &T) -> String {
    render_record(value)
}

pub fn render_entry<T: FolEntry>(value: &T) -> String {
    let fields = value.fol_entry_fields();
    if fields.is_empty() {
        format!(
            "{}.{}",
            value.fol_entry_name(),
            value.fol_entry_variant_name()
        )
    } else {
        format!(
            "{}.{} {{ {} }}",
            value.fol_entry_name(),
            value.fol_entry_variant_name(),
            join_named_values(&fields)
        )
    }
}

pub fn render_entry_debug<T: FolEntry>(value: &T) -> String {
    render_entry(value)
}

fn join_echo<I>(items: I) -> String
where
    I: IntoIterator<Item = String>,
{
    items.into_iter().collect::<Vec<_>>().join(", ")
}

/// Every scalar width FOL can spell, not only the defaults.
///
/// `int` is `i64` and `flt` is `f64`, so those two were enough for a record
/// whose fields all took the default width. A field written `int[32]` lowers
/// to `i32`, which had no impl -- and since a record's echo rendering is
/// generated unconditionally, *declaring* such a record failed to compile,
/// with no ABI or echo call anywhere in the program.
macro_rules! echo_via_display {
    ($($ty:ty),* $(,)?) => {
        $(
            impl FolEchoFormat for $ty {
                fn fol_echo_format(&self) -> String {
                    self.to_string()
                }

                fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    std::fmt::Display::fmt(self, f)
                }
            }
        )*
    };
}

echo_via_display!(i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize, f32, f64);

impl FolEchoFormat for bool {
    fn fol_echo_format(&self) -> String {
        self.to_string()
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl FolEchoFormat for char {
    fn fol_echo_format(&self) -> String {
        self.to_string()
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl FolEchoFormat for FolStr {
    fn fol_echo_format(&self) -> String {
        self.to_string()
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<T: FolEchoFormat + ?Sized> FolEchoFormat for Box<T> {
    fn fol_echo_format(&self) -> String {
        render_echo(self.as_ref())
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.as_ref().fol_echo_fmt(f)
    }
}

impl<T: FolEchoFormat + ?Sized> FolEchoFormat for std::rc::Rc<T> {
    fn fol_echo_format(&self) -> String {
        render_echo(self.as_ref())
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.as_ref().fol_echo_fmt(f)
    }
}

impl<T: ?Sized> FolEchoFormat for std::rc::Weak<T> {
    fn fol_echo_format(&self) -> String {
        "weak".to_string()
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("weak")
    }
}

impl<T: ?Sized> FolEchoFormat for std::sync::Weak<T> {
    fn fol_echo_format(&self) -> String {
        "weak".to_string()
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("weak")
    }
}

impl<T: ?Sized> FolEchoFormat for *mut T {
    fn fol_echo_format(&self) -> String {
        "<foreign pointer>".to_string()
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<foreign pointer>")
    }
}

impl<T: ?Sized> FolEchoFormat for *const T {
    fn fol_echo_format(&self) -> String {
        "<foreign pointer>".to_string()
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<foreign pointer>")
    }
}

fn fmt_echo_list<'a, T: FolEchoFormat + 'a>(
    f: &mut std::fmt::Formatter<'_>,
    items: impl IntoIterator<Item = &'a T>,
) -> std::fmt::Result {
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            f.write_str(", ")?;
        }
        item.fol_echo_fmt(f)?;
    }
    Ok(())
}

impl<T: FolEchoFormat, const N: usize> FolEchoFormat for FolArray<T, N> {
    fn fol_echo_format(&self) -> String {
        format!("arr[{}]", join_echo(self.iter().map(render_echo)))
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("arr[")?;
        fmt_echo_list(f, self.iter())?;
        f.write_str("]")
    }
}

impl<T: FolEchoFormat> FolEchoFormat for FolVec<T> {
    fn fol_echo_format(&self) -> String {
        format!(
            "vec[{}]",
            join_echo(self.as_slice().iter().map(render_echo))
        )
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("vec[")?;
        fmt_echo_list(f, self.as_slice().iter())?;
        f.write_str("]")
    }
}

impl<T: FolEchoFormat> FolEchoFormat for FolSeq<T> {
    fn fol_echo_format(&self) -> String {
        format!(
            "seq[{}]",
            join_echo(self.as_slice().iter().map(render_echo))
        )
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("seq[")?;
        fmt_echo_list(f, self.as_slice().iter())?;
        f.write_str("]")
    }
}

impl<T: FolEchoFormat + Ord> FolEchoFormat for FolSet<T> {
    fn fol_echo_format(&self) -> String {
        format!(
            "set{{{}}}",
            join_echo(self.as_set().iter().map(render_echo))
        )
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("set{")?;
        fmt_echo_list(f, self.as_set().iter())?;
        f.write_str("}")
    }
}

impl<K: FolEchoFormat + Ord, V: FolEchoFormat> FolEchoFormat for FolMap<K, V> {
    fn fol_echo_format(&self) -> String {
        format!(
            "map{{{}}}",
            join_echo(self.as_map().iter().map(|(key, value)| format!(
                "{}: {}",
                render_echo(key),
                render_echo(value)
            )))
        )
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("map{")?;
        for (index, (key, value)) in self.as_map().iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            key.fol_echo_fmt(f)?;
            f.write_str(": ")?;
            value.fol_echo_fmt(f)?;
        }
        f.write_str("}")
    }
}

impl<T: FolEchoFormat> FolEchoFormat for FolOption<T> {
    fn fol_echo_format(&self) -> String {
        match self {
            FolOption::Some(value) => format!("some({})", render_echo(value)),
            FolOption::Nil => "nil".to_string(),
        }
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FolOption::Some(value) => {
                f.write_str("some(")?;
                value.fol_echo_fmt(f)?;
                f.write_str(")")
            }
            FolOption::Nil => f.write_str("nil"),
        }
    }
}

impl<T: FolEchoFormat> FolEchoFormat for FolError<T> {
    fn fol_echo_format(&self) -> String {
        if self.is_nil() {
            "nil".to_string()
        } else {
            format!("err({})", render_echo(self.as_ref()))
        }
    }

    fn fol_echo_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_nil() {
            f.write_str("nil")
        } else {
            f.write_str("err(")?;
            self.as_ref().fol_echo_fmt(f)?;
            f.write_str(")")
        }
    }
}

pub fn module_name() -> &'static str {
    "aggregate"
}

#[cfg(test)]
mod tests {
    use super::{
        render_echo, render_entry, render_entry_debug, render_record, render_record_debug,
        FolEchoFormat, FolEntry, FolNamedValue, FolRecord,
    };

    /// Every width a FOL scalar can be written at renders.
    ///
    /// A record's echo rendering is generated for its declaration, not for a
    /// call, so a missing impl made *declaring* `rec = { value: int[32] }` a
    /// compile error in generated Rust -- with no echo anywhere in the FOL
    /// program. Only `i64`/`f64` were covered, which is exactly the set a
    /// default-width record uses.
    #[test]
    fn every_scalar_width_renders() {
        assert_eq!(FolEchoFormat::fol_echo_format(&-1i8), "-1");
        assert_eq!(FolEchoFormat::fol_echo_format(&-2i16), "-2");
        assert_eq!(FolEchoFormat::fol_echo_format(&-3i32), "-3");
        assert_eq!(FolEchoFormat::fol_echo_format(&-4i64), "-4");
        assert_eq!(FolEchoFormat::fol_echo_format(&5u8), "5");
        assert_eq!(FolEchoFormat::fol_echo_format(&6u16), "6");
        assert_eq!(FolEchoFormat::fol_echo_format(&7u32), "7");
        assert_eq!(FolEchoFormat::fol_echo_format(&8u64), "8");
        assert_eq!(FolEchoFormat::fol_echo_format(&1.5f32), "1.5");
        assert_eq!(FolEchoFormat::fol_echo_format(&2.5f64), "2.5");
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct DemoPoint {
        x: i64,
        y: i64,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum DemoStatus {
        Ok { count: i64 },
        Err { label: &'static str },
        Empty,
    }

    impl FolRecord for DemoPoint {
        fn fol_record_name(&self) -> &'static str {
            "Point"
        }

        fn fol_record_fields(&self) -> Vec<FolNamedValue> {
            vec![
                FolNamedValue::new("x", self.x.to_string()),
                FolNamedValue::new("y", self.y.to_string()),
            ]
        }
    }

    impl FolEchoFormat for DemoPoint {
        fn fol_echo_format(&self) -> String {
            render_record(self)
        }
    }

    #[test]
    fn record_trait_contract_preserves_backend_authored_field_order() {
        let point = DemoPoint { x: 3, y: 7 };
        let fields = point.fol_record_fields();

        assert_eq!(point.fol_record_name(), "Point");
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].name(), "x");
        assert_eq!(fields[0].rendered_value(), "3");
        assert_eq!(fields[1].name(), "y");
        assert_eq!(fields[1].rendered_value(), "7");
    }

    impl FolEntry for DemoStatus {
        fn fol_entry_name(&self) -> &'static str {
            "Status"
        }

        fn fol_entry_variant_name(&self) -> &'static str {
            match self {
                Self::Ok { .. } => "Ok",
                Self::Err { .. } => "Err",
                Self::Empty => "Empty",
            }
        }

        fn fol_entry_fields(&self) -> Vec<FolNamedValue> {
            match self {
                Self::Ok { count } => vec![FolNamedValue::new("count", count.to_string())],
                Self::Err { label } => vec![FolNamedValue::new("label", label.to_string())],
                Self::Empty => Vec::new(),
            }
        }
    }

    impl FolEchoFormat for DemoStatus {
        fn fol_echo_format(&self) -> String {
            render_entry(self)
        }
    }

    #[test]
    fn entry_trait_contract_preserves_variant_name_and_payload_shape() {
        let ok = DemoStatus::Ok { count: 7 };
        let err = DemoStatus::Err { label: "bad-input" };

        let ok_fields = ok.fol_entry_fields();
        let err_fields = err.fol_entry_fields();

        assert_eq!(ok.fol_entry_name(), "Status");
        assert_eq!(ok.fol_entry_variant_name(), "Ok");
        assert_eq!(ok_fields, vec![FolNamedValue::new("count", "7")]);

        assert_eq!(err.fol_entry_name(), "Status");
        assert_eq!(err.fol_entry_variant_name(), "Err");
        assert_eq!(err_fields, vec![FolNamedValue::new("label", "bad-input")]);
    }

    #[test]
    fn aggregate_render_helpers_freeze_record_and_entry_shapes() {
        let point = DemoPoint { x: 3, y: 7 };
        let ok = DemoStatus::Ok { count: 7 };
        let empty = DemoStatus::Empty;

        assert_eq!(render_record(&point), "Point { x: 3, y: 7 }");
        assert_eq!(render_record_debug(&point), "Point { x: 3, y: 7 }");
        assert_eq!(render_entry(&ok), "Status.Ok { count: 7 }");
        assert_eq!(render_entry_debug(&ok), "Status.Ok { count: 7 }");
        assert_eq!(render_entry(&empty), "Status.Empty");
    }

    #[test]
    fn aggregate_traits_integrate_with_echo_formatting() {
        let point = DemoPoint { x: 1, y: 2 };
        let ok = DemoStatus::Ok { count: 9 };

        assert_eq!(render_echo(&point), "Point { x: 1, y: 2 }");
        assert_eq!(render_echo(&ok), "Status.Ok { count: 9 }");
    }

    #[test]
    fn model_module_example_shapes_show_backend_authorship_pattern() {
        use crate::memo::{
            render_entry, render_record, FolEchoFormat, FolEntry, FolInt, FolNamedValue, FolRecord,
        };

        struct ExamplePoint {
            x: FolInt,
            y: FolInt,
        }

        impl FolRecord for ExamplePoint {
            fn fol_record_name(&self) -> &'static str {
                "Point"
            }

            fn fol_record_fields(&self) -> Vec<FolNamedValue> {
                vec![
                    FolNamedValue::new("x", self.x.to_string()),
                    FolNamedValue::new("y", self.y.to_string()),
                ]
            }
        }

        impl FolEchoFormat for ExamplePoint {
            fn fol_echo_format(&self) -> String {
                render_record(self)
            }
        }

        enum ExampleStatus {
            Ok { count: FolInt },
        }

        impl FolEntry for ExampleStatus {
            fn fol_entry_name(&self) -> &'static str {
                "Status"
            }

            fn fol_entry_variant_name(&self) -> &'static str {
                "Ok"
            }

            fn fol_entry_fields(&self) -> Vec<FolNamedValue> {
                match self {
                    Self::Ok { count } => vec![FolNamedValue::new("count", count.to_string())],
                }
            }
        }

        impl FolEchoFormat for ExampleStatus {
            fn fol_echo_format(&self) -> String {
                render_entry(self)
            }
        }

        let point = ExamplePoint { x: 4, y: 9 };
        let status = ExampleStatus::Ok { count: 2 };

        assert_eq!(point.fol_echo_format(), "Point { x: 4, y: 9 }");
        assert_eq!(status.fol_echo_format(), "Status.Ok { count: 2 }");
    }
}
