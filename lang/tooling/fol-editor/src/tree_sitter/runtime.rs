//! Safe wrappers over the vendored tree-sitter C runtime (`tree-sitter/runtime`).
//!
//! Mirrors the subset of the `tree-sitter` 0.26.11 Rust binding that the
//! editor uses: parsing, node inspection, and query captures with the
//! binding's text predicates and error messages.

use super::regex::{Regex, RegexError};
use std::ffi::{c_char, c_void, CStr};
use std::fmt;
use std::marker::PhantomData;
use std::ptr::NonNull;

const LANGUAGE_VERSION: usize = 15;
const MIN_COMPATIBLE_LANGUAGE_VERSION: usize = 13;

const PREDICATE_STEP_DONE: u32 = 0;
const PREDICATE_STEP_CAPTURE: u32 = 1;
const PREDICATE_STEP_STRING: u32 = 2;

const QUERY_ERROR_NODE_TYPE: u32 = 2;
const QUERY_ERROR_FIELD: u32 = 3;
const QUERY_ERROR_CAPTURE: u32 = 4;
const QUERY_ERROR_STRUCTURE: u32 = 5;
const QUERY_ERROR_LANGUAGE: u32 = 6;

#[repr(C)]
pub(crate) struct TSLanguage {
    _private: [u8; 0],
}

#[repr(C)]
struct TSParser {
    _private: [u8; 0],
}

#[repr(C)]
struct TSTree {
    _private: [u8; 0],
}

#[repr(C)]
struct TSQuery {
    _private: [u8; 0],
}

#[repr(C)]
struct TSQueryCursor {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TSPoint {
    row: u32,
    column: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TSNode {
    context: [u32; 4],
    id: *const c_void,
    tree: *const TSTree,
}

#[repr(C)]
struct TSTreeCursor {
    tree: *const c_void,
    id: *const c_void,
    context: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TSQueryCapture {
    node: TSNode,
    index: u32,
}

#[repr(C)]
struct TSQueryMatch {
    id: u32,
    pattern_index: u16,
    capture_count: u16,
    captures: *const TSQueryCapture,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TSQueryPredicateStep {
    kind: u32,
    value_id: u32,
}

unsafe extern "C" {
    fn ts_language_abi_version(language: *const TSLanguage) -> u32;
    fn ts_parser_new() -> *mut TSParser;
    fn ts_parser_delete(parser: *mut TSParser);
    fn ts_parser_set_language(parser: *mut TSParser, language: *const TSLanguage) -> bool;
    fn ts_parser_parse_string(
        parser: *mut TSParser,
        old_tree: *const TSTree,
        string: *const c_char,
        length: u32,
    ) -> *mut TSTree;
    fn ts_tree_delete(tree: *mut TSTree);
    fn ts_tree_root_node(tree: *const TSTree) -> TSNode;
    fn ts_node_type(node: TSNode) -> *const c_char;
    fn ts_node_is_named(node: TSNode) -> bool;
    fn ts_node_is_error(node: TSNode) -> bool;
    fn ts_node_is_missing(node: TSNode) -> bool;
    fn ts_node_child_count(node: TSNode) -> u32;
    fn ts_node_start_byte(node: TSNode) -> u32;
    fn ts_node_end_byte(node: TSNode) -> u32;
    fn ts_node_start_point(node: TSNode) -> TSPoint;
    fn ts_node_end_point(node: TSNode) -> TSPoint;
    fn ts_node_string(node: TSNode) -> *mut c_char;
    fn ts_tree_cursor_new(node: TSNode) -> TSTreeCursor;
    fn ts_tree_cursor_delete(cursor: *mut TSTreeCursor);
    fn ts_tree_cursor_reset(cursor: *mut TSTreeCursor, node: TSNode);
    fn ts_tree_cursor_current_node(cursor: *const TSTreeCursor) -> TSNode;
    fn ts_tree_cursor_goto_first_child(cursor: *mut TSTreeCursor) -> bool;
    fn ts_tree_cursor_goto_next_sibling(cursor: *mut TSTreeCursor) -> bool;
    fn ts_query_new(
        language: *const TSLanguage,
        source: *const c_char,
        source_len: u32,
        error_offset: *mut u32,
        error_type: *mut u32,
    ) -> *mut TSQuery;
    fn ts_query_delete(query: *mut TSQuery);
    fn ts_query_pattern_count(query: *const TSQuery) -> u32;
    fn ts_query_capture_count(query: *const TSQuery) -> u32;
    fn ts_query_string_count(query: *const TSQuery) -> u32;
    fn ts_query_start_byte_for_pattern(query: *const TSQuery, pattern_index: u32) -> u32;
    fn ts_query_predicates_for_pattern(
        query: *const TSQuery,
        pattern_index: u32,
        step_count: *mut u32,
    ) -> *const TSQueryPredicateStep;
    fn ts_query_capture_name_for_id(
        query: *const TSQuery,
        index: u32,
        length: *mut u32,
    ) -> *const c_char;
    fn ts_query_string_value_for_id(
        query: *const TSQuery,
        index: u32,
        length: *mut u32,
    ) -> *const c_char;
    fn ts_query_cursor_new() -> *mut TSQueryCursor;
    fn ts_query_cursor_delete(cursor: *mut TSQueryCursor);
    fn ts_query_cursor_exec(cursor: *mut TSQueryCursor, query: *const TSQuery, node: TSNode);
    fn ts_query_cursor_next_capture(
        cursor: *mut TSQueryCursor,
        query_match: *mut TSQueryMatch,
        capture_index: *mut u32,
    ) -> bool;
    fn ts_query_cursor_remove_match(cursor: *mut TSQueryCursor, match_id: u32);
    fn free(pointer: *mut c_void);
}

pub(crate) struct Language(*const TSLanguage);

impl Language {
    /// # Safety
    /// `pointer` must come from a generated `tree_sitter_*` language function.
    pub(crate) unsafe fn from_raw(pointer: *const TSLanguage) -> Self {
        Self(pointer)
    }

