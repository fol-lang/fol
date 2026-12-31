# Text

## `std::strn` — strings

FOL strings are UTF-8, and `.len(...)` counts **bytes**. `std::strn` inherits
that: `sub`, `find`, and `byte_at` are byte-oriented, matching the intrinsics
they wrap. Character- and display-width helpers (`char_len`, `display_width`,
`is_valid_utf8`, `bytes_valid_utf8`, `to_bytes`, `from_bytes`) live alongside
them so callers do not need raw dot-intrinsics.

### Searching and testing

<!-- fol: fragment -->
```fol
fun[exp] find(text: str, needle: str): int
fun[exp] find_from(text: str, needle: str, start: int): int
fun[exp] last_index_of(text: str, needle: str): int
fun[exp] contains(text: str, needle: str): bol
fun[exp] starts_with(text: str, prefix: str): bol
fun[exp] ends_with(text: str, suffix: str): bol
fun[exp] is_empty(text: str): bol
fun[exp] count_matches(text: str, needle: str): int
fun[exp] eq_ignore_case(left: str, right: str): bol
fun[exp] byte_len(text: str): int
fun[exp] char_len(text: str): int
fun[exp] display_width(text: str): int
fun[exp] is_valid_utf8(text: str): bol
fun[exp] bytes_valid_utf8(bytes[bor]: vec[u8]): bol
fun[exp] to_bytes(text: str): vec[u8]
fun[exp] from_bytes(bytes[bor]: vec[u8]): str
```

`find` and `last_index_of` return a **byte index, or `-1`**. Test for `-1`
before using the result as an offset. A start inside a multi-byte character
finds nothing, so continue from the end of a match rather than its index plus
one.

### Slicing and trimming

<!-- fol: fragment -->
```fol
fun[exp] sub(text: str, start: int, count: int): str
fun[exp] byte_at(text: str, index: int): int
fun[exp] from_byte(value: int): str
fun[exp] is_space_byte(value: int): bol
fun[exp] trim(text: str): str
fun[exp] trim_start(text: str): str
fun[exp] trim_end(text: str): str
fun[exp] strip_prefix(text: str, prefix: str): str
fun[exp] strip_suffix(text: str, suffix: str): str
```

`strip_prefix` and `strip_suffix` return the text unchanged when it does not
start or end with the given piece, so they are safe to chain.

`is_space_byte` is the byte-oriented partner to `byte_at`: it answers for space,
tab, newline and carriage return. Use `std::chars::is_space` when the input is
a `chr` and Unicode whitespace counts.

### Building and parsing

<!-- fol: fragment -->
```fol
typ[exp] SplitPair: rec = { before: str, after: str };

fun[exp] replace(text: str, from: str, to: str): str
fun[exp] repeat(text: str, times: int): str
fun[exp] reverse(text: str): str
fun[exp] pad_left(text: str, width: int, fill: str): str
fun[exp] pad_right(text: str, width: int, fill: str): str
fun[exp] split(text: str, sep: str): vec[str]
fun[exp] split_once(text: str, sep: str): opt[SplitPair]
fun[exp] split_n(text: str, sep: str, max_parts: int): vec[str]
fun[exp] lines(text: str): vec[str]
fun[exp] words(text: str): vec[str]
fun[exp] wrap(text: str, width: int): vec[str]
fun[exp] join(parts[bor]: vec[str], sep: str): str
fun[exp] to_upper(text: str): str
fun[exp] to_lower(text: str): str
fun[exp] to_int(text: str, fallback: int): int
fun[exp] to_flt(text: str, fallback: flt): flt
fun[exp] parse_flt(text: str): flt / Error
fun[exp] parse_u64(text: str): u64 / Error
```

`to_upper` and `to_lower` are full Unicode mappings, not per-character ASCII:
`straße` uppercases to `STRASSE`, which is one character longer than the input.

`to_int` and `to_flt` take a fallback for lenient parsing; `parse_flt` and
`parse_u64` report a structured `std::os::Error` (`ERR_PARSE`) on malformed or
out-of-range input.

`wrap` fills lines of at most `width` columns with the words of a text. The line
breaks of the text stay, an empty line included, and a word wider than a line is cut.

**Padding counts characters.** For a table containing wide text, compute the
width with `display_width` instead; `日本` is 6 bytes, 2 characters, and 4
terminal columns.

### Normalization

The same word can be typed two ways, and they do not compare equal:

<!-- fol: fragment -->
```fol
fun[exp] nfc(text: str): str
fun[exp] nfd(text: str): str
fun[exp] nfkc(text: str): str
fun[exp] nfkd(text: str): str
fun[exp] is_nfc(text: str): bol
fun[exp] same_text(left: str, right: str): bol
fun[exp] search_key(text: str): str
```

`same_text` is the one to reach for when comparing anything a person typed:

```fol
var typed: str = "e\u{0301}llo";
var stored: str = "éllo";
// typed == stored                      is false
// std::strn::same_text(typed, stored)  is true
```

`search_key` folds case and compatibility variants for duplicate detection and
search indexes.

## `std::chars` — characters

<!-- fol: fragment -->
```fol
fun[exp] code(value: chr): int
fun[exp] from_code(value: int): chr
fun[exp] is_digit(value: chr): bol
fun[exp] is_alpha(value: chr): bol
fun[exp] is_alnum(value: chr): bol
fun[exp] is_upper(value: chr): bol
fun[exp] is_lower(value: chr): bol
fun[exp] is_space(value: chr): bol
fun[exp] is_hex_digit(value: chr): bol
fun[exp] to_upper(value: chr): chr
fun[exp] to_lower(value: chr): chr
fun[exp] display_width(value: chr): int
fun[exp] digit_value(value: chr): int
```

The classifiers are Unicode-aware: `is_alpha` accepts `é` and `is_space` accepts
a non-breaking space. `display_width` returns the terminal column width of a
single character (`0`, `1`, or `2`). `digit_value` yields `-1` for a character
that is not a digit. `from_code` faults on a surrogate or out-of-range scalar.

## `std::fmt` — numbers to text

<!-- fol: fragment -->
```fol
fun[exp] int_to_str(value: int): str
fun[exp] float_to_str(value: flt, decimals: int): str
fun[exp] flt_exact(value: flt): str
fun[exp] format_flt(value: flt, decimals: int, width: int): str
fun[exp] bol_to_str(value: bol): str
fun[exp] digit_count(value: int): int
fun[exp] pad_int(value: int, width: int): str
fun[exp] with_thousands(value: int, sep: str): str
fun[exp] to_radix(value: int, radix: int): str
fun[exp] to_hex(value: int): str
fun[exp] to_bin(value: int): str
fun[exp] to_oct(value: int): str
fun[exp] align_left(text: str, width: int, fill: str): str
fun[exp] align_right(text: str, width: int, fill: str): str
fun[exp] align_center(text: str, width: int, fill: str): str
```

`to_radix` handles bases 2 through 36 using `0-9a-z`; `to_hex`, `to_bin`, and
`to_oct` are the usual three named.

`pad_int` pads with **zeros**, not spaces — it is for fixed-width numeric fields
such as timestamps and identifiers. For column alignment use `align_left`,
`align_right`, `align_center`, or `format_flt`.

```fol
var stamp: str = std::fmt::pad_int(42, 6) + " " + std::fmt::to_hex(255);
// "000042 ff"
```

For floats, `float_to_str` takes a fixed number of decimals; `flt_exact` emits
the shortest text that parses back to the identical float value.
