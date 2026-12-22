//! C-ABI entrypoints behind directly emitted C imports.

use super::{
    abort_fault, alloc_c_str_from_fol_str, cow_str_from_c_str, cstr_input, fol_rt_alloc,
    fol_rt_closure_drop, fol_rt_closure_retain, fol_rt_free, normalize_align, write_c_str, FolCStr,
    FolCVec,
};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread::ThreadId;

/// A routine value: its code address and its environment address.
type Closure = [usize; 2];

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Prints `text` with its first `{}` replaced by `value` and ends the process.
#[no_mangle]
pub extern "C" fn fol_rt_foreign_fault(text: *const u8, len: u64, value: u64) -> ! {
    let text = unsafe { cow_str_from_c_str(text, len) };
    abort_fault(&text.replacen("{}", &value.to_string(), 1))
}

/// Prints `text` like `fol_rt_foreign_fault` and aborts the process.
#[no_mangle]
pub extern "C" fn fol_rt_foreign_abort(text: *const u8, len: u64, value: u64) -> ! {
    let text = unsafe { cow_str_from_c_str(text, len) };
    eprintln!("{}", text.replacen("{}", &value.to_string(), 1));
    std::process::abort()
}

/// Refuses text holding a NUL byte by aborting with `fault`.
#[no_mangle]
pub extern "C" fn fol_rt_foreign_text_check(
    ptr: *const u8,
    len: u64,
    fault: *const u8,
    fault_len: u64,
) {
    let (bytes, _) = cstr_input(ptr, len);
    if bytes.contains(&0) {
        fol_rt_foreign_abort(fault, fault_len, 0);
    }
}

pub const FOREIGN_BUFFER_OK: u64 = 0;
pub const FOREIGN_BUFFER_EMPTY: u64 = 1;
pub const FOREIGN_BUFFER_NULL: u64 = 2;
pub const FOREIGN_BUFFER_BAD_CAPACITY: u64 = 3;
pub const FOREIGN_BUFFER_BAD_LENGTH: u64 = 4;
pub const FOREIGN_BUFFER_OVERRUN: u64 = 5;
pub const FOREIGN_BUFFER_UNALIGNED: u64 = 6;

/// Classifies a buffer a provider reported. `capacity` below `-1` or a
/// negative `len` is invalid; `capacity == -1` with `has_capacity == 0` is unused.
#[no_mangle]
pub extern "C" fn fol_rt_foreign_buffer_check(
    ptr: *const u8,
    len: i64,
    capacity: i64,
    has_capacity: u8,
    elem_size: u64,
    elem_align: u64,
) -> u64 {
    if ptr.is_null() {
        return if len == 0 {
            FOREIGN_BUFFER_EMPTY
        } else {
            FOREIGN_BUFFER_NULL
        };
    }
    if has_capacity != 0 && capacity < 0 {
        return FOREIGN_BUFFER_BAD_CAPACITY;
    }
    let fits = u64::try_from(len)
        .ok()
        .and_then(|count| count.checked_mul(elem_size))
        .is_some_and(|bytes| bytes <= i64::MAX as u64);
    if !fits {
        return FOREIGN_BUFFER_BAD_LENGTH;
    }
    if has_capacity != 0 && len > capacity {
        return FOREIGN_BUFFER_OVERRUN;
    }
    if !(ptr as usize).is_multiple_of(normalize_align(elem_align)) {
        return FOREIGN_BUFFER_UNALIGNED;
    }
    FOREIGN_BUFFER_OK
}

/// Copies `count` provider elements into an owned vector.
#[no_mangle]
pub extern "C" fn fol_rt_foreign_buffer_copy(
    ptr: *const u8,
    count: u64,
    elem_size: u64,
    elem_align: u64,
    out: *mut FolCVec,
) {
    let count = if ptr.is_null() { 0 } else { count };
    let bytes = count
        .checked_mul(elem_size)
        .unwrap_or_else(|| abort_fault("fol runtime fault: allocation size overflow"));
    let data = fol_rt_alloc(bytes, elem_align);
    unsafe {
        if bytes > 0 {
            std::ptr::copy_nonoverlapping(ptr, data, bytes as usize);
        }
        out.write(FolCVec {
            ptr: data,
            len: count,
            cap: count,
        });
    }
}

/// Addresses lent to a provider for one call, with the strings they point at.
struct ForeignList {
    addresses: Vec<*const u8>,
    _strings: Vec<CString>,
}