    fn abi_version(&self) -> usize {
        unsafe { ts_language_abi_version(self.0) as usize }
    }
}

#[derive(Debug)]
pub(crate) struct LanguageError(usize);

impl fmt::Display for LanguageError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "Incompatible language version {}. Expected minimum {MIN_COMPATIBLE_LANGUAGE_VERSION}, maximum {LANGUAGE_VERSION}",
            self.0
        )
    }
}

pub(crate) struct Parser(NonNull<TSParser>);

impl Parser {
    pub(crate) fn new() -> Self {
        Self(NonNull::new(unsafe { ts_parser_new() }).expect("ts_parser_new returned null"))
    }

    pub(crate) fn set_language(&mut self, language: &Language) -> Result<(), LanguageError> {
        let version = language.abi_version();
        if !(MIN_COMPATIBLE_LANGUAGE_VERSION..=LANGUAGE_VERSION).contains(&version) {
            return Err(LanguageError(version));
        }
        if !unsafe { ts_parser_set_language(self.0.as_ptr(), language.0) } {
            return Err(LanguageError(version));
        }
        Ok(())
    }

    pub(crate) fn parse(&mut self, text: &str) -> Option<Tree> {
        let len = u32::try_from(text.len()).ok()?;
        let tree = unsafe {
            ts_parser_parse_string(
                self.0.as_ptr(),
                std::ptr::null(),
                text.as_ptr().cast::<c_char>(),
                len,
            )
        };
        NonNull::new(tree).map(Tree)
    }
}

impl Drop for Parser {
    fn drop(&mut self) {
        unsafe { ts_parser_delete(self.0.as_ptr()) }
    }
}

pub(crate) struct Tree(NonNull<TSTree>);

impl Tree {
    pub(crate) fn root_node(&self) -> Node<'_> {
        Node(unsafe { ts_tree_root_node(self.0.as_ptr()) }, PhantomData)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        unsafe { ts_tree_delete(self.0.as_ptr()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Point {
    pub row: usize,
    pub column: usize,
}

impl From<TSPoint> for Point {
    fn from(point: TSPoint) -> Self {
        Self {
            row: point.row as usize,
            column: point.column as usize,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Node<'tree>(TSNode, PhantomData<&'tree Tree>);

impl<'tree> Node<'tree> {
    pub(crate) fn kind(self) -> &'static str {
        unsafe { CStr::from_ptr(ts_node_type(self.0)) }
            .to_str()
            .expect("tree-sitter node kinds are UTF-8")
    }

    pub(crate) fn is_named(self) -> bool {
        unsafe { ts_node_is_named(self.0) }
    }

    pub(crate) fn is_error(self) -> bool {
        unsafe { ts_node_is_error(self.0) }
    }

    pub(crate) fn is_missing(self) -> bool {
        unsafe { ts_node_is_missing(self.0) }
    }

    fn child_count(self) -> usize {
        unsafe { ts_node_child_count(self.0) as usize }
    }

    fn byte_range(self) -> std::ops::Range<usize> {
        unsafe { ts_node_start_byte(self.0) as usize..ts_node_end_byte(self.0) as usize }
    }

    pub(crate) fn start_position(self) -> Point {
        unsafe { ts_node_start_point(self.0) }.into()
    }

    pub(crate) fn end_position(self) -> Point {
        unsafe { ts_node_end_point(self.0) }.into()
    }

    pub(crate) fn utf8_text<'a>(self, source: &'a [u8]) -> Option<&'a str> {
        source
            .get(self.byte_range())
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
    }

    pub(crate) fn to_sexp(self) -> String {
        let pointer = unsafe { ts_node_string(self.0) };
        let result = unsafe { CStr::from_ptr(pointer) }
            .to_str()
            .expect("tree-sitter s-expressions are UTF-8")
            .to_string();
        unsafe { free(pointer.cast::<c_void>()) };
        result
    }

    pub(crate) fn walk(self) -> TreeCursor<'tree> {
        TreeCursor(unsafe { ts_tree_cursor_new(self.0) }, PhantomData)
    }

    pub(crate) fn children<'cursor>(
        self,
        cursor: &'cursor mut TreeCursor<'tree>,
    ) -> impl Iterator<Item = Node<'tree>> + 'cursor {
        unsafe {
            ts_tree_cursor_reset(&mut cursor.0, self.0);
            ts_tree_cursor_goto_first_child(&mut cursor.0);
        }
        (0..self.child_count()).map(move |_| {
            let node = Node(
                unsafe { ts_tree_cursor_current_node(&cursor.0) },
                PhantomData,
            );
            unsafe { ts_tree_cursor_goto_next_sibling(&mut cursor.0) };
            node
        })
    }
}

pub(crate) struct TreeCursor<'tree>(TSTreeCursor, PhantomData<&'tree Tree>);

