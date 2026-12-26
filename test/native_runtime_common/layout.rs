//! The runtime's C layouts.
#![allow(dead_code)]

/// A string: UTF-8 bytes and their number.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FolCStr {
    pub ptr: *const u8,
    pub len: u64,
}

/// A growable sequence: elements, their number and the allocated number.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FolCVec {
    pub ptr: *mut u8,
    pub len: u64,
    pub cap: u64,
}

/// A foreign list: element addresses and the storage that owns them.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FolCForeignList {
    pub addresses: *const *const u8,
    pub owner: *mut std::ffi::c_void,
}