/// Address array and owner of a list built for one call.
#[repr(C)]
pub struct FolCForeignList {
    pub addresses: *const *const u8,
    pub owner: *mut c_void,
}

fn publish_list(list: ForeignList, out: *mut FolCForeignList) {
    let owner = Box::into_raw(Box::new(list));
    unsafe {
        out.write(FolCForeignList {
            addresses: (*owner).addresses.as_ptr(),
            owner: owner.cast(),
        });
    }
}

unsafe fn vec_items<'a, T>(vec: *const FolCVec) -> &'a [T] {
    let header = unsafe { &*vec };
    if header.len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(header.ptr.cast(), header.len as usize) }
    }
}

/// Builds a `char **` list from a `vec[str]`; an interior NUL prints `fault`.
#[no_mangle]
pub extern "C" fn fol_rt_foreign_strings_new(
    items: *const FolCVec,
    terminated: u8,
    fault: *const u8,
    fault_len: u64,
    out: *mut FolCForeignList,
) {
    let strings: Vec<CString> = unsafe { vec_items::<FolCStr>(items) }
        .iter()
        .map(|item| {
            let text = unsafe { cow_str_from_c_str(item.ptr, item.len) };
            CString::new(text.as_bytes())
                .unwrap_or_else(|_| fol_rt_foreign_abort(fault, fault_len, 0))
        })
        .collect();
    let mut addresses: Vec<*const u8> = strings.iter().map(|text| text.as_ptr().cast()).collect();
    if terminated != 0 {
        addresses.push(std::ptr::null());
    }
    publish_list(
        ForeignList {
            addresses,
            _strings: strings,
        },
        out,
    );
}

/// Builds a `T **` list from a vector of handles, or of loans of handles.
#[no_mangle]
pub extern "C" fn fol_rt_foreign_handles_new(
    items: *const FolCVec,
    indirect: u8,
    out: *mut FolCForeignList,
) {
    let addresses = unsafe { vec_items::<*const u8>(items) }
        .iter()
        .map(|&item| {
            if indirect != 0 {
                unsafe { *item.cast::<*const u8>() }
            } else {
                item
            }
        })
        .collect();
    publish_list(
        ForeignList {
            addresses,
            _strings: Vec::new(),
        },
        out,
    );
}

#[no_mangle]
pub extern "C" fn fol_rt_foreign_list_free(owner: *mut c_void) {
    if !owner.is_null() {
        drop(unsafe { Box::from_raw(owner.cast::<ForeignList>()) });
    }
}

/// Copies a NULL-terminated `char **` into an owned `vec[str]`.
#[no_mangle]
pub extern "C" fn fol_rt_foreign_text_list(list: *const *const c_char, out: *mut FolCVec) {
    let mut count = 0usize;
    if !list.is_null() {
        while !unsafe { *list.add(count) }.is_null() {
            count += 1;
        }
    }
    let bytes = (count * std::mem::size_of::<FolCStr>()) as u64;
    let data = fol_rt_alloc(bytes, std::mem::align_of::<FolCStr>() as u64);
    for index in 0..count {
        unsafe {
            let text = CStr::from_ptr(*list.add(index))
                .to_string_lossy()
                .into_owned();
            write_c_str(
                data.cast::<FolCStr>().add(index),
                alloc_c_str_from_fol_str(crate::memo::FolStr::from(text)),
            );
        }
    }
    unsafe {
        out.write(FolCVec {
            ptr: data,
            len: count as u64,
            cap: count as u64,
        });
    }
}

/// A kept table's allocation, released with its keeper.
struct KeptTable {
    ptr: usize,
    size: u64,
    align: u64,
}

#[derive(Default)]
struct KeptState {
    /// By installing thread, keeper, and site.
    closures: HashMap<(ThreadId, usize, usize), Closure>,
    tables: HashMap<usize, Vec<KeptTable>>,
    aliases: HashMap<usize, Vec<usize>>,
}

fn kept() -> &'static Mutex<KeptState> {
    static KEPT: OnceLock<Mutex<KeptState>> = OnceLock::new();
    KEPT.get_or_init(Mutex::default)
}

thread_local! {
    static SCOPED: RefCell<Vec<(usize, Closure)>> = const { RefCell::new(Vec::new()) };
    static ACTIVE: RefCell<Vec<(usize, u64)>> = const { RefCell::new(Vec::new()) };
}

/// How many callbacks this thread had lent and was running at one moment.
#[derive(Clone, Copy)]
pub(super) struct Marks {
    scoped: usize,
    active: usize,
}