impl Drop for TreeCursor<'_> {
    fn drop(&mut self) {
        unsafe { ts_tree_cursor_delete(&mut self.0) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueryErrorKind {
    Syntax,
    NodeType,
    Field,
    Capture,
    Predicate,
    Structure,
    Language,
}

#[derive(Debug)]
pub(crate) struct QueryError {
    row: usize,
    column: usize,
    message: String,
    kind: QueryErrorKind,
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let msg = match self.kind {
            QueryErrorKind::Field => "Invalid field name ",
            QueryErrorKind::NodeType => "Invalid node type ",
            QueryErrorKind::Capture => "Invalid capture name ",
            QueryErrorKind::Predicate => "Invalid predicate: ",
            QueryErrorKind::Structure => "Impossible pattern:\n",
            QueryErrorKind::Syntax => "Invalid syntax:\n",
            QueryErrorKind::Language => "",
        };
        if msg.is_empty() {
            write!(f, "{}", self.message)
        } else {
            write!(
                f,
                "Query error at {}:{}. {}{}",
                self.row + 1,
                self.column + 1,
                msg,
                self.message
            )
        }
    }
}

fn predicate_error(row: usize, message: String) -> QueryError {
    QueryError {
        kind: QueryErrorKind::Predicate,
        row,
        column: 0,
        message,
    }
}

enum TextPredicate {
    EqCapture(u32, u32, bool, bool),
    EqString(u32, Box<str>, bool, bool),
    MatchString(u32, Regex, bool, bool),
    AnyString(u32, Box<[Box<str>]>, bool),
}

pub(crate) struct Query {
    ptr: NonNull<TSQuery>,
    capture_names: Box<[Box<str>]>,
    text_predicates: Box<[Box<[TextPredicate]>]>,
}

impl Drop for Query {
    fn drop(&mut self) {
        unsafe { ts_query_delete(self.ptr.as_ptr()) }
    }
}

struct RawQuery(*mut TSQuery);

impl Drop for RawQuery {
    fn drop(&mut self) {
        unsafe { ts_query_delete(self.0) }
    }
}

impl Query {
    pub(crate) fn new(language: &Language, source: &str) -> Result<Self, QueryError> {
        let raw = RawQuery(Self::compile(language, source)?);
        let ptr = raw.0;
        let string_count = unsafe { ts_query_string_count(ptr) };
        let capture_count = unsafe { ts_query_capture_count(ptr) };
        let pattern_count = unsafe { ts_query_pattern_count(ptr) as usize };

        let mut capture_names = Vec::with_capacity(capture_count as usize);
        for index in 0..capture_count {
            let mut length = 0u32;
            let name = unsafe { ts_query_capture_name_for_id(ptr, index, &mut length) };
            let text =
                read_query_c_str(name, length, QueryErrorKind::Capture, "capture name", index)?;
            capture_names.push(text);
        }
        let mut string_values = Vec::with_capacity(string_count as usize);
        for index in 0..string_count {
            let mut length = 0u32;
            let value = unsafe { ts_query_string_value_for_id(ptr, index, &mut length) };
            let text =
                read_query_c_str(value, length, QueryErrorKind::Syntax, "string value", index)?;
            string_values.push(text);
        }

        let mut text_predicates_vec = Vec::with_capacity(pattern_count);
        for pattern in 0..pattern_count {
            let steps = unsafe {
                let mut length = 0u32;
                let steps = ts_query_predicates_for_pattern(ptr, pattern as u32, &mut length);
                if length > 0 {
                    std::slice::from_raw_parts(steps, length as usize)
                } else {
                    &[]
                }
            };
            let byte_offset = unsafe { ts_query_start_byte_for_pattern(ptr, pattern as u32) };
            let row = source
                .char_indices()
                .take_while(|(index, _)| *index < byte_offset as usize)
                .filter(|(_, c)| *c == '\n')
                .count();
            let mut text_predicates = Vec::new();
            for predicate in steps.split(|step| step.kind == PREDICATE_STEP_DONE) {
                if predicate.is_empty() {
                    continue;
                }
                if let Some(text_predicate) =
                    parse_predicate(row, predicate, &capture_names, &string_values)?
                {
                    text_predicates.push(text_predicate);
                }
            }
            text_predicates_vec.push(text_predicates.into_boxed_slice());
        }

        std::mem::forget(raw);
        Ok(Self {
            ptr: NonNull::new(ptr).expect("compiled query is non-null"),
            capture_names: capture_names.into_boxed_slice(),
            text_predicates: text_predicates_vec.into_boxed_slice(),
        })
    }

    fn compile(language: &Language, source: &str) -> Result<*mut TSQuery, QueryError> {
        let source_len = u32::try_from(source.len()).map_err(|_| QueryError {
            row: 0,
            column: 0,
            message: "Query source exceeds u32::MAX bytes".to_string(),
            kind: QueryErrorKind::Syntax,
        })?;
        let mut error_offset = 0u32;
        let mut error_type = 0u32;
        let ptr = unsafe {
            ts_query_new(
                language.0,
                source.as_ptr().cast::<c_char>(),
                source_len,
                &mut error_offset,
                &mut error_type,
            )
        };
        if !ptr.is_null() {
            return Ok(ptr);
        }
        if error_type == QUERY_ERROR_LANGUAGE {
            return Err(QueryError {
                row: 0,
                column: 0,
                message: LanguageError(language.abi_version()).to_string(),
                kind: QueryErrorKind::Language,
            });
        }

        let mut offset = (error_offset as usize).min(source.len());
        while offset > 0 && !source.is_char_boundary(offset) {
            offset -= 1;
        }
        let mut line_start = 0usize;
        let mut row = 0usize;
        let mut line_containing_error = None;
        for raw_line in source.split('\n') {
            let line_end = line_start + raw_line.len() + 1;
            if line_end > offset {
                line_containing_error = Some(raw_line.strip_suffix('\r').unwrap_or(raw_line));
                break;
            }
            line_start = line_end;
            row += 1;
        }
        let column = offset.saturating_sub(line_start);

        let (message, kind) = match error_type {
            QUERY_ERROR_NODE_TYPE | QUERY_ERROR_FIELD | QUERY_ERROR_CAPTURE => {
                let suffix = source.split_at(offset).1;
                let in_quotes = offset > 0 && source.as_bytes()[offset - 1] == b'"';
                let mut backslashes = 0;
                let end_offset = suffix
                    .find(|c| {
                        if in_quotes {
                            if c == '"' && backslashes % 2 == 0 {
                                true
                            } else if c == '\\' {
                                backslashes += 1;
                                false
                            } else {
                                backslashes = 0;
                                false
                            }
                        } else {
                            !char::is_alphanumeric(c) && c != '_' && c != '-'
                        }
                    })
                    .unwrap_or(suffix.len());
                (
                    format!("\"{}\"", suffix.split_at(end_offset).0),
                    match error_type {
                        QUERY_ERROR_NODE_TYPE => QueryErrorKind::NodeType,
                        QUERY_ERROR_FIELD => QueryErrorKind::Field,
                        _ => QueryErrorKind::Capture,
                    },
                )
            }
            _ => (
                line_containing_error.map_or_else(
                    || "Unexpected EOF".to_string(),
                    |line| {
                        let caret = column.min(line.len());
                        line.to_string() + "\n" + &" ".repeat(caret) + "^"
                    },
                ),
                if error_type == QUERY_ERROR_STRUCTURE {
                    QueryErrorKind::Structure
                } else {
                    QueryErrorKind::Syntax
                },
            ),
        };
        Err(QueryError {
            row,
            column,
            message,
            kind,
        })
    }

    pub(crate) fn capture_names(&self) -> &[Box<str>] {
        &self.capture_names
    }
}

fn read_query_c_str(
    ptr: *const c_char,
    length: u32,
    kind: QueryErrorKind,
    label: &str,
    index: u32,
) -> Result<Box<str>, QueryError> {
    if length == 0 {
        return Ok(Box::<str>::from(""));
    }
    if ptr.is_null() {
        return Err(QueryError {
            row: 0,
            column: 0,
            message: format!("{label} {index} returned null pointer"),
            kind,
        });
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), length as usize) };
    let text = std::str::from_utf8(bytes).map_err(|error| QueryError {
        row: 0,
        column: 0,
        message: format!("{label} {index} is not valid UTF-8: {error}"),
        kind,
    })?;
    Ok(Box::<str>::from(text))
}

