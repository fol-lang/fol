use std::ffi::{c_int, c_long, c_void};
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};

const PROT_NONE: c_int = 0;
const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const MAP_PRIVATE: c_int = 0x02;
#[cfg(target_os = "linux")]
const MAP_ANONYMOUS: c_int = 0x20;
#[cfg(target_os = "macos")]
const MAP_ANONYMOUS: c_int = 0x1000;
#[cfg(target_os = "linux")]
const SC_PAGESIZE: c_int = 30;
#[cfg(target_os = "macos")]
const SC_PAGESIZE: c_int = 29;

unsafe extern "C" {
    fn mmap(
        address: *mut c_void,
        length: usize,
        protection: c_int,
        flags: c_int,
        descriptor: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn mprotect(address: *mut c_void, length: usize, protection: c_int) -> c_int;
    fn munmap(address: *mut c_void, length: usize) -> c_int;
    fn sysconf(name: c_int) -> c_long;
}

static PAGE_SIZE: AtomicUsize = AtomicUsize::new(0);

fn page_size() -> usize {
    match PAGE_SIZE.load(Ordering::Relaxed) {
        0 => {
            let size = match unsafe { sysconf(SC_PAGESIZE) } {
                size if size > 0 => size as usize,
                _ => 4096,
            };
            PAGE_SIZE.store(size, Ordering::Relaxed);
            size
        }
        size => size,
    }
}

/// A mapped stack: one inaccessible guard page followed by the usable pages.
pub struct Stack {
    mapping: *mut c_void,
    length: usize,
    guard: usize,
}

impl Stack {
    pub fn map(requested: usize) -> Stack {
        let page = page_size();
        let usable = requested.max(1).checked_next_multiple_of(page);
        let length = usable.and_then(|usable| usable.checked_add(page));
        let (Some(usable), Some(length)) = (usable, length) else {
            panic!("fol-stack: unreasonably large stack requested ({requested} bytes)");
        };
        let mapping = unsafe {
            mmap(
                std::ptr::null_mut(),
                length,
                PROT_NONE,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if mapping as usize == usize::MAX {
            panic!(
                "fol-stack: mmap failed to allocate a {length}-byte stack: {}",
                io::Error::last_os_error()
            );
        }
        let stack = Stack {
            mapping,
            length,
            guard: page,
        };
        let usable_start = stack.base() as *mut c_void;
        if unsafe { mprotect(usable_start, usable, PROT_READ | PROT_WRITE) } != 0 {
            panic!(
                "fol-stack: mprotect failed on a {usable}-byte stack: {}",
                io::Error::last_os_error()
            );
        }
        stack
    }

    /// Lowest usable address, directly above the guard page.
    pub fn base(&self) -> usize {
        self.mapping as usize + self.guard
    }

    /// Usable byte capacity excluding the guard page.
    pub fn usable_size(&self) -> usize {
        self.length - self.guard
    }

    /// One past the highest usable address, where the first frame starts.
    pub fn top(&self) -> usize {
        self.mapping as usize + self.length
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        unsafe { munmap(self.mapping, self.length) };
    }
}

#[cfg(target_os = "linux")]
#[repr(C, align(16))]
struct PthreadAttr([u8; 128]);

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn pthread_self() -> usize;
    fn pthread_attr_init(attr: *mut PthreadAttr) -> c_int;
    fn pthread_getattr_np(thread: usize, attr: *mut PthreadAttr) -> c_int;
    fn pthread_attr_getstack(
        attr: *const PthreadAttr,
        address: *mut *mut c_void,
        size: *mut usize,
    ) -> c_int;
    fn pthread_attr_destroy(attr: *mut PthreadAttr) -> c_int;
}

/// Lowest address of the current thread's stack.
#[cfg(target_os = "linux")]
pub fn thread_stack_limit() -> Option<usize> {
    let mut attr = PthreadAttr([0; 128]);
    unsafe {
        if pthread_attr_init(&mut attr) != 0 {
            return None;
        }
        let mut address = std::ptr::null_mut();
        let mut size = 0;
        let found = pthread_getattr_np(pthread_self(), &mut attr) == 0
            && pthread_attr_getstack(&attr, &mut address, &mut size) == 0;
        pthread_attr_destroy(&mut attr);
        found.then_some(address as usize)
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn pthread_self() -> *mut c_void;
    fn pthread_get_stackaddr_np(thread: *mut c_void) -> *mut c_void;
    fn pthread_get_stacksize_np(thread: *mut c_void) -> usize;
}

/// Lowest address of the current thread's stack.
#[cfg(target_os = "macos")]
pub fn thread_stack_limit() -> Option<usize> {
    unsafe {
        let thread = pthread_self();
        (pthread_get_stackaddr_np(thread) as usize).checked_sub(pthread_get_stacksize_np(thread))
    }
}