impl Marks {
    pub(super) fn now() -> Self {
        let scoped = SCOPED.try_with(|scoped| scoped.borrow().len());
        let active = ACTIVE.try_with(|active| active.borrow().len());
        Self {
            scoped: scoped.unwrap_or(0),
            active: active.unwrap_or(0),
        }
    }

    pub(super) fn callback_entered_since(self) -> bool {
        Self::now().active > self.active
    }

    /// Ends every loan made since the marks were taken.
    pub(super) fn restore(self) {
        let _ = SCOPED.try_with(|scoped| scoped.borrow_mut().truncate(self.scoped));
    }
}

/// The provider symbol whose callback is running on this thread, if any.
pub(super) fn active_callback() -> Option<String> {
    let top = ACTIVE
        .try_with(|active| active.borrow().last().copied())
        .ok()
        .flatten()?;
    Some(unsafe { cow_str_from_c_str(top.0 as *const u8, top.1) }.into_owned())
}

/// Lends a closure to `site` until the matching `fol_rt_callback_leave`.
#[no_mangle]
pub extern "C" fn fol_rt_callback_enter(site: *const u8, closure: *const Closure) {
    let closure = unsafe { *closure };
    SCOPED.with(|scoped| scoped.borrow_mut().push((site as usize, closure)));
}

#[no_mangle]
pub extern "C" fn fol_rt_callback_leave(count: u64) {
    SCOPED.with(|scoped| {
        let mut scoped = scoped.borrow_mut();
        let remaining = scoped.len().saturating_sub(count as usize);
        scoped.truncate(remaining);
    });
}

/// Keeps a closure for `keeper` until `fol_rt_callback_release`.
#[no_mangle]
pub extern "C" fn fol_rt_callback_keep(
    keeper: *const u8,
    site: *const u8,
    closure: *const Closure,
) {
    let key = (std::thread::current().id(), keeper as usize, site as usize);
    let closure = unsafe { *closure };
    fol_rt_closure_retain(closure[1] as *mut u8);
    let replaced = lock(kept()).closures.insert(key, closure);
    if let Some([_, env]) = replaced {
        fol_rt_closure_drop(env as *mut u8);
    }
}

/// Hands a table built with `fol_rt_alloc` to `keeper`.
#[no_mangle]
pub extern "C" fn fol_rt_callback_keep_table(
    keeper: *const u8,
    table: *mut u8,
    size: u64,
    align: u64,
) {
    lock(kept())
        .tables
        .entry(keeper as usize)
        .or_default()
        .push(KeptTable {
            ptr: table as usize,
            size,
            align,
        });
}

/// Allocates the context a callback kept by a returned handle is found under.
#[no_mangle]
pub extern "C" fn fol_rt_callback_context_new() -> *mut u8 {
    let context = fol_rt_alloc(8, 8);
    fol_rt_callback_keep_table(context, context, 8, 8);
    context
}

/// Makes releasing `keeper` also release everything kept under `context`.
#[no_mangle]
pub extern "C" fn fol_rt_callback_bind(keeper: *const u8, context: *const u8) {
    lock(kept())
        .aliases
        .entry(keeper as usize)
        .or_default()
        .push(context as usize);
}

/// Drops every closure and table kept by `keeper`.
#[no_mangle]
pub extern "C" fn fol_rt_callback_release(keeper: *const u8) {
    let mut environments = Vec::new();
    let tables: Vec<KeptTable> = {
        let mut state = lock(kept());
        let mut keys = vec![keeper as usize];
        keys.extend(state.aliases.remove(&(keeper as usize)).unwrap_or_default());
        state.closures.retain(|(_, owner, _), closure| {
            let released = keys.contains(owner);
            if released {
                environments.push(closure[1]);
            }
            !released
        });
        keys.iter()
            .filter_map(|key| state.tables.remove(key))
            .flatten()
            .collect()
    };
    for env in environments {
        fol_rt_closure_drop(env as *mut u8);
    }
    for table in tables {
        fol_rt_free(table.ptr as *mut u8, table.size, table.align);
    }
}

