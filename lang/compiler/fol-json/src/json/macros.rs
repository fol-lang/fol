//! Port of serde_json (MIT OR Apache-2.0, Copyright David Tolnay).

/// Builds a [Value](crate::json::Value) from JSON-like syntax; interpolated
/// expressions are converted with `to_value`.
///
/// ```ignore
/// let id = 7;
/// let v = json!({ "id": id, "tags": ["a", "b"], "extra": null });
/// assert_eq!(v["id"], 7);
/// ```
#[macro_export]
macro_rules! json {
    ($($json:tt)+) => {
        $crate::__json_internal!($($json)+)
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_internal {
    (@array [$($elems:expr,)*]) => {
        ::std::vec![$($elems,)*]
    };
    (@array [$($elems:expr),*]) => {
        ::std::vec![$($elems),*]
    };
    (@array [$($elems:expr,)*] null $($rest:tt)*) => {
        $crate::__json_internal!(@array [$($elems,)* $crate::__json_internal!(null)] $($rest)*)
    };
    (@array [$($elems:expr,)*] true $($rest:tt)*) => {
        $crate::__json_internal!(@array [$($elems,)* $crate::__json_internal!(true)] $($rest)*)
    };
    (@array [$($elems:expr,)*] false $($rest:tt)*) => {
        $crate::__json_internal!(@array [$($elems,)* $crate::__json_internal!(false)] $($rest)*)
    };
    (@array [$($elems:expr,)*] [$($array:tt)*] $($rest:tt)*) => {
        $crate::__json_internal!(@array [$($elems,)* $crate::__json_internal!([$($array)*])] $($rest)*)
    };
    (@array [$($elems:expr,)*] {$($map:tt)*} $($rest:tt)*) => {
        $crate::__json_internal!(@array [$($elems,)* $crate::__json_internal!({$($map)*})] $($rest)*)
    };
    (@array [$($elems:expr,)*] $next:expr, $($rest:tt)*) => {
        $crate::__json_internal!(@array [$($elems,)* $crate::__json_internal!($next),] $($rest)*)
    };
    (@array [$($elems:expr,)*] $last:expr) => {
        $crate::__json_internal!(@array [$($elems,)* $crate::__json_internal!($last)])
    };
    (@array [$($elems:expr),*] , $($rest:tt)*) => {
        $crate::__json_internal!(@array [$($elems,)*] $($rest)*)
    };
    (@array [$($elems:expr),*] $unexpected:tt $($rest:tt)*) => {
        $crate::__json_unexpected!($unexpected)
    };

    (@object $object:ident () () ()) => {};
    (@object $object:ident [$($key:tt)+] ($value:expr) , $($rest:tt)*) => {
        let _ = $object.insert(($($key)+).into(), $value);
        $crate::__json_internal!(@object $object () ($($rest)*) ($($rest)*));
    };
    (@object $object:ident [$($key:tt)+] ($value:expr) $unexpected:tt $($rest:tt)*) => {
        $crate::__json_unexpected!($unexpected);
    };
    (@object $object:ident [$($key:tt)+] ($value:expr)) => {
        let _ = $object.insert(($($key)+).into(), $value);
    };
    (@object $object:ident ($($key:tt)+) (: null $($rest:tt)*) $copy:tt) => {
        $crate::__json_internal!(@object $object [$($key)+] ($crate::__json_internal!(null)) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: true $($rest:tt)*) $copy:tt) => {
        $crate::__json_internal!(@object $object [$($key)+] ($crate::__json_internal!(true)) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: false $($rest:tt)*) $copy:tt) => {
        $crate::__json_internal!(@object $object [$($key)+] ($crate::__json_internal!(false)) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: [$($array:tt)*] $($rest:tt)*) $copy:tt) => {
        $crate::__json_internal!(@object $object [$($key)+] ($crate::__json_internal!([$($array)*])) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: {$($map:tt)*} $($rest:tt)*) $copy:tt) => {
        $crate::__json_internal!(@object $object [$($key)+] ($crate::__json_internal!({$($map)*})) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: $value:expr , $($rest:tt)*) $copy:tt) => {
        $crate::__json_internal!(@object $object [$($key)+] ($crate::__json_internal!($value)) , $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: $value:expr) $copy:tt) => {
        $crate::__json_internal!(@object $object [$($key)+] ($crate::__json_internal!($value)));
    };
    (@object $object:ident ($($key:tt)+) (:) $copy:tt) => {
        $crate::__json_internal!();
    };
    (@object $object:ident ($($key:tt)+) () $copy:tt) => {
        $crate::__json_internal!();
    };
    (@object $object:ident () (: $($rest:tt)*) ($colon:tt $($copy:tt)*)) => {
        $crate::__json_unexpected!($colon);
    };
    (@object $object:ident ($($key:tt)*) (, $($rest:tt)*) ($comma:tt $($copy:tt)*)) => {
        $crate::__json_unexpected!($comma);
    };
    (@object $object:ident () (($key:expr) : $($rest:tt)*) $copy:tt) => {
        $crate::__json_internal!(@object $object ($key) (: $($rest)*) (: $($rest)*));
    };
    (@object $object:ident ($($key:tt)*) (: $($unexpected:tt)+) $copy:tt) => {
        $crate::__json_expect_expr_comma!($($unexpected)+);
    };
    (@object $object:ident ($($key:tt)*) ($tt:tt $($rest:tt)*) $copy:tt) => {
        $crate::__json_internal!(@object $object ($($key)* $tt) ($($rest)*) ($($rest)*));
    };

    (null) => {
        $crate::json::Value::Null
    };
    (true) => {
        $crate::json::Value::Bool(true)
    };
    (false) => {
        $crate::json::Value::Bool(false)
    };
    ([]) => {
        $crate::json::Value::Array(::std::vec![])
    };
    ([ $($tt:tt)+ ]) => {
        $crate::json::Value::Array($crate::__json_internal!(@array [] $($tt)+))
    };
    ({}) => {
        $crate::json::Value::Object($crate::json::Map::new())
    };
    ({ $($tt:tt)+ }) => {
        $crate::json::Value::Object({
            let mut object = $crate::json::Map::new();
            $crate::__json_internal!(@object object () ($($tt)+) ($($tt)+));
            object
        })
    };
    ($other:expr) => {
        $crate::json::to_value(&$other).unwrap()
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_unexpected {
    () => {};
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_expect_expr_comma {
    ($e:expr , $($tt:tt)*) => {};
}

/// Implements [ToJson](crate::json::ToJson) and [FromJson](crate::json::FromJson)
/// for a struct declared elsewhere.
///
/// Each field is listed as `rust_name: "json_name"` with optional
/// `[default]`, `[default = path]`, `[skip_if = path]`, `[with = module]`.
/// Container options: `#[deny_unknown_fields]`, `#[transparent]`,
/// `#[ser_only]`, `#[de_only]`. Generics: `Name<'a, T> where [T: Bound]`.
/// Tuple structs are written `Name(_, _)`, unit structs `Name`.
///
/// ```ignore
/// pub struct Point { pub x: i64, pub label: Option<String> }
/// json_struct! {
///     #[deny_unknown_fields]
///     Point { x: "x", label: "label" [default, skip_if = Option::is_none] }
/// }
/// ```
#[macro_export]
macro_rules! json_struct {
    ($(#[$o:ident])* $name:ident $(<$($g:tt),*>)? $(where [$($wc:tt)*])? { $($body:tt)* }) => {
        $crate::__json_struct!(@route [$($o)*] [$($o)*] $name [$($($g),*)?] [$($($wc)*)?] { $($body)* });
    };
    ($(#[$o:ident])* $name:ident $(<$($g:tt),*>)? $(where [$($wc:tt)*])? ( $($body:tt)* )) => {
        $crate::__json_struct!(@route [$($o)*] [$($o)*] $name [$($($g),*)?] [$($($wc)*)?] ( $($body)* ));
    };
    ($(#[$o:ident])* $name:ident $(<$($g:tt),*>)? $(where [$($wc:tt)*])?) => {
        $crate::__json_struct!(@route [$($o)*] [$($o)*] $name [$($($g),*)?] [$($($wc)*)?]);
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_struct {
    (@route [transparent $($rest:ident)*] [$($o:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] ( _ $(,)? )) => {
        $crate::__json_struct!(@wrap [$($o)*] $name [$($g)*] [$($wc)*] true (0) ($name));
    };
    (@route [transparent $($rest:ident)*] [$($o:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] { $field:ident $(,)? }) => {
        $crate::__json_struct!(@wrap [$($o)*] $name [$($g)*] [$($wc)*] true ($field) (|v| $name { $field: v }));
    };
    (@route [$other:ident $($rest:ident)*] $($tail:tt)*) => {
        $crate::__json_struct!(@route [$($rest)*] $($tail)*);
    };
    (@route [] [$($o:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {
        $crate::__json_struct!(@named [$($o)*] $name [$($g)*] [$($wc)*] [$($field : $json [$($($fopt)*)?]),*]);
    };
    (@route [] [$($o:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] ( _ $(,)? )) => {
        $crate::__json_struct!(@wrap [$($o)*] $name [$($g)*] [$($wc)*] false (0) ($name));
    };
    (@route [] [$($o:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] ( $($u:tt)* )) => {
        $crate::__json_zip!(
            [__json_struct!(@tuple [$($o)*] $name [$($g)*] [$($wc)*])]
            [] [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($u)*
        );
    };
    (@route [] [$($o:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*]) => {
        $crate::__json_emit! { ser [$($o)*]
            impl<$($g)*> $crate::json::ToJson for $name<$($g)*> where Self: Sized, $($wc)* {
                fn to_json(&self, out: &mut $crate::json::Writer) {
                    out.write_null();
                }

                fn to_value_direct(&self) -> ::core::option::Option<$crate::json::Value> {
                    ::core::option::Option::Some($crate::json::Value::Null)
                }
            }
        }
        $crate::__json_emit! { de [$($o)*]
            impl<$($g)*> $crate::json::FromJson for $name<$($g)*> where Self: Sized, $($wc)* {
                fn from_json(input: &mut $crate::json::Reader<'_>) -> $crate::json::Result<Self> {
                    input.read_unit(&concat!("unit struct ", stringify!($name)))?;
                    Ok($name)
                }
            }
        }
    };

    (@named [$($o:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] [$($field:ident : $json:literal [$($fopt:tt)*]),*]) => {
        $crate::__json_emit! { ser [$($o)*]
            impl<$($g)*> $crate::json::ToJson for $name<$($g)*> where Self: Sized, $($wc)* {
                #[allow(unused_mut)]
                fn to_json(&self, out: &mut $crate::json::Writer) {
                    let mut state = out.begin_object();
                    $($crate::__json_write_field!(out, &mut state, &self.$field, $json, [$($fopt)*]);)*
                    out.end_object(state);
                }

                #[allow(unused_mut)]
                fn to_value_direct(&self) -> ::core::option::Option<$crate::json::Value> {
                    let mut map = $crate::json::Map::new();
                    $($crate::__json_direct_field!(map, &self.$field, $json, [$($fopt)*]);)*
                    ::core::option::Option::Some($crate::json::Value::Object(map))
                }
            }

            impl<$($g)*> $crate::json::ToJsonFields for $name<$($g)*> where Self: Sized, $($wc)* {
                #[allow(unused_variables)]
                fn to_json_fields(&self, out: &mut $crate::json::Writer, state: &mut $crate::json::Compound) {
                    $($crate::__json_write_field!(out, state, &self.$field, $json, [$($fopt)*]);)*
                }
            }
        }
        $crate::__json_emit! { de [$($o)*]
            impl<$($g)*> $crate::json::FromJson for $name<$($g)*> where Self: Sized, $($wc)* {
                fn from_json(input: &mut $crate::json::Reader<'_>) -> $crate::json::Result<Self> {
                    let form = input.begin_struct(&concat!("struct ", stringify!($name)))?;
                    $crate::__json_fields!(
                        input, form, $name, concat!("struct ", stringify!($name)),
                        $crate::__json_has!(@deny $($o)*), [$($field : $json [$($fopt)*]),*]
                    )
                }

                #[allow(unused_mut, unused_variables)]
                fn from_value_owned(value: $crate::json::Value, content: bool) -> $crate::json::Result<Self> {
                    match value.__into_object() {
                        ::core::result::Result::Ok(map) => $crate::__json_value_fields!(
                            map, content, $name, $crate::__json_has!(@deny $($o)*), [$($field : $json [$($fopt)*]),*]
                        ),
                        ::core::result::Result::Err(other) => $crate::json::__from_value_text(other, content, <Self as $crate::json::FromJson>::from_json),
                    }
                }
            }
        }
    };

    (@wrap [$($o:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] $transparent:tt ($access:tt) ($($ctor:tt)*)) => {
        $crate::__json_emit! { ser [$($o)*]
            impl<$($g)*> $crate::json::ToJson for $name<$($g)*> where Self: Sized, $($wc)* {
                fn to_json(&self, out: &mut $crate::json::Writer) {
                    $crate::json::ToJson::to_json(&self.$access, out);
                }

                fn to_value_direct(&self) -> ::core::option::Option<$crate::json::Value> {
                    $crate::json::ToJson::to_value_direct(&self.$access)
                }
            }
        }
        $crate::__json_emit! { de [$($o)*]
            impl<$($g)*> $crate::json::FromJson for $name<$($g)*> where Self: Sized, $($wc)* {
                fn from_json(input: &mut $crate::json::Reader<'_>) -> $crate::json::Result<Self> {
                    $crate::json::FromJson::from_json(input).map($($ctor)*)
                }

                fn from_missing(field: &'static str) -> $crate::json::Result<Self> {
                    if $transparent {
                        $crate::json::FromJson::from_missing(field).map($($ctor)*)
                    } else {
                        Err($crate::json::Error::missing_field(field))
                    }
                }

                fn from_value_owned(value: $crate::json::Value, content: bool) -> $crate::json::Result<Self> {
                    $crate::json::FromJson::from_value_owned(value, content).map($($ctor)*)
                }
            }
        }
    };

    (@tuple [$($o:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] [$($t:ident)*]) => {
        $crate::__json_emit! { ser [$($o)*]
            impl<$($g)*> $crate::json::ToJson for $name<$($g)*> where Self: Sized, $($wc)* {
                fn to_json(&self, out: &mut $crate::json::Writer) {
                    let $name($($t),*) = self;
                    let mut state = out.begin_array();
                    $(out.element(&mut state, $t);)*
                    out.end_array(state);
                }

                fn to_value_direct(&self) -> ::core::option::Option<$crate::json::Value> {
                    let $name($($t),*) = self;
                    $crate::__json_direct_variant!(@untagged_tuple [$($t)*])
                }
            }
        }
        $crate::__json_emit! { de [$($o)*]
            impl<$($g)*> $crate::json::FromJson for $name<$($g)*> where Self: Sized, $($wc)* {
                fn from_json(input: &mut $crate::json::Reader<'_>) -> $crate::json::Result<Self> {
                    let mut it = input.begin_seq(&concat!("tuple struct ", stringify!($name)))?;
                    let res = $crate::__json_tuple_read!(input, it, concat!("tuple struct ", stringify!($name)), $name, [$($t)*]);
                    input.end_seq(res, it)
                }

                fn from_value_owned(value: $crate::json::Value, content: bool) -> $crate::json::Result<Self> {
                    if ::core::matches!(&value, $crate::json::Value::Array(items) if items.len() == [$(stringify!($t)),*].len()) {
                        let items = value.__into_array().unwrap_or_default();
                        $crate::__json_value_tuple!(items, content, $name, [$($t)*])
                    } else {
                        $crate::json::__from_value_text(value, content, <Self as $crate::json::FromJson>::from_json)
                    }
                }
            }
        }
    };
}

/// Implements [ToJson](crate::json::ToJson) and [FromJson](crate::json::FromJson)
/// for an enum declared elsewhere.
///
/// Variants are `Name: "json_name"` (unit), `Name: "json_name" (_)` (newtype),
/// `Name: "json_name" (_, _)` (tuple) or `Name: "json_name" { field: "json", .. }`
/// (struct, same field options as [json_struct]). Representation: externally tagged
/// by default; `#[tag = "kind"]` internally tagged; `#[tag = "t"] #[content = "c"]`
/// adjacently tagged; `#[untagged]`. The tag attributes come first, then
/// `#[deny_unknown_fields]`, `#[ser_only]`, `#[de_only]`.
/// Unit-only externally tagged enums also work as map keys.
///
/// ```ignore
/// pub enum Shape { Dot, Circle { radius: u32 } }
/// json_enum! {
///     #[tag = "kind"] #[deny_unknown_fields]
///     Shape { Dot: "dot", Circle: "circle" { radius: "radius" } }
/// }
/// ```
#[macro_export]
macro_rules! json_enum {
    ($(#[$o:ident $(= $ov:literal)?])* $name:ident $(<$($g:tt),*>)? $(where [$($wc:tt)*])? { $($variants:tt)* }) => {
        $crate::__json_enum!(@opts [$($o $(= $ov)?)*] [] [] [] $name [$($($g),*)?] [$($($wc)*)?] { $($variants)* });
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_enum {
    (@opts [tag = $t:literal $($rest:tt)*] $tag:tt $content:tt $flags:tt $($tail:tt)*) => {
        $crate::__json_enum!(@opts [$($rest)*] [$t] $content $flags $($tail)*);
    };
    (@opts [content = $c:literal $($rest:tt)*] $tag:tt $content:tt $flags:tt $($tail:tt)*) => {
        $crate::__json_enum!(@opts [$($rest)*] $tag [$c] $flags $($tail)*);
    };
    (@opts [$f:ident $($rest:tt)*] $tag:tt $content:tt [$($flags:ident)*] $($tail:tt)*) => {
        $crate::__json_enum!(@opts [$($rest)*] $tag $content [$($flags)* $f] $($tail)*);
    };
    (@opts [] $tag:tt $content:tt [$($flags:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] { $($var:ident : $vname:literal $(( $($tup:tt)* ))? $({ $($st:tt)* })?),* $(,)? }) => {
        $crate::__json_enum!(@repr $tag $content [$($flags)*] [$($flags)*] $name [$($g)*] [$($wc)*] [$($var $vname [$(( $($tup)* ))? $({ $($st)* })?])*]);
    };
    (@repr [$t:literal] [] $scan:tt $($tail:tt)*) => {
        $crate::__json_enum!(@internal $t $($tail)*);
    };
    (@repr [$t:literal] [$c:literal] $scan:tt $($tail:tt)*) => {
        $crate::__json_enum!(@adjacent $t $c $($tail)*);
    };
    (@repr [] [] [untagged $($rest:ident)*] $($tail:tt)*) => {
        $crate::__json_enum!(@untagged $($tail)*);
    };
    (@repr [] [] [$other:ident $($rest:ident)*] $($tail:tt)*) => {
        $crate::__json_enum!(@repr [] [] [$($rest)*] $($tail)*);
    };
    (@repr [] [] [] $($tail:tt)*) => {
        $crate::__json_enum!(@external $($tail)*);
        $crate::__json_enum!(@keys $($tail)*);
    };

    (@keys [$($flags:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] [$($var:ident $vname:literal [])*]) => {
        $crate::__json_emit! { ser [$($flags)*]
            impl<$($g)*> $crate::json::ToJsonKey for $name<$($g)*> where Self: Sized, $($wc)* {
                fn to_json_key(&self, out: &mut $crate::json::Writer) {
                    $crate::json::ToJson::to_json(self, out);
                }

                fn to_key_direct(&self) -> ::core::option::Option<::std::string::String> {
                    $crate::json::ToJson::to_value_direct(self)?.__into_string().ok()
                }
            }
        }
        $crate::__json_emit! { de [$($flags)*]
            impl<$($g)*> $crate::json::FromJsonKey for $name<$($g)*> where Self: Sized, $($wc)* {
                fn from_json_key(input: &mut $crate::json::Reader<'_>) -> $crate::json::Result<Self> {
                    $crate::json::FromJson::from_json(input)
                }

                fn from_key_owned(key: ::std::string::String, content: bool) -> $crate::json::Result<Self> {
                    $(
                        if key == $vname {
                            return Ok(Self::$var);
                        }
                    )*
                    $crate::json::__key_from_text(&key, content, <Self as $crate::json::FromJsonKey>::from_json_key)
                }
            }
        }
    };
    (@keys $($tail:tt)*) => {};

    (@external [$($flags:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] [$($var:ident $vname:literal [$($payload:tt)?])*]) => {
        $crate::__json_emit! { ser [$($flags)*]
            impl<$($g)*> $crate::json::ToJson for $name<$($g)*> where Self: Sized, $($wc)* {
                fn to_json(&self, out: &mut $crate::json::Writer) {
                    match self {
                        $(
                            $crate::__json_pat!([Self::$var] [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?)
                                => $crate::__json_ser_variant!(@external out, $vname, [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?),
                        )*
                    }
                }

                fn to_value_direct(&self) -> ::core::option::Option<$crate::json::Value> {
                    match self {
                        $(
                            $crate::__json_pat!([Self::$var] [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?)
                                => $crate::__json_direct_variant!(@external $vname, [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?),
                        )*
                    }
                }
            }
        }
        $crate::__json_emit! { de [$($flags)*]
            impl<$($g)*> $crate::json::FromJson for $name<$($g)*> where Self: Sized, $($wc)* {
                #[allow(unused_assignments)]
                fn from_json(input: &mut $crate::json::Reader<'_>) -> $crate::json::Result<Self> {
                    const VARIANTS: &[&str] = &[$($vname),*];
                    const _DENY: bool = $crate::__json_has!(@deny $($flags)*);
                    let (index, form) = input.begin_enum(VARIANTS)?;
                    let mut k = 0usize;
                    let value = 'found: {
                        $(
                            if index == k {
                                break 'found $crate::__json_de_variant!(
                                    @external input, form, _DENY, $name, $var,
                                    [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?
                                );
                            }
                            k += 1;
                        )*
                        unreachable!()
                    };
                    input.end_enum(form)?;
                    Ok(value)
                }

                #[allow(unused_assignments, unused_variables)]
                fn from_value_owned(value: $crate::json::Value, content: bool) -> $crate::json::Result<Self> {
                    const _DENY: bool = $crate::__json_has!(@deny $($flags)*);
                    let index: ::core::option::Option<usize> = 'find: {
                        let (name, payload) = match &value {
                            $crate::json::Value::String(name) => (name.as_str(), ::core::option::Option::None),
                            $crate::json::Value::Object(map) if map.len() == 1 => match map.iter().next() {
                                ::core::option::Option::Some((name, payload)) => (name.as_str(), ::core::option::Option::Some(payload)),
                                ::core::option::Option::None => break 'find ::core::option::Option::None,
                            },
                            _ => break 'find ::core::option::Option::None,
                        };
                        let mut k = 0usize;
                        $(
                            if name == $vname {
                                let fits = $crate::__json_value_variant!(
                                    @external_ok payload, [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?
                                );
                                break 'find if fits { ::core::option::Option::Some(k) } else { ::core::option::Option::None };
                            }
                            k += 1;
                        )*
                        ::core::option::Option::None
                    };
                    let index = match index {
                        ::core::option::Option::Some(index) => index,
                        ::core::option::Option::None => {
                            return $crate::json::__from_value_text(value, content, <Self as $crate::json::FromJson>::from_json);
                        }
                    };
                    let payload = match value.__into_object() {
                        ::core::result::Result::Ok(map) => map.into_iter().next().map(|(_, payload)| payload),
                        ::core::result::Result::Err(_) => ::core::option::Option::None,
                    };
                    let mut k = 0usize;
                    $(
                        if index == k {
                            return $crate::__json_value_variant!(
                                @external payload, content, _DENY, $var,
                                [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?
                            );
                        }
                        k += 1;
                    )*
                    unreachable!()
                }
            }
        }
    };

    (@internal $tag:literal [$($flags:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] [$($var:ident $vname:literal [$($payload:tt)?])*]) => {
        $crate::__json_emit! { ser [$($flags)*]
            impl<$($g)*> $crate::json::ToJson for $name<$($g)*> where Self: Sized, $($wc)* {
                fn to_json(&self, out: &mut $crate::json::Writer) {
                    match self {
                        $(
                            $crate::__json_pat!([Self::$var] [__t0] $($payload)?)
                                => $crate::__json_ser_variant!(@internal out, $tag, $vname, [__t0] $($payload)?),
                        )*
                    }
                }

                fn to_value_direct(&self) -> ::core::option::Option<$crate::json::Value> {
                    match self {
                        $(
                            $crate::__json_pat!([Self::$var] [__t0] $($payload)?)
                                => $crate::__json_direct_variant!(@internal $tag, $vname, [__t0] $($payload)?),
                        )*
                    }
                }
            }
        }
        $crate::__json_emit! { de [$($flags)*]
            impl<$($g)*> $crate::json::FromJson for $name<$($g)*> where Self: Sized, $($wc)* {
                #[allow(unused_assignments)]
                fn from_json(input: &mut $crate::json::Reader<'_>) -> $crate::json::Result<Self> {
                    const VARIANTS: &[&str] = &[$($vname),*];
                    const NEWTYPE: &[bool] = &[$($crate::__json_is_newtype!($($payload)?)),*];
                    const _DENY: bool = $crate::__json_has!(@deny $($flags)*);
                    input.tagged(
                        $tag,
                        VARIANTS,
                        NEWTYPE,
                        &concat!("internally tagged enum ", stringify!($name)),
                        |input, index, body| {
                            let mut k = 0usize;
                            $(
                                if index == k {
                                    return $crate::__json_de_variant!(
                                        @internal input, body, _DENY, $name, $var, $($payload)?
                                    );
                                }
                                k += 1;
                            )*
                            unreachable!()
                        },
                    )
                }

                #[allow(unused_assignments, unused_mut, unused_variables)]
                fn from_value_owned(value: $crate::json::Value, content: bool) -> $crate::json::Result<Self> {
                    const VARIANTS: &[&str] = &[$($vname),*];
                    const _DENY: bool = $crate::__json_has!(@deny $($flags)*);
                    let index = match &value {
                        $crate::json::Value::Object(map) => match map.get($tag) {
                            ::core::option::Option::Some($crate::json::Value::String(name)) => {
                                VARIANTS.iter().position(|v| *v == name.as_str())
                            }
                            _ => ::core::option::Option::None,
                        },
                        _ => ::core::option::Option::None,
                    };
                    let (index, mut map) = match index {
                        ::core::option::Option::Some(index) => match value.__into_object() {
                            ::core::result::Result::Ok(map) => (index, map),
                            ::core::result::Result::Err(other) => {
                                return $crate::json::__from_value_text(other, content, <Self as $crate::json::FromJson>::from_json);
                            }
                        },
                        ::core::option::Option::None => {
                            return $crate::json::__from_value_text(value, content, <Self as $crate::json::FromJson>::from_json);
                        }
                    };
                    map.remove($tag);
                    let mut k = 0usize;
                    $(
                        if index == k {
                            return $crate::__json_value_variant!(@internal map, _DENY, $var, $($payload)?);
                        }
                        k += 1;
                    )*
                    unreachable!()
                }
            }
        }
    };

    (@adjacent$tag:literal $content:literal [$($flags:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] [$($var:ident $vname:literal [$($payload:tt)?])*]) => {
        $crate::__json_emit! { ser [$($flags)*]
            impl<$($g)*> $crate::json::ToJson for $name<$($g)*> where Self: Sized, $($wc)* {
                fn to_json(&self, out: &mut $crate::json::Writer) {
                    match self {
                        $(
                            $crate::__json_pat!([Self::$var] [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?)
                                => $crate::__json_ser_variant!(@adjacent out, $tag, $content, $vname, [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?),
                        )*
                    }
                }

                fn to_value_direct(&self) -> ::core::option::Option<$crate::json::Value> {
                    match self {
                        $(
                            $crate::__json_pat!([Self::$var] [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?)
                                => $crate::__json_direct_variant!(@adjacent $tag, $content, $vname, [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?),
                        )*
                    }
                }
            }
        }
        $crate::__json_emit! { de [$($flags)*]
            impl<$($g)*> $crate::json::FromJson for $name<$($g)*> where Self: Sized, $($wc)* {
                #[allow(unused_assignments)]
                fn from_json(input: &mut $crate::json::Reader<'_>) -> $crate::json::Result<Self> {
                    const VARIANTS: &[&str] = &[$($vname),*];
                    const _DENY: bool = $crate::__json_has!(@deny $($flags)*);
                    input.adjacent(
                        $tag,
                        $content,
                        VARIANTS,
                        _DENY,
                        &concat!("adjacently tagged enum ", stringify!($name)),
                        |index| {
                            let mut k = 0usize;
                            $(
                                if index == k {
                                    return $crate::__json_de_variant!(@missing $content, $var, $($payload)?);
                                }
                                k += 1;
                            )*
                            unreachable!()
                        },
                        |input, index| {
                            let mut k = 0usize;
                            $(
                                if index == k {
                                    return $crate::__json_de_variant!(
                                        @untagged input, _DENY, $name, $var,
                                        [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?
                                    );
                                }
                                k += 1;
                            )*
                            unreachable!()
                        },
                    )
                }

                #[allow(unused_assignments, unused_mut, unused_variables)]
                fn from_value_owned(value: $crate::json::Value, content: bool) -> $crate::json::Result<Self> {
                    const _DENY: bool = $crate::__json_has!(@deny $($flags)*);
                    let index: ::core::option::Option<usize> = 'find: {
                        let map = match &value {
                            $crate::json::Value::Object(map) => map,
                            _ => break 'find ::core::option::Option::None,
                        };
                        if _DENY && map.keys().any(|key| key.as_str() != $tag && key.as_str() != $content) {
                            break 'find ::core::option::Option::None;
                        }
                        let name = match map.get($tag) {
                            ::core::option::Option::Some($crate::json::Value::String(name)) => name.as_str(),
                            _ => break 'find ::core::option::Option::None,
                        };
                        let body = map.get($content);
                        let mut k = 0usize;
                        $(
                            if name == $vname {
                                let fits = $crate::__json_value_variant!(
                                    @adjacent_ok body, [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?
                                );
                                break 'find if fits { ::core::option::Option::Some(k) } else { ::core::option::Option::None };
                            }
                            k += 1;
                        )*
                        ::core::option::Option::None
                    };
                    let (index, mut map) = match index {
                        ::core::option::Option::Some(index) => match value.__into_object() {
                            ::core::result::Result::Ok(map) => (index, map),
                            ::core::result::Result::Err(other) => {
                                return $crate::json::__from_value_text(other, content, <Self as $crate::json::FromJson>::from_json);
                            }
                        },
                        ::core::option::Option::None => {
                            return $crate::json::__from_value_text(value, content, <Self as $crate::json::FromJson>::from_json);
                        }
                    };
                    let body = map.remove($content);
                    let mode = content || $content < $tag;
                    let mut k = 0usize;
                    $(
                        if index == k {
                            return $crate::__json_value_variant!(
                                @adjacent body, mode, $content, _DENY, $var,
                                [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?
                            );
                        }
                        k += 1;
                    )*
                    unreachable!()
                }
            }
        }
    };

    (@untagged[$($flags:ident)*] $name:ident [$($g:tt)*] [$($wc:tt)*] [$($var:ident $vname:literal [$($payload:tt)?])*]) => {
        $crate::__json_emit! { ser [$($flags)*]
            impl<$($g)*> $crate::json::ToJson for $name<$($g)*> where Self: Sized, $($wc)* {
                fn to_json(&self, out: &mut $crate::json::Writer) {
                    match self {
                        $(
                            $crate::__json_pat!([Self::$var] [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?)
                                => $crate::__json_ser_variant!(@untagged out, [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?),
                        )*
                    }
                }

                fn to_value_direct(&self) -> ::core::option::Option<$crate::json::Value> {
                    match self {
                        $(
                            $crate::__json_pat!([Self::$var] [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?)
                                => $crate::__json_direct_variant!(@untagged [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?),
                        )*
                    }
                }
            }
        }
        $crate::__json_emit! { de [$($flags)*]
            impl<$($g)*> $crate::json::FromJson for $name<$($g)*> where Self: Sized, $($wc)* {
                fn from_json(input: &mut $crate::json::Reader<'_>) -> $crate::json::Result<Self> {
                    const _DENY: bool = $crate::__json_has!(@deny $($flags)*);
                    let span = input.untagged_begin()?;
                    $(
                        if let Some(value) = input.untagged_try(span, |input| {
                            $crate::__json_de_variant!(
                                @untagged input, _DENY, $name, $var,
                                [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?
                            )
                        }) {
                            return Ok(value);
                        }
                    )*
                    input.untagged_fail(span, concat!("data did not match any variant of untagged enum ", stringify!($name)))
                }

                #[allow(unused_variables)]
                fn from_value_owned(value: $crate::json::Value, _content: bool) -> $crate::json::Result<Self> {
                    const _DENY: bool = $crate::__json_has!(@deny $($flags)*);
                    $(
                        $crate::__json_value_variant!(
                            @untagged value, _DENY, $var,
                            [__t0 __t1 __t2 __t3 __t4 __t5 __t6 __t7 __t8 __t9 __t10 __t11] $($payload)?
                        );
                    )*
                    Err($crate::json::Error::custom(concat!(
                        "data did not match any variant of untagged enum ",
                        stringify!($name)
                    )))
                }
            }
        }
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_is_newtype {
    (( _ $(,)? )) => {
        true
    };
    ($($other:tt)*) => {
        false
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_pat {
    ([$($path:tt)*] [$($t:ident)*]) => {
        $($path)*
    };
    ([$($path:tt)*] [$($t:ident)*] { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {
        $($path)* { $($field),* }
    };
    ([$($path:tt)*] [$($t:ident)*] ( $($u:tt)* )) => {
        $crate::__json_zip!([__json_pat!(@done [$($path)*])] [] [$($t)*] $($u)*)
    };
    (@done [$($path:tt)*] [$($t:ident)*]) => {
        $($path)*($($t),*)
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_zip {
    ([$m:ident ! ($($args:tt)*)] [$($used:ident)*] [$next:ident $($avail:ident)*] _ $(, $($rest:tt)*)?) => {
        $crate::__json_zip! { [$m!($($args)*)] [$($used)* $next] [$($avail)*] $($($rest)*)? }
    };
    ([$m:ident ! ($($args:tt)*)] [$($used:ident)*] [$($avail:ident)*]) => {
        $crate::$m! { $($args)* [$($used)*] }
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_ser_variant {
    (@external $out:ident, $vname:literal, [$($t:ident)*]) => {
        $out.__str($crate::__json_plain!($vname), $vname, concat!("\"", $vname, "\""))
    };
    (@external $out:ident, $vname:literal, [$t0:ident $($t:ident)*] ( _ $(,)? )) => {{
        let state = $crate::__json_ser_variant!(@open $out, $vname);
        $crate::json::ToJson::to_json($t0, $out);
        $out.end_value();
        $out.end_object(state);
    }};
    (@external $out:ident, $vname:literal, [$($t:ident)*] ( $($u:tt)* )) => {
        $crate::__json_zip!([__json_ser_variant!(@external_tuple $out, $vname)] [] [$($t)*] $($u)*)
    };
    (@external_tuple $out:ident, $vname:literal [$($t:ident)*]) => {{
        let state = $crate::__json_ser_variant!(@open $out, $vname);
        let mut items = $out.begin_array();
        $($out.element(&mut items, $t);)*
        $out.end_array(items);
        $out.end_value();
        $out.end_object(state);
    }};
    (@external $out:ident, $vname:literal, [$($t:ident)*] { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {{
        let state = $crate::__json_ser_variant!(@open $out, $vname);
        #[allow(unused_mut)]
        let mut inner = $out.begin_object();
        $($crate::__json_write_field!($out, &mut inner, $field, $json, [$($($fopt)*)?]);)*
        $out.end_object(inner);
        $out.end_value();
        $out.end_object(state);
    }};
    (@open $out:ident, $vname:literal) => {
        $out.__open($crate::__json_plain!($vname), $vname, concat!("{\"", $vname, "\":"))
    };

    (@internal $out:ident, $tag:literal, $vname:literal, [$($t:ident)*]) => {{
        let state = $crate::__json_ser_variant!(@tagged $out, $tag, $vname);
        $out.end_object(state);
    }};
    (@internal $out:ident, $tag:literal, $vname:literal, [$t0:ident] ( _ $(,)? )) => {{
        let mut state = $crate::__json_ser_variant!(@tagged $out, $tag, $vname);
        state.__reject_key($tag);
        $crate::json::ToJsonFields::to_json_fields($t0, $out, &mut state);
        $out.end_object(state);
    }};
    (@internal $out:ident, $tag:literal, $vname:literal, [$($t:ident)*] { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {{
        #[allow(unused_mut)]
        let mut state = $crate::__json_ser_variant!(@tagged $out, $tag, $vname);
        state.__reject_key($tag);
        $($crate::__json_write_field!($out, &mut state, $field, $json, [$($($fopt)*)?]);)*
        $out.end_object(state);
    }};
    (@tagged $out:ident, $tag:literal, $vname:literal) => {
        $out.__open_entry(
            $crate::__json_plain!($tag) && $crate::__json_plain!($vname),
            $tag,
            $vname,
            concat!("{\"", $tag, "\":\"", $vname, "\""),
        )
    };

    (@adjacent $out:ident, $tag:literal, $content:literal, $vname:literal, [$($t:ident)*]) => {{
        let state = $crate::__json_ser_variant!(@tagged $out, $tag, $vname);
        $out.end_object(state);
    }};
    (@adjacent $out:ident, $tag:literal, $content:literal, $vname:literal, [$($t:ident)*] $payload:tt) => {{
        let mut state = $crate::__json_ser_variant!(@tagged $out, $tag, $vname);
        $out.__key(&mut state, $crate::__json_plain!($content), $content, concat!(",\"", $content, "\":"));
        $crate::__json_ser_variant!(@untagged $out, [$($t)*] $payload);
        $out.end_value();
        $out.end_object(state);
    }};

    (@untagged $out:ident, [$($t:ident)*]) => {
        $out.write_null()
    };
    (@untagged $out:ident, [$t0:ident $($t:ident)*] ( _ $(,)? )) => {
        $crate::json::ToJson::to_json($t0, $out)
    };
    (@untagged $out:ident, [$($t:ident)*] ( $($u:tt)* )) => {
        $crate::__json_zip!([__json_ser_variant!(@untagged_tuple $out)] [] [$($t)*] $($u)*)
    };
    (@untagged_tuple $out:ident [$($t:ident)*]) => {{
        let mut items = $out.begin_array();
        $($out.element(&mut items, $t);)*
        $out.end_array(items);
    }};
    (@untagged $out:ident, [$($t:ident)*] { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {{
        #[allow(unused_mut)]
        let mut inner = $out.begin_object();
        $($crate::__json_write_field!($out, &mut inner, $field, $json, [$($($fopt)*)?]);)*
        $out.end_object(inner);
    }};
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_write_field {
    ($out:ident, $state:expr, $value:expr, $json:literal, [$($fopt:tt)*]) => {
        if !$crate::__json_opt!(@skip $value; $($fopt)*) {
            $out.__key($state, $crate::__json_plain!($json), $json, concat!(",\"", $json, "\":"));
            $crate::__json_opt!(@ser $value, $out; $($fopt)*);
            $out.end_value();
        }
    };
}

/// Whether the string literal needs no escaping, evaluated at compile time.
#[macro_export]
#[doc(hidden)]
macro_rules! __json_plain {
    ($s:literal) => {{
        const PLAIN: bool = $crate::json::__plain($s);
        PLAIN
    }};
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_direct_field {
    ($map:ident, $value:expr, $json:literal, [$($fopt:tt)*]) => {
        if !$crate::__json_opt!(@skip $value; $($fopt)*) {
            let direct = $crate::__json_opt!(@direct $value; $($fopt)*)?;
            let _ = $map.insert(::std::string::String::from($json), direct);
        }
    };
}

/// Direct `Value` forms of a variant, mirroring `__json_ser_variant`; `None` falls back to text.
#[macro_export]
#[doc(hidden)]
macro_rules! __json_direct_variant {
    (@external $vname:literal, [$($t:ident)*]) => {
        ::core::option::Option::Some($crate::json::Value::String(::std::string::String::from($vname)))
    };
    (@external $vname:literal, [$($t:ident)*] $payload:tt) => {{
        let inner = $crate::__json_direct_variant!(@payload [$($t)*] $payload)?;
        let mut map = $crate::json::Map::new();
        map.insert(::std::string::String::from($vname), inner);
        ::core::option::Option::Some($crate::json::Value::Object(map))
    }};

    (@internal $tag:literal, $vname:literal, [$($t:ident)*]) => {{
        let mut map = $crate::json::Map::new();
        map.insert(::std::string::String::from($tag), $crate::json::Value::String(::std::string::String::from($vname)));
        ::core::option::Option::Some($crate::json::Value::Object(map))
    }};
    (@internal $tag:literal, $vname:literal, [$t0:ident] ( _ $(,)? )) => {
        match $crate::json::__value_of($t0)?.__into_object() {
            ::core::result::Result::Ok(mut map) => {
                if map.contains_key($tag) {
                    ::core::option::Option::None
                } else {
                    map.insert(
                        ::std::string::String::from($tag),
                        $crate::json::Value::String(::std::string::String::from($vname)),
                    );
                    ::core::option::Option::Some($crate::json::Value::Object(map))
                }
            }
            ::core::result::Result::Err(_) => ::core::option::Option::None,
        }
    };
    (@internal $tag:literal, $vname:literal, [$($t:ident)*] { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {{
        let mut map = $crate::json::Map::new();
        $($crate::__json_direct_field!(map, $field, $json, [$($($fopt)*)?]);)*
        if map.contains_key($tag) {
            ::core::option::Option::None
        } else {
            map.insert(::std::string::String::from($tag), $crate::json::Value::String(::std::string::String::from($vname)));
            ::core::option::Option::Some($crate::json::Value::Object(map))
        }
    }};

    (@adjacent $tag:literal, $content:literal, $vname:literal, [$($t:ident)*]) => {
        $crate::__json_direct_variant!(@internal $tag, $vname, [$($t)*])
    };
    (@adjacent $tag:literal, $content:literal, $vname:literal, [$($t:ident)*] $payload:tt) => {{
        let inner = $crate::__json_direct_variant!(@payload [$($t)*] $payload)?;
        let mut map = $crate::json::Map::new();
        map.insert(::std::string::String::from($tag), $crate::json::Value::String(::std::string::String::from($vname)));
        map.insert(::std::string::String::from($content), inner);
        ::core::option::Option::Some($crate::json::Value::Object(map))
    }};

    (@payload [$t0:ident $($t:ident)*] ( _ $(,)? )) => {
        $crate::json::__value_of($t0)
    };
    (@payload [$($t:ident)*] $payload:tt) => {
        $crate::__json_direct_variant!(@untagged [$($t)*] $payload)
    };

    (@untagged [$($t:ident)*]) => {
        ::core::option::Option::Some($crate::json::Value::Null)
    };
    (@untagged [$t0:ident $($t:ident)*] ( _ $(,)? )) => {
        $crate::json::ToJson::to_value_direct($t0)
    };
    (@untagged [$($t:ident)*] ( $($u:tt)* )) => {
        $crate::__json_zip!([__json_direct_variant!(@untagged_tuple)] [] [$($t)*] $($u)*)
    };
    (@untagged_tuple [$($t:ident)*]) => {
        ::core::option::Option::Some($crate::json::Value::Array(::std::vec![$($crate::json::__value_of($t)?),*]))
    };
    (@untagged [$($t:ident)*] { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {{
        #[allow(unused_mut)]
        let mut map = $crate::json::Map::new();
        $($crate::__json_direct_field!(map, $field, $json, [$($($fopt)*)?]);)*
        ::core::option::Option::Some($crate::json::Value::Object(map))
    }};
}

/// Owned `Value` reads of a variant: `*_ok` checks the shape before anything is consumed.
#[macro_export]
#[doc(hidden)]
macro_rules! __json_value_variant {
    (@external_ok $p:ident, [$($t:ident)*]) => {
        true
    };
    (@external_ok $p:ident, [$($t:ident)*] ( _ $(,)? )) => {
        $p.is_some()
    };
    (@external_ok $p:ident, [$($t:ident)*] ( $($u:tt)* )) => {
        $crate::__json_zip!([__json_value_variant!(@tuple_ok $p,)] [] [$($t)*] $($u)*)
    };
    (@external_ok $p:ident, [$($t:ident)*] { $($st:tt)* }) => {
        ::core::matches!($p, ::core::option::Option::Some($crate::json::Value::Object(_)))
    };
    (@tuple_ok $p:ident, [$($t:ident)*]) => {
        ::core::matches!(
            $p,
            ::core::option::Option::Some($crate::json::Value::Array(items)) if items.len() == [$(stringify!($t)),*].len()
        )
    };

    (@external $p:ident, $c:ident, $deny:ident, $var:ident, [$($t:ident)*]) => {
        match $p {
            ::core::option::Option::None => Ok(Self::$var),
            ::core::option::Option::Some(unit) => {
                <() as $crate::json::FromJson>::from_value_owned(unit, $c).map(|()| Self::$var)
            }
        }
    };
    (@external $p:ident, $c:ident, $deny:ident, $var:ident, [$($t:ident)*] ( _ $(,)? )) => {
        $crate::json::FromJson::from_value_owned($p.unwrap_or_default(), $c).map(Self::$var)
    };
    (@external $p:ident, $c:ident, $deny:ident, $var:ident, [$($t:ident)*] ( $($u:tt)* )) => {
        match $p.and_then(|v| v.__into_array().ok()) {
            ::core::option::Option::Some(items) =>
                $crate::__json_zip!([__json_value_tuple!(items, $c, Self::$var,)] [] [$($t)*] $($u)*),
            ::core::option::Option::None => unreachable!(),
        }
    };
    (@external $p:ident, $c:ident, $deny:ident, $var:ident, [$($t:ident)*] { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {
        match $p.and_then(|v| v.__into_object().ok()) {
            ::core::option::Option::Some(map) => {
                $crate::__json_value_fields!(map, $c, Self::$var, $deny, [$($field : $json [$($($fopt)*)?]),*])
            }
            ::core::option::Option::None => unreachable!(),
        }
    };

    (@internal $map:ident, $deny:ident, $var:ident,) => {{
        if $deny {
            if let ::core::option::Option::Some(key) = $map.keys().next() {
                return Err($crate::json::Error::unknown_field(key, &[]));
            }
        }
        Ok(Self::$var)
    }};
    (@internal $map:ident, $deny:ident, $var:ident, ( _ $(,)? )) => {
        $crate::json::FromJson::from_value_owned($crate::json::Value::Object($map), true).map(Self::$var)
    };
    (@internal $map:ident, $deny:ident, $var:ident, { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {
        $crate::__json_value_fields!($map, true, Self::$var, $deny, [$($field : $json [$($($fopt)*)?]),*])
    };

    (@adjacent_ok $b:ident, [$($t:ident)*]) => {
        ::core::matches!($b, ::core::option::Option::None | ::core::option::Option::Some($crate::json::Value::Null))
    };
    (@adjacent_ok $b:ident, [$($t:ident)*] ( _ $(,)? )) => {
        true
    };
    (@adjacent_ok $b:ident, [$($t:ident)*] ( $($u:tt)* )) => {
        $crate::__json_zip!([__json_value_variant!(@tuple_ok $b,)] [] [$($t)*] $($u)*)
    };
    (@adjacent_ok $b:ident, [$($t:ident)*] { $($st:tt)* }) => {
        ::core::matches!($b, ::core::option::Option::Some($crate::json::Value::Object(_)))
    };

    (@adjacent $b:ident, $mode:ident, $ckey:literal, $deny:ident, $var:ident, [$($t:ident)*]) => {
        Ok(Self::$var)
    };
    (@adjacent $b:ident, $mode:ident, $ckey:literal, $deny:ident, $var:ident, [$($t:ident)*] ( _ $(,)? )) => {
        match $b {
            ::core::option::Option::Some(body) => $crate::json::FromJson::from_value_owned(body, $mode).map(Self::$var),
            ::core::option::Option::None => $crate::json::FromJson::from_missing($ckey).map(Self::$var),
        }
    };
    (@adjacent $b:ident, $mode:ident, $ckey:literal, $deny:ident, $var:ident, [$($t:ident)*] ( $($u:tt)* )) => {
        match $b.and_then(|v| v.__into_array().ok()) {
            ::core::option::Option::Some(items) =>
                $crate::__json_zip!([__json_value_tuple!(items, $mode, Self::$var,)] [] [$($t)*] $($u)*),
            ::core::option::Option::None => unreachable!(),
        }
    };
    (@adjacent $b:ident, $mode:ident, $ckey:literal, $deny:ident, $var:ident, [$($t:ident)*] { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {
        match $b.and_then(|v| v.__into_object().ok()) {
            ::core::option::Option::Some(map) => {
                $crate::__json_value_fields!(map, $mode, Self::$var, $deny, [$($field : $json [$($($fopt)*)?]),*])
            }
            ::core::option::Option::None => unreachable!(),
        }
    };

    (@untagged $v:ident, $deny:ident, $var:ident, [$($t:ident)*]) => {
        if $v.is_null() {
            return Ok(Self::$var);
        }
    };
    (@untagged $v:ident, $deny:ident, $var:ident, [$($t:ident)*] ( _ $(,)? )) => {
        if let ::core::result::Result::Ok(matched) =
            $crate::json::FromJson::from_value_owned(::core::clone::Clone::clone(&$v), true)
        {
            return Ok(Self::$var(matched));
        }
    };
    (@untagged $v:ident, $deny:ident, $var:ident, [$($t:ident)*] ( $($u:tt)* )) => {
        if let $crate::json::Value::Array(items) = &$v {
            if items.len() == $crate::__json_zip!([__json_value_variant!(@count)] [] [$($t)*] $($u)*) {
                let attempt: $crate::json::Result<Self> = (|| {
                    $crate::__json_zip!([__json_value_tuple!(::core::clone::Clone::clone(items), true, Self::$var,)] [] [$($t)*] $($u)*)
                })();
                if let ::core::result::Result::Ok(matched) = attempt {
                    return Ok(matched);
                }
            }
        }
    };
    (@untagged $v:ident, $deny:ident, $var:ident, [$($t:ident)*] { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {
        if let $crate::json::Value::Object(map) = &$v {
            let attempt: $crate::json::Result<Self> = (|| {
                $crate::__json_value_fields!(::core::clone::Clone::clone(map), true, Self::$var, $deny, [$($field : $json [$($($fopt)*)?]),*])
            })();
            if let ::core::result::Result::Ok(matched) = attempt {
                return Ok(matched);
            }
        }
    };
    (@count [$($t:ident)*]) => {
        [$(stringify!($t)),*].len()
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_value_tuple {
    ($items:expr, $content:expr, $($ctor:ident)::+, [$($t:ident)*]) => {{
        let mut items = ::std::iter::IntoIterator::into_iter($items);
        $(let $t = $crate::json::FromJson::from_value_owned(items.next().unwrap_or_default(), $content)?;)*
        Ok($($ctor)::+($($t),*))
    }};
}

/// Reads struct fields from an owned object, mirroring `__json_fields`.
#[macro_export]
#[doc(hidden)]
macro_rules! __json_value_fields {
    ($map:expr, $content:expr, $($ctor:ident)::+, $deny:expr, [$($field:ident : $json:literal [$($fopt:tt)*]),*]) => {{
        const FIELDS: &[&str] = &[$($json),*];
        $(let mut $field = ::core::option::Option::None;)*
        for (key, value) in $map {
            match key.as_str() {
                $($json => $field = ::core::option::Option::Some($crate::__json_opt!(@value value, $content; $($fopt)*)),)*
                _ => {
                    if $deny {
                        return Err($crate::json::Error::unknown_field(&key, FIELDS));
                    }
                }
            }
        }
        Ok($($ctor)::+ {
            $($field: match $field {
                ::core::option::Option::Some(value) => value,
                ::core::option::Option::None => $crate::__json_opt!(@missing $json; $($fopt)*),
            },)*
        })
    }};
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_de_variant {
    (@external $input:ident, $form:ident, $deny:expr, $name:ident, $var:ident, [$($t:ident)*]) => {{
        $input.enum_unit($form)?;
        Self::$var
    }};
    (@external $input:ident, $form:ident, $deny:expr, $name:ident, $var:ident, [$($t:ident)*] ( _ $(,)? )) => {{
        $input.enum_newtype($form)?;
        Self::$var($crate::json::FromJson::from_json($input)?)
    }};
    (@external $input:ident, $form:ident, $deny:expr, $name:ident, $var:ident, [$($t:ident)*] ( $($u:tt)* )) => {{
        let exp = concat!("tuple variant ", stringify!($name), "::", stringify!($var));
        let mut it = $input.enum_tuple($form, &exp)?;
        let res = $crate::__json_zip!([__json_tuple_read!($input, it, exp, Self::$var,)] [] [$($t)*] $($u)*);
        $input.end_seq(res, it)?
    }};
    (@external $input:ident, $form:ident, $deny:expr, $name:ident, $var:ident, [$($t:ident)*] { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {{
        let exp = concat!("struct variant ", stringify!($name), "::", stringify!($var));
        let form = $input.enum_struct($form, &exp)?;
        $crate::__json_fields!($input, form, Self::$var, exp, $deny, [$($field : $json [$($($fopt)*)?]),*])?
    }};

    (@internal $input:ident, $body:ident, $deny:expr, $name:ident, $var:ident,) => {
        $input.tagged_unit($body, $deny).map(|()| Self::$var)
    };
    (@internal $input:ident, $body:ident, $deny:expr, $name:ident, $var:ident, ( _ $(,)? )) => {{
        $input.tagged_newtype($body);
        $crate::json::FromJson::from_json($input).map(Self::$var)
    }};
    (@internal $input:ident, $body:ident, $deny:expr, $name:ident, $var:ident, { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {{
        let form = $input.tagged_struct($body)?;
        $crate::__json_fields!(
            $input, form, Self::$var, concat!("struct variant ", stringify!($name), "::", stringify!($var)),
            $deny, [$($field : $json [$($($fopt)*)?]),*]
        )
    }};

    (@missing $content:literal, $var:ident,) => {
        Ok(Self::$var)
    };
    (@missing $content:literal, $var:ident, ( _ $(,)? )) => {
        $crate::json::FromJson::from_missing($content).map(Self::$var)
    };
    (@missing $content:literal, $var:ident, $payload:tt) => {
        Err($crate::json::Error::missing_field($content))
    };

    (@untagged $input:ident, $deny:expr, $name:ident, $var:ident, [$($t:ident)*]) => {
        $input
            .any_unit(&concat!("unit variant ", stringify!($name), "::", stringify!($var)))
            .map(|()| Self::$var)
    };
    (@untagged $input:ident, $deny:expr, $name:ident, $var:ident, [$($t:ident)*] ( _ $(,)? )) => {
        $crate::json::FromJson::from_json($input).map(Self::$var)
    };
    (@untagged $input:ident, $deny:expr, $name:ident, $var:ident, [$($t:ident)*] ( $($u:tt)* )) => {{
        let exp = concat!("tuple variant ", stringify!($name), "::", stringify!($var));
        let mut it = $input.begin_seq(&exp)?;
        let res = $crate::__json_zip!([__json_tuple_read!($input, it, exp, Self::$var,)] [] [$($t)*] $($u)*);
        $input.end_seq(res, it)
    }};
    (@untagged $input:ident, $deny:expr, $name:ident, $var:ident, [$($t:ident)*] { $($field:ident : $json:literal $([$($fopt:tt)*])?),* $(,)? }) => {{
        let exp = concat!("struct variant ", stringify!($name), "::", stringify!($var));
        let it = $input.any_map(&exp)?;
        $crate::__json_fields!(
            $input, $crate::json::StructForm::Map(it), Self::$var, exp,
            $deny, [$($field : $json [$($($fopt)*)?]),*]
        )
    }};
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_tuple_read {
    ($input:ident, $it:ident, $exp:expr, $($ctor:ident)::+, [$($t:ident)*]) => {
        (|| -> $crate::json::Result<Self> {
            let exp = $crate::json::WithLen($exp, [$(stringify!($t)),*].len());
            let mut index = 0usize;
            $(
                if !$input.next_element(&mut $it)? {
                    return Err($crate::json::Error::invalid_length(index, &exp));
                }
                let $t = $crate::json::FromJson::from_json($input)?;
                index += 1;
            )*
            let _ = index;
            Ok($($ctor)::+($($t),*))
        })()
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_fields {
    ($input:ident, $form:expr, $($ctor:ident)::+, $exp:expr, $deny:expr, [$($field:ident : $json:literal [$($fopt:tt)*]),*]) => {{
        const FIELDS: &[&str] = &[$($json),*];
        match $form {
            $crate::json::StructForm::Map(mut it) => {
                #[allow(unused_mut, unused_variables)]
                let res = (|| -> $crate::json::Result<Self> {
                    $(let mut $field = ::core::option::Option::None;)*
                    while let ::core::option::Option::Some(key) = $input.next_key(&mut it)? {
                        match key {
                            $(
                                $json => {
                                    if $field.is_some() {
                                        return Err($crate::json::Error::duplicate_field($json));
                                    }
                                    $input.colon()?;
                                    $field = ::core::option::Option::Some($crate::__json_opt!(@de $input; $($fopt)*)?);
                                }
                            )*
                            _ => {
                                if $deny {
                                    return Err($crate::json::Error::unknown_field(key, FIELDS));
                                }
                                $input.colon()?;
                                $input.skip_value()?;
                            }
                        }
                    }
                    Ok($($ctor)::+ {
                        $($field: match $field {
                            ::core::option::Option::Some(value) => value,
                            ::core::option::Option::None => $crate::__json_opt!(@missing $json; $($fopt)*),
                        },)*
                    })
                })();
                $input.end_map(res)
            }
            $crate::json::StructForm::Seq(mut it) => {
                #[allow(unused_mut, unused_variables, unused_assignments)]
                let res = (|| -> $crate::json::Result<Self> {
                    let exp = $crate::json::WithLen($exp, FIELDS.len());
                    let mut index = 0usize;
                    $(
                        let $field = if $input.next_element(&mut it)? {
                            $crate::__json_opt!(@de $input; $($fopt)*)?
                        } else {
                            $crate::__json_opt!(@missing_seq index, &exp; $($fopt)*)
                        };
                        index += 1;
                    )*
                    Ok($($ctor)::+ { $($field),* })
                })();
                $input.end_seq(res, it)
            }
        }
    }};
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_opt {
    (@skip $v:expr;) => {
        false
    };
    (@skip $v:expr; skip_if = $p:path $(, $($rest:tt)*)?) => {
        $p($v)
    };
    (@skip $v:expr; $o:ident $(= $p:path)? $(, $($rest:tt)*)?) => {
        $crate::__json_opt!(@skip $v; $($($rest)*)?)
    };

    (@ser $v:expr, $out:ident;) => {
        $crate::json::ToJson::to_json($v, $out)
    };
    (@ser $v:expr, $out:ident; with = $($m:ident)::+ $(, $($rest:tt)*)?) => {
        $($m)::+::to_json($v, $out)
    };
    (@ser $v:expr, $out:ident; $o:ident $(= $p:path)? $(, $($rest:tt)*)?) => {
        $crate::__json_opt!(@ser $v, $out; $($($rest)*)?)
    };

    (@direct $v:expr;) => {
        $crate::json::__value_of($v)
    };
    (@direct $v:expr; with = $($m:ident)::+ $(, $($rest:tt)*)?) => {
        $crate::json::__value_via_text(|out| $($m)::+::to_json($v, out)).ok()
    };
    (@direct $v:expr; $o:ident $(= $p:path)? $(, $($rest:tt)*)?) => {
        $crate::__json_opt!(@direct $v; $($($rest)*)?)
    };

    (@value $v:expr, $c:expr;) => {
        $crate::json::FromJson::from_value_owned($v, $c)?
    };
    (@value $v:expr, $c:expr; with = $($m:ident)::+ $(, $($rest:tt)*)?) => {
        $crate::json::__from_value_text($v, $c, $($m)::+::from_json)?
    };
    (@value $v:expr, $c:expr; $o:ident $(= $p:path)? $(, $($rest:tt)*)?) => {
        $crate::__json_opt!(@value $v, $c; $($($rest)*)?)
    };

    (@de $input:ident;) => {
        $crate::json::FromJson::from_json($input)
    };
    (@de $input:ident; with = $($m:ident)::+ $(, $($rest:tt)*)?) => {
        $($m)::+::from_json($input)
    };
    (@de $input:ident; $o:ident $(= $p:path)? $(, $($rest:tt)*)?) => {
        $crate::__json_opt!(@de $input; $($($rest)*)?)
    };

    (@missing $n:literal; $($opts:tt)*) => {
        $crate::__json_opt!(@missing_default $n; [$($opts)*] $($opts)*)
    };
    (@missing_default $n:literal; [$($all:tt)*] default = $p:path $(, $($rest:tt)*)?) => {
        $p()
    };
    (@missing_default $n:literal; [$($all:tt)*] default $(, $($rest:tt)*)?) => {
        ::core::default::Default::default()
    };
    (@missing_default $n:literal; [$($all:tt)*] $o:ident $(= $p:path)? $(, $($rest:tt)*)?) => {
        $crate::__json_opt!(@missing_default $n; [$($all)*] $($($rest)*)?)
    };
    (@missing_default $n:literal; [$($all:tt)*]) => {
        $crate::__json_opt!(@missing_with $n; $($all)*)
    };
    (@missing_with $n:literal; with = $($m:ident)::+ $(, $($rest:tt)*)?) => {
        return Err($crate::json::Error::missing_field($n))
    };
    (@missing_with $n:literal; $o:ident $(= $p:path)? $(, $($rest:tt)*)?) => {
        $crate::__json_opt!(@missing_with $n; $($($rest)*)?)
    };
    (@missing_with $n:literal;) => {
        $crate::json::FromJson::from_missing($n)?
    };

    (@missing_seq $i:expr, $exp:expr; default = $p:path $(, $($rest:tt)*)?) => {
        $p()
    };
    (@missing_seq $i:expr, $exp:expr; default $(, $($rest:tt)*)?) => {
        ::core::default::Default::default()
    };
    (@missing_seq $i:expr, $exp:expr; $o:ident $(= $p:path)? $(, $($rest:tt)*)?) => {
        $crate::__json_opt!(@missing_seq $i, $exp; $($($rest)*)?)
    };
    (@missing_seq $i:expr, $exp:expr;) => {
        return Err($crate::json::Error::invalid_length($i, $exp))
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_has {
    (@deny) => {
        false
    };
    (@deny deny_unknown_fields $($rest:ident)*) => {
        true
    };
    (@deny $other:ident $($rest:ident)*) => {
        $crate::__json_has!(@deny $($rest)*)
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __json_emit {
    (ser [$($o:ident)*] $($item:tt)*) => {
        $crate::__json_emit!(@scan de_only [$($o)*] $($item)*);
    };
    (de [$($o:ident)*] $($item:tt)*) => {
        $crate::__json_emit!(@scan ser_only [$($o)*] $($item)*);
    };
    (@scan de_only [de_only $($rest:ident)*] $($item:tt)*) => {};
    (@scan ser_only [ser_only $($rest:ident)*] $($item:tt)*) => {};
    (@scan $skip:ident [$other:ident $($rest:ident)*] $($item:tt)*) => {
        $crate::__json_emit!(@scan $skip [$($rest)*] $($item)*);
    };
    (@scan $skip:ident [] $($item:tt)*) => {
        $($item)*
    };
}
