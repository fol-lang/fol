# Data Formats

Everything on this page is FOL, including recursive JSON, 2D CSV, SHA-256, and
CRC-32.

## `std::json` — recursive JSON values, parsing, and formatting

`std::json` models JSON documents directly with a recursive `ent` tagged union
(`Value`) backed by FOL's heap-owning `vec[Value]` and `map[str, Value]`
containers.

<!-- fol: fragment -->
```fol
typ[exp] Error: rec = {
    message: str,
    line: int,
    column: int,
};

typ[exp] Value: ent = {
    con Null;
    con Bool: bol;
    con Int: int;
    con Num: flt;
    con Str: str;
    con Arr: vec[Value];
    con Obj: map[str, Value];
};

fun[exp] null_value(): Value
fun[exp] bool_value(value: bol): Value
fun[exp] num_value(value: flt): Value
fun[exp] int_value(value: int): Value
fun[exp] str_value(value: str): Value
fun[exp] arr_value(items: vec[Value]): Value
fun[exp] obj_value(entries: map[str, Value]): Value

fun[exp] escape(text: str): str
fun[exp] unescape(text: str): str
fun[exp] encode_string(text: str): str

fun[exp] parse(text: str): Value / Error
fun[exp] is_null(value[bor]: Value): bol
fun[exp] as_bool(value[bor]: Value): opt[bol]
fun[exp] as_flt(value[bor]: Value): opt[flt]
fun[exp] as_int(value[bor]: Value): opt[int]
fun[exp] as_str(value[bor]: Value): opt[str]
fun[exp] as_arr(value[bor]: Value): opt[vec[Value]]
fun[exp] as_obj(value[bor]: Value): opt[map[str, Value]]
fun[exp] len(value[bor]: Value): int
fun[exp] keys(value[bor]: Value): vec[str]
fun[exp] get_field(value[bor]: Value, key: str): opt[Value]
fun[exp] get_index(value[bor]: Value, index: int): opt[Value]
fun[exp] get_path(root[bor]: Value, query: str): opt[Value]
fun[exp] stringify(value[bor]: Value): str
fun[exp] pretty(value[bor]: Value, indent: int): str
```

`parse` is a validating recursive-descent parser with a 512-level nesting cap.
Malformed JSON, trailing tokens, or excessive depth report `std::json::Error`
with 1-based `line` and `column`, both counted in characters, rather than faulting.

A number without fraction and exponent that fits `int` is an `Int` and keeps every
digit; any other number is a `Num`. `as_flt` takes both. `as_int` gives `nil` for a
fraction and for a value that is out of range, and the integer for a `Num` such as
`1.0`. `stringify` writes integers in full, so they come back unchanged.

The getters copy what they return and nothing else, so walking an array by index is
cheap. `len` counts the elements of an array or the fields of an object, and `keys`
names the fields:

```fol
var[mut] i: int = 0;
loop (i < std::json::len([bor]list)) {
    when(std::json::get_index([bor]list, i)) { on(item) { use_item(item); } * { } };
    i = i + 1;
};
```

`get_path` walks dotted object keys and `[index]` array steps:

```fol
var doc: std::json::Value = std::json::parse(source) || std::json::null_value();
var name: opt[std::json::Value] = std::json::get_path([bor]doc, "user.name");
```

`stringify` produces compact JSON; `pretty(value, indent)` formats nested arrays
and objects with `indent` spaces per level.

## `std::csv` — RFC 4180 tables and rows

<!-- fol: fragment -->
```fol
typ[exp] Error: rec = { message: str, line: int, column: int };

fun[exp] parse_row(line: str): vec[str] / Error
fun[exp] parse_row_sep(line: str, sep: chr): vec[str] / Error
fun[exp] parse(text: str): vec[vec[str]] / Error
fun[exp] parse_sep(text: str, sep: chr): vec[vec[str]] / Error
fun[exp] field_at(line: str, index: int, fallback: str): str
fun[exp] column_count(line: str): int / Error
fun[exp] encode_field(value: str): str
fun[exp] encode_row(fields[bor]: vec[str]): str
fun[exp] encode_row_sep(fields[bor]: vec[str], sep: chr): str
fun[exp] encode(rows[bor]: vec[vec[str]]): str
fun[exp] encode_sep(rows[bor]: vec[vec[str]], sep: chr): str
```

`parse` and `parse_sep` return a 2D `vec[vec[str]]`, keeping embedded newlines
inside quoted fields intact per RFC 4180. Pass `'\t'` to `parse_sep` /
`encode_sep` for TSV. The separator may be any character but a quote or a line break.

A quote may only open a field, close it, or stand doubled inside a quoted one. A
quoted field that never ends, text after a closing quote and a quote inside a plain
field are errors, with the line and the character where they are; `field_at` answers
them with its fallback.

What `encode` writes, `parse` reads back unchanged. A row that is a single empty
field is written as `""`, since an empty line at the end is not a row. A row without
any field is written the same way.

## `std::codec` — encodings and checksums

<!-- fol: fragment -->
```fol
fun[exp] hex_encode(text: str): str
fun[exp] hex_decode(text: str): str
fun[exp] hex_encode_bytes(data[bor]: vec[u8]): str
fun[exp] hex_decode_bytes(text: str): vec[u8] / Error
fun[exp] base64_encode(text: str): str
fun[exp] base64_decode(text: str): str
fun[exp] base64_encode_bytes(src[bor]: vec[u8]): str
fun[exp] base64_decode_bytes(text: str): vec[u8] / Error
fun[exp] crc32(text: str): int
fun[exp] crc32_hex(text: str): str
fun[exp] crc32_bytes(data[bor]: vec[u8]): int
fun[exp] crc32_bytes_hex(data[bor]: vec[u8]): str
```

The byte-oriented decoders (`hex_decode_bytes`, `base64_decode_bytes`) work on
arbitrary binary payloads without UTF-8 validation and report `Error` on invalid
input. Base64 text whose last digit has unused bits other than zero is invalid, so
each value has one spelling. The string wrappers return `""` for malformed input and
for bytes that are not UTF-8, such as `hex_decode("ff")`; where that matters, use the
byte-oriented ones.

## `std::hash` — digests, SipHash, constant-time equality, and wiping

<!-- fol: fragment -->
```fol
fun[exp] sha256_hex(text: str): str
fun[exp] sha256_bytes_hex(bytes[bor]: vec[u8]): str
fun[exp] sha256_start(): Sha256
fun[exp] sha256_update(state[bor]: Sha256, chunk[bor]: vec[u8]): Sha256
fun[exp] sha256_digest(state[bor]: Sha256): str
fun[exp] fnv1a(text: str): int
fun[exp] hash_bytes(data[bor]: vec[u8]): int
fun[exp] equal_ct(left: str, right: str): bol
fun[exp] bytes_equal_ct(left[bor]: vec[u8], right[bor]: vec[u8]): bol
pro[exp] secure_zero(buf[mut, bor]: vec[u8]): non
```

`sha256_*` implements FIPS 180-4 SHA-256 with streaming updates. Pair digests or
MACs with `equal_ct` / `bytes_equal_ct` to avoid timing leaks, and wipe secret
key buffers with `secure_zero` (backed by `.bytes_zero(...)` with an
unoptimizable memory fence). `hash_bytes` exposes SipHash for non-cryptographic
bucketing.