/// Finds the closure a provider is invoking and marks its callback active.
///
/// `kind` is 0 for a context-free scoped callback, 1 for a scoped one whose
/// context must be non-null, and 2 for one kept under `context`.
#[no_mangle]
pub extern "C" fn fol_rt_callback_begin(
    kind: u64,
    context: *const u8,
    site: *const u8,
    symbol: *const u8,
    symbol_len: u64,
    out: *mut Closure,
) {
    let name = || unsafe { cow_str_from_c_str(symbol, symbol_len) };
    if kind != 0 && context.is_null() {
        crate::abi::callback_context_invalid(&name());
    }
    let closure = if kind == 2 {
        let key = (std::thread::current().id(), context as usize, site as usize);
        lock(kept()).closures.get(&key).copied()
    } else {
        SCOPED.with(|scoped| {
            scoped
                .borrow()
                .iter()
                .rev()
                .find(|(owner, _)| *owner == site as usize)
                .map(|(_, closure)| *closure)
        })
    };
    let Some(closure) = closure else {
        crate::abi::callback_invoked_out_of_scope(&name());
    };
    unsafe { out.write(closure) };
    ACTIVE.with(|active| active.borrow_mut().push((symbol as usize, symbol_len)));
}

#[no_mangle]
pub extern "C" fn fol_rt_callback_end() {
    ACTIVE.with(|active| {
        active.borrow_mut().pop();
    });
}

extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

const RTLD_NOW: c_int = 2;

/// The library open behind one import, and the last failure to open one.
#[derive(Default)]
struct DynamicImport {
    open: Option<(String, usize)>,
    error: String,
}

/// Counts every library opened, so cached symbols can be told stale.
static DYNAMIC_GENERATION: AtomicU64 = AtomicU64::new(0);

fn dynamic_imports() -> &'static Mutex<HashMap<String, DynamicImport>> {
    static IMPORTS: OnceLock<Mutex<HashMap<String, DynamicImport>>> = OnceLock::new();
    IMPORTS.get_or_init(Mutex::default)
}

/// Reads the alias and default library every dynamic hook is given.
unsafe fn import_names<'a>(
    alias: *const c_char,
    soname: *const u8,
    len: u64,
) -> (String, Cow<'a, str>) {
    let alias = unsafe { CStr::from_ptr(alias) };
    (alias.to_string_lossy().into_owned(), unsafe {
        cow_str_from_c_str(soname, len)
    })
}

/// Opens `path` for the import `alias`, whose default library is `soname`.
fn open_library(alias: &str, soname: &str, path: Option<&str>) -> Result<usize, String> {
    let mut imports = lock(dynamic_imports());
    let import = imports.entry(alias.to_string()).or_default();
    if let Some((open, handle)) = &import.open {
        if path.is_none_or(|path| path == open) {
            return Ok(*handle);
        }
    }
    let path = path.unwrap_or(soname);
    let name = CString::new(path).map_err(|_| "library path contains interior NUL".to_string())?;
    let handle = unsafe { dlopen(name.as_ptr(), RTLD_NOW) };
    if handle.is_null() {
        let error = unsafe { dlerror() };
        import.error = if error.is_null() {
            "dlopen failed".to_string()
        } else {
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned()
        };
        return Err(import.error.clone());
    }
    import.error.clear();
    import.open = Some((path.to_string(), handle as usize));
    DYNAMIC_GENERATION.fetch_add(1, Ordering::AcqRel);
    Ok(handle as usize)
}

#[no_mangle]
pub extern "C" fn fol_rt_dynamic_generation() -> u64 {
    DYNAMIC_GENERATION.load(Ordering::Acquire)
}

#[no_mangle]
pub extern "C" fn fol_rt_dynamic_load(
    alias: *const c_char,
    soname: *const u8,
    len: u64,
    path: *const c_char,
) -> u8 {
    if path.is_null() {
        return 0;
    }
    let (alias, soname) = unsafe { import_names(alias, soname, len) };
    let path = unsafe { CStr::from_ptr(path) }.to_string_lossy();
    u8::from(open_library(&alias, &soname, Some(&path)).is_ok())
}

#[no_mangle]
pub extern "C" fn fol_rt_dynamic_available(
    alias: *const c_char,
    soname: *const u8,
    len: u64,
) -> u8 {
    let (alias, soname) = unsafe { import_names(alias, soname, len) };
    u8::from(open_library(&alias, &soname, None).is_ok())
}

#[no_mangle]
pub extern "C" fn fol_rt_dynamic_error(alias: *const c_char, out: *mut FolCStr) {
    let alias = unsafe { CStr::from_ptr(alias) }.to_string_lossy();
    let error = lock(dynamic_imports())
        .get(alias.as_ref())
        .map(|import| import.error.clone())
        .unwrap_or_default();
    write_c_str(
        out,
        alloc_c_str_from_fol_str(crate::memo::FolStr::from(error)),
    );
}