fn parse_predicate(
    row: usize,
    p: &[TSQueryPredicateStep],
    capture_names: &[Box<str>],
    string_values: &[Box<str>],
) -> Result<Option<TextPredicate>, QueryError> {
    if p[0].kind != PREDICATE_STEP_STRING {
        return Err(predicate_error(
            row,
            format!(
                "Expected predicate to start with a function name. Got @{}.",
                capture_names[p[0].value_id as usize],
            ),
        ));
    }

    let operator_name = &*string_values[p[0].value_id as usize];
    let predicate = match operator_name {
        "eq?" | "not-eq?" | "any-eq?" | "any-not-eq?" => {
            if p.len() != 3 {
                return Err(predicate_error(
                    row,
                    format!(
                        "Wrong number of arguments to #eq? predicate. Expected 2, got {}.",
                        p.len() - 1
                    ),
                ));
            }
            if p[1].kind != PREDICATE_STEP_CAPTURE {
                return Err(predicate_error(
                    row,
                    format!(
                    "First argument to #eq? predicate must be a capture name. Got literal \"{}\".",
                    string_values[p[1].value_id as usize],
                ),
                ));
            }
            let is_positive = operator_name == "eq?" || operator_name == "any-eq?";
            let match_all = matches!(operator_name, "eq?" | "not-eq?");
            if p[2].kind == PREDICATE_STEP_CAPTURE {
                TextPredicate::EqCapture(p[1].value_id, p[2].value_id, is_positive, match_all)
            } else {
                TextPredicate::EqString(
                    p[1].value_id,
                    string_values[p[2].value_id as usize].clone(),
                    is_positive,
                    match_all,
                )
            }
        }

        "match?" | "not-match?" | "any-match?" | "any-not-match?" => {
            if p.len() != 3 {
                return Err(predicate_error(
                    row,
                    format!(
                        "Wrong number of arguments to #match? predicate. Expected 2, got {}.",
                        p.len() - 1
                    ),
                ));
            }
            if p[1].kind != PREDICATE_STEP_CAPTURE {
                return Err(predicate_error(row, format!(
                    "First argument to #match? predicate must be a capture name. Got literal \"{}\".",
                    string_values[p[1].value_id as usize],
                )));
            }
            if p[2].kind == PREDICATE_STEP_CAPTURE {
                return Err(predicate_error(
                    row,
                    format!(
                        "Second argument to #match? predicate must be a literal. Got capture @{}.",
                        capture_names[p[2].value_id as usize],
                    ),
                ));
            }
            let is_positive = operator_name == "match?" || operator_name == "any-match?";
            let match_all = matches!(operator_name, "match?" | "not-match?");
            let regex = &*string_values[p[2].value_id as usize];
            let compiled = Regex::new(regex).map_err(|error| match error {
                RegexError::Invalid(_) => predicate_error(row, format!("Invalid regex '{regex}'")),
                RegexError::Unsupported(detail) => {
                    predicate_error(row, format!("Unsupported regex '{regex}': {detail}"))
                }
            })?;
            TextPredicate::MatchString(p[1].value_id, compiled, is_positive, match_all)
        }

        "set!" | "is?" | "is-not?" => {
            check_property(row, operator_name, capture_names, string_values, &p[1..])?;
            return Ok(None);
        }

        "any-of?" | "not-any-of?" => {
            if p.len() < 2 {
                return Err(predicate_error(
                    row,
                    format!(
                    "Wrong number of arguments to #any-of? predicate. Expected at least 1, got {}.",
                    p.len() - 1
                ),
                ));
            }
            if p[1].kind != PREDICATE_STEP_CAPTURE {
                return Err(predicate_error(row, format!(
                    "First argument to #any-of? predicate must be a capture name. Got literal \"{}\".",
                    string_values[p[1].value_id as usize],
                )));
            }
            let mut values = Vec::new();
            for arg in &p[2..] {
                if arg.kind == PREDICATE_STEP_CAPTURE {
                    return Err(predicate_error(
                        row,
                        format!(
                            "Arguments to #any-of? predicate must be literals. Got capture @{}.",
                            capture_names[arg.value_id as usize],
                        ),
                    ));
                }
                values.push(string_values[arg.value_id as usize].clone());
            }
            TextPredicate::AnyString(
                p[1].value_id,
                values.into_boxed_slice(),
                operator_name == "any-of?",
            )
        }

        _ => return Ok(None),
    };
    Ok(Some(predicate))
}