/// Caches `address` in `{generation, address}` unless a library was opened
/// since `generation` was read. Returns `address`.
#[no_mangle]
pub extern "C" fn fol_rt_dynamic_publish(
    cache: *mut u64,
    generation: u64,
    address: *mut c_void,
) -> *mut c_void {
    let _imports = lock(dynamic_imports());
    if DYNAMIC_GENERATION.load(Ordering::Acquire) == generation {
        unsafe {
            AtomicU64::from_ptr(cache.add(1)).store(address as u64, Ordering::Release);
            AtomicU64::from_ptr(cache).store(generation, Ordering::Release);
        }
    }
    address
}

/// Resolves a NUL-terminated `symbol` in the import's library or ends the process.
#[no_mangle]
pub extern "C" fn fol_rt_dynamic_symbol(
    alias: *const c_char,
    soname: *const u8,
    len: u64,
    symbol: *const c_char,
) -> *mut c_void {
    let (alias, soname) = unsafe { import_names(alias, soname, len) };
    let handle = open_library(&alias, &soname, None).unwrap_or_else(|error| {
        abort_fault(&format!(
            "fol interop fault: failed to dynamically load '{soname}': {error}"
        ))
    });
    let address = unsafe { dlsym(handle as *mut c_void, symbol) };
    if address.is_null() {
        let name = unsafe { CStr::from_ptr(symbol) }.to_string_lossy();
        abort_fault(&format!(
            "fol interop fault: symbol '{name}' not found in '{soname}'"
        ));
    }
    address
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::c_abi::{fol_rt_logic_attempt, fol_rt_panic_div_zero};
    use std::os::unix::process::ExitStatusExt;

    const SITE: u8 = 0;
    const SYMBOL: &str = "qsort";

    extern "C" fn fault_inside_a_callback(_: *mut u8) {
        let closure: Closure = [0; 2];
        let mut found: Closure = [0; 2];
        fol_rt_callback_enter(&SITE, &closure);
        fol_rt_callback_begin(
            0,
            std::ptr::null(),
            &SITE,
            SYMBOL.as_ptr(),
            SYMBOL.len() as u64,
            &mut found,
        );
        fol_rt_panic_div_zero();
    }

    extern "C" fn fault_beside_a_lent_callback(_: *mut u8) {
        let closure: Closure = [0; 2];
        fol_rt_callback_enter(&SITE, &closure);
        fol_rt_panic_div_zero();
    }

    /// A fault with provider frames below it ends the process, even when an
    /// attempt further down would have caught it.
    #[test]
    fn a_fault_inside_a_callback_is_not_caught_by_an_outer_attempt() {
        const CHILD: &str = "FOL_TEST_CALLBACK_FAULT_CHILD";
        if std::env::var_os(CHILD).is_some() {
            fol_rt_logic_attempt(fault_inside_a_callback, std::ptr::null_mut());
            return;
        }
        let name =
            "c_abi::foreign::tests::a_fault_inside_a_callback_is_not_caught_by_an_outer_attempt";
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", name, "--nocapture"])
            .env(CHILD, "1")
            .output()
            .expect("the child should run");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.signal(), Some(6), "{stderr}");
        assert!(
            stderr.contains("callback passed to 'qsort' panicked"),
            "{stderr}"
        );
    }

    /// A caught fault ends the loans its call made and leaves older ones.
    #[test]
    fn a_caught_fault_ends_the_loans_made_since_the_attempt() {
        let closure: Closure = [0; 2];
        fol_rt_callback_enter(&SITE, &closure);
        let before = Marks::now();
        assert_eq!(
            fol_rt_logic_attempt(fault_beside_a_lent_callback, std::ptr::null_mut()),
            0
        );
        let after = Marks::now();
        assert_eq!((after.scoped, after.active), (before.scoped, before.active));
        fol_rt_callback_leave(1);
    }

    /// A cache keeps only an address resolved in the current generation.
    #[test]
    fn a_stale_address_is_not_published() {
        let mut cache = [0u64; 2];
        let generation = fol_rt_dynamic_generation();
        let address = 0x1000 as *mut c_void;
        assert_eq!(
            fol_rt_dynamic_publish(cache.as_mut_ptr(), generation + 1, address),
            address
        );
        assert_eq!(cache, [0, 0]);
        fol_rt_dynamic_publish(cache.as_mut_ptr(), generation, address);
        assert_eq!(cache, [generation, 0x1000]);
    }
}