fn check_property(
    row: usize,
    function_name: &str,
    capture_names: &[Box<str>],
    string_values: &[Box<str>],
    args: &[TSQueryPredicateStep],
) -> Result<(), QueryError> {
    if args.is_empty() || args.len() > 3 {
        return Err(predicate_error(
            row,
            format!(
                "Wrong number of arguments to {function_name} predicate. Expected 1 to 3, got {}.",
                args.len(),
            ),
        ));
    }

    let mut capture_id = None;
    let mut key = None;
    let mut value = None;
    for arg in args {
        if arg.kind == PREDICATE_STEP_CAPTURE {
            if capture_id.is_some() {
                return Err(predicate_error(
                    row,
                    format!(
                        "Invalid arguments to {function_name} predicate. Unexpected second capture name @{}",
                        capture_names[arg.value_id as usize]
                    ),
                ));
            }
            capture_id = Some(arg.value_id);
        } else if key.is_none() {
            key = Some(&*string_values[arg.value_id as usize]);
        } else if value.is_none() {
            value = Some(&*string_values[arg.value_id as usize]);
        } else {
            return Err(predicate_error(
                row,
                format!(
                    "Invalid arguments to {function_name} predicate. Unexpected third argument @{}",
                    string_values[arg.value_id as usize]
                ),
            ));
        }
    }

    if key.is_some() {
        Ok(())
    } else {
        Err(predicate_error(
            row,
            format!("Invalid arguments to {function_name} predicate. Missing key argument"),
        ))
    }
}

pub(crate) struct QueryCursor(NonNull<TSQueryCursor>);

impl QueryCursor {
    pub(crate) fn new() -> Self {
        Self(
            NonNull::new(unsafe { ts_query_cursor_new() })
                .expect("ts_query_cursor_new returned null"),
        )
    }

    pub(crate) fn captures<'a, 'tree>(
        &'a mut self,
        query: &'a Query,
        node: Node<'tree>,
        text: &'a [u8],
    ) -> QueryCaptures<'a, 'tree> {
        unsafe { ts_query_cursor_exec(self.0.as_ptr(), query.ptr.as_ptr(), node.0) };
        QueryCaptures {
            cursor: self,
            query,
            text,
            _tree: PhantomData,
        }
    }
}

impl Drop for QueryCursor {
    fn drop(&mut self) {
        unsafe { ts_query_cursor_delete(self.0.as_ptr()) }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct QueryCapture<'tree> {
    pub node: Node<'tree>,
    pub index: u32,
}

pub(crate) struct QueryCaptures<'a, 'tree> {
    cursor: &'a mut QueryCursor,
    query: &'a Query,
    text: &'a [u8],
    _tree: PhantomData<&'tree Tree>,
}

impl<'tree> Iterator for QueryCaptures<'_, 'tree> {
    type Item = QueryCapture<'tree>;

    fn next(&mut self) -> Option<Self::Item> {
        let cursor = self.cursor.0.as_ptr();
        loop {
            let mut capture_index = 0u32;
            let mut raw = TSQueryMatch {
                id: 0,
                pattern_index: 0,
                capture_count: 0,
                captures: std::ptr::null(),
            };
            if !unsafe { ts_query_cursor_next_capture(cursor, &mut raw, &mut capture_index) } {
                return None;
            }
            let captures = if raw.capture_count > 0 {
                unsafe { std::slice::from_raw_parts(raw.captures, raw.capture_count as usize) }
            } else {
                &[]
            };
            if self.satisfies_text_predicates(raw.pattern_index as usize, captures) {
                let capture = captures[capture_index as usize];
                return Some(QueryCapture {
                    node: Node(capture.node, PhantomData),
                    index: capture.index,
                });
            }
            unsafe { ts_query_cursor_remove_match(cursor, raw.id) };
        }
    }
}

impl QueryCaptures<'_, '_> {
    fn node_text(&self, node: TSNode) -> &[u8] {
        self.text
            .get(Node(node, PhantomData).byte_range())
            .unwrap_or(&[])
    }

    fn satisfies_text_predicates(&self, pattern_index: usize, captures: &[TSQueryCapture]) -> bool {
        let nodes = |index: u32| {
            captures
                .iter()
                .filter(move |capture| capture.index == index)
                .map(|capture| capture.node)
        };
        self.query.text_predicates[pattern_index]
            .iter()
            .all(|predicate| match predicate {
                TextPredicate::EqCapture(i, j, is_positive, match_all_nodes) => {
                    let mut nodes_1 = nodes(*i).peekable();
                    let mut nodes_2 = nodes(*j).peekable();
                    while nodes_1.peek().is_some() && nodes_2.peek().is_some() {
                        let (Some(node1), Some(node2)) = (nodes_1.next(), nodes_2.next()) else {
                            break;
                        };
                        let is_positive_match = self.node_text(node1) == self.node_text(node2);
                        if is_positive_match != *is_positive && *match_all_nodes {
                            return false;
                        }
                        if is_positive_match == *is_positive && !*match_all_nodes {
                            return true;
                        }
                    }
                    nodes_1.next().is_none() && nodes_2.next().is_none() && *match_all_nodes
                }
                TextPredicate::EqString(i, s, is_positive, match_all_nodes) => {
                    for node in nodes(*i) {
                        let is_positive_match = self.node_text(node) == s.as_bytes();
                        if is_positive_match != *is_positive && *match_all_nodes {
                            return false;
                        }
                        if is_positive_match == *is_positive && !*match_all_nodes {
                            return true;
                        }
                    }
                    *match_all_nodes
                }
                TextPredicate::MatchString(i, regex, is_positive, match_all_nodes) => {
                    for node in nodes(*i) {
                        let is_positive_match = regex.is_match(self.node_text(node));
                        if is_positive_match != *is_positive && *match_all_nodes {
                            return false;
                        }
                        if is_positive_match == *is_positive && !*match_all_nodes {
                            return true;
                        }
                    }
                    *match_all_nodes
                }
                TextPredicate::AnyString(i, values, is_positive) => {
                    for node in nodes(*i) {
                        let text = self.node_text(node);
                        if values.iter().any(|value| text == value.as_bytes()) != *is_positive {
                            return false;
                        }
                    }
                    true
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Language, Parser, Query, QueryCursor, TSLanguage};

    unsafe extern "C" {
        fn tree_sitter_fol() -> *const TSLanguage;
    }

    fn fol_language() -> Language {
        unsafe { Language::from_raw(tree_sitter_fol()) }
    }

    #[test]
    fn any_eq_and_any_match_reject_non_matching_and_empty_captures() {
        let language = fol_language();
        let source = "fun[] alpha(): int = { return 1; };\n";
        let mut parser = Parser::new();
        parser.set_language(&language).unwrap();
        let tree = parser.parse(source).unwrap();

        let eq_query =
            Query::new(&language, "((identifier) @name (#any-eq? @name \"beta\"))").unwrap();
        let mut cursor = QueryCursor::new();
        let eq_matches: Vec<_> = cursor
            .captures(&eq_query, tree.root_node(), source.as_bytes())
            .collect();
        assert!(eq_matches.is_empty());

        let match_query = Query::new(
            &language,
            "((identifier) @name (#any-match? @name \"^beta$\"))",
        )
        .unwrap();
        let match_results: Vec<_> = cursor
            .captures(&match_query, tree.root_node(), source.as_bytes())
            .collect();
        assert!(match_results.is_empty());

        let empty_capture_query = Query::new(
            &language,
            "(fun_decl declaration: (plain_fun_decl name: (identifier) @fn_name generics: (generic_params)? @missing) (#any-eq? @missing \"anything\"))",
        )
        .unwrap();
        let empty_results: Vec<_> = cursor
            .captures(&empty_capture_query, tree.root_node(), source.as_bytes())
            .collect();
        assert!(empty_results.is_empty());
    }

    #[test]
    fn utf8_text_handles_short_buffer_without_panicking() {
        let language = fol_language();
        let source = "fun[] alpha(): int = { return 1; };\n";
        let mut parser = Parser::new();
        parser.set_language(&language).unwrap();
        let tree = parser.parse(source).unwrap();
        assert_eq!(tree.root_node().utf8_text(b"short"), None);
    }

    #[test]
    fn query_compile_handles_crlf_error_offsets() {
        let language = fol_language();
        let bad_query = "(identifier) @a\r\n(identifier) @b\r\n(not_a_real_node_kind) @c\r\n";
        let err = Query::new(&language, bad_query)
            .err()
            .expect("query should fail");
        assert_eq!(err.row, 2);
        assert!(err.to_string().contains("not_a_real_node_kind"));

        let syntax_bad = "(identifier) @a\r\n(\r\n";
        let syntax_err = Query::new(&language, syntax_bad)
            .err()
            .expect("syntax should fail");
        assert!(!syntax_err.to_string().is_empty());
    }
}
