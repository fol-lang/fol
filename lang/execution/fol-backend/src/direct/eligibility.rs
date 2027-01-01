//! Conservative eligibility analysis and transitive reachability planner for the direct backend.

use super::layout::LayoutCache;
use super::x86_64::instr::locals_read_unset;
use crate::{BackendConfig, BackendProductKind, BackendResult, BackendSession};
use fol_intrinsics::{intrinsic_by_id, IntrinsicArity};
use fol_lower::{
    FinalizeEachForm, LoweredAsmSpec, LoweredBinaryOp, LoweredBuiltinType, LoweredForeignCall,
    LoweredGlobal, LoweredGlobalId, LoweredGlobalInit, LoweredInstr, LoweredInstrKind,
    LoweredLinearKind, LoweredLocalId, LoweredOperand, LoweredPackage, LoweredPlaceProj,
    LoweredQueryRelation, LoweredRoutine, LoweredRoutineId, LoweredSourceSymbol, LoweredTerminator,
    LoweredType, LoweredTypeDeclKind, LoweredTypeId, LoweredUnaryOp, LoweredVariantLayout,
    LoweredWorkspace, RelationOp,
};
use fol_resolver::{PackageIdentity, SymbolId};
use fol_types::tables::{HashMap, HashSet};
use fol_types::{FloatWidth, IntWidth, ObjectFormat, TargetArch, TargetExecution};
use std::collections::{BTreeSet, VecDeque};
use std::fmt;

pub const SUPPORTED_RUNTIME_HOOKS: &[&str] = &[
    // Diagnostics and process control
    "echo",
    "write",
    "write_err",
    "assert",
    "exit_process",
    // Width conversions and scalar arithmetic/bitwise ops
    "widen",
    "narrow",
    "min",
    "max",
    "abs",
    "bit_and",
    "bit_or",
    "bit_xor",
    "bit_not",
    "shl",
    "shr",
    "ushr",
    "ult",
    "rotl",
    "rotr",
    "pop_count",
    "clz",
    "ctz",
    "checked_add",
    "checked_sub",
    "checked_mul",
    "checked_div",
    "wrapping_add",
    "wrapping_sub",
    "wrapping_mul",
    "saturating_add",
    "saturating_sub",
    "saturating_mul",
    "int_to_flt",
    "flt_to_int",
    "flt_abs",
    "flt_bits",
    "flt_from_bits",
    "is_nan",
    "is_inf",
    "flt_is_finite",
    "flt_copysign",
    "chr_to_int",
    "int_to_chr",
    // String and character helpers
    "str_byte_len",
    "str_char_len",
    "str_width",
    "chr_width",
    "str_sub",
    "str_char",
    "str_char_index",
    "str_chars",
    "str_from_chars",
    "str_bytes",
    "str_from_bytes",
    "bytes_valid_utf8",
    "utf8_prefix_len",
    "bytes_equal_ct",
    "str_byte",
    "byte_to_str",
    "chr_to_str",
    "str_find",
    "str_find_from",
    "str_replace",
    "str_trim",
    "str_upper",
    "str_lower",
    "str_valid_utf8",
    "str_normalize",
    "str_is_normalized",
    "int_to_str",
    "float_to_str",
    "flt_to_str_exact",
    "parse_int",
    "parse_flt",
    "parse_flt_strict",
    "chr_upper",
    "chr_lower",
    "chr_is_alpha",
    "chr_is_digit",
    "chr_is_space",
    "hash_bytes",
    // Math, time, threads, random, and process metadata
    "sqrt",
    "sin",
    "cos",
    "tan",
    "asin",
    "acos",
    "atan",
    "atan2",
    "ln",
    "log2",
    "log10",
    "exp",
    "hypot",
    "flt_floor",
    "flt_ceil",
    "flt_round",
    "flt_floor_f",
    "flt_ceil_f",
    "flt_trunc_f",
    "flt_rem",
    "flt_mul_add",
    "flt_next_after",
    "now_ms",
    "now_ns",
    "mono_ns",
    "clock_monotonic_ns",
    "sleep_ms",
    "sleep_ns",
    "cpu_count",
    "thread_id",
    "thread_yield",
    "random_int",
    "random_flt",
    "random_bytes",
    "process_id",
    "arg_count",
    "arg_program",
    "arg_at",
    "env_var",
    "set_env_var",
    "unset_env_var",
    "run_status",
    "shell",
    "shell_out",
    // Filesystem hooks
    "file_exists",
    "is_file",
    "is_dir",
    "file_size",
    "file_mtime",
    "read_file",
    "write_file",
    "append_file",
    "rename_file",
    "copy_file",
    "remove_file",
    "make_dir",
    "current_dir",
    "temp_dir",
    "home_dir",
    "read_bytes",
    "write_bytes",
    // Terminal hooks
    "term_cols",
    "term_rows",
    "raw_mode",
    "read_key",
    "read_key_ms",
    // Hosted stdin, diagnostics, time, env, and atomics
    "os_error_kind",
    "signal_pending",
    "inotify_open",
    "epoll_open",
    "fd_ioctl_rc",
    "process_ppid",
    "process_setsid",
    "read_line",
    "read_all",
    "backtrace",
    "os_error",
    "sys_hostname",
    "pipe_open",
    "process_ids",
    "env_vars",
    "sys_uname",
    "tz_offset_sec",
    "atomic_new",
    "atomic_load",
    "file_flush",
    "file_sync",
    "file_close",
    "file_unlock",
    "child_pid",
    "child_try_wait",
    "child_wait",
    "tcp_accept",
    "tcp_close",
    "signal_trap",
    "fs_umask",
    "fd_close",
    "fd_dup",
    "fd_adopt",
    "fd_raw",
    "timerfd_read",
    "eventfd_open",
    "eventfd_read",
    "unix_accept",
    "mmap_close",
    "mmap_len",
    "mmap_sync",
    "tty_getpgrp",
    "process_getpgid",
    "process_set_pdeathsig",
    "sys_conf",
    "tcp_read",
    "tcp_local_addr",
    "tcp_try_read",
    "tcp_peer_addr",
    "tty_name",
    "time_parts",
    "fd_stat",
    "signalfd_read",
    "unix_socketpair",
    "unix_peer_cred",
    "tty_size",
    "tty_getattr",
    "sys_getrlimit",
    "udp_recv_from",
    "inotify_read",
    "atomic_store",
    "atomic_add",
    "child_kill",
    "tcp_set_timeout",
    "tcp_shutdown",
    "fd_chmod",
    "fd_truncate",
    "inotify_unwatch",
    "fd_dup2",
    "eventfd_signal",
    "sock_get_opt",
    "mmap_read_u32",
    "tty_setpgrp",
    "process_setpgid",
    "kill_pid",
    "tcp_set_nodelay",
    "fd_set_nonblock",
    "file_read",
    "tcp_read_bytes",
    "tcp_try_read_bytes",
    "udp_recv_bytes",
    "fd_read",
    "atomic_cas",
    "file_seek",
    "fd_chown",
    "timerfd_arm",
    "fd_ioctl_int",
    "sock_set_opt",
    "mmap_write_u32",
    "sys_setrlimit",
    "epoll_wait",
    "unix_recv_fds",
    "file_pread",
    "mmap_read_bytes",
    "epoll_ctl",
    "mmap_fill_u32",
    "remove_dir_all",
    "permissions",
    "set_current_dir",
    "tcp_listen",
    "tcp_connect",
    "udp_bind",
    "shm_unlink",
    "process_set_name",
    "dir_list",
    "read_link",
    "realpath",
    "temp_file",
    "dir_entries",
    "dns_resolve",
    "set_permissions",
    "file_open",
    "tcp_connect_timeout",
    "file_chmod",
    "file_truncate",
    "file_mkfifo",
    "unix_connect",
    "memfd_create",
    "file_utimens",
    "unix_listen",
    "shm_open",
    "make_symlink",
    "create_file_new",
    "file_hard_link",
    "time_from_parts",
    "signalfd_open",
    "file_poll_read",
    "poll_read",
    "file_write",
    "tcp_write_bytes",
    "fd_write",
    "file_pwrite",
    "mmap_write_bytes",
    "tty_isatty",
    "timerfd_open",
    "sys_getrusage",
    "child_wait_info",
    "file_lock",
    "pty_open",
    "pty_resize",
    "mmap_open",
    "mmap_fill_rect_u32",
    "file_is_link",
    "fs_statvfs",
    "file_stat",
    "file_chown",
    "temp_file_in",
    "tcp_write",
    "inotify_watch",
    "udp_send_to",
    "udp_send_bytes",
    "fd_poll",
    "tcp_try_write_bytes",
    "fd_ioctl",
    "unix_send_fds",
    "tty_setattr",
    "child_spawn",
    "run_capture",
    "run_input",
    "child_spawn_io",
    "mmap_blit_alpha",
    "pty_spawn",
    "child_spawn_ex",
    "atomic_free",
    "bytes_zero",
    "file_datasync",
    "file_open_flags",
    "create_dir_exclusive",
    "process_execve",
    "timerfd_arm_ns",
    "pidfd_open",
    "unix_connect_start",
    "unix_accept_nb",
    "netlink_open",
    "sock_open",
    "sock_bind",
    "sock_listen",
    "tcp_connect_start",
    "tcp_accept_nb",
    "udp_try_recv_from",
    "udp_last_peer",
    "udp_try_send_to",
    "udp_join_multicast",
    "udp_leave_multicast",
    "net_interfaces",
    "iobuf_alloc",
    "iobuf_free",
    "iobuf_len",
    "iobuf_read",
    "iobuf_write",
    "fd_read_buf",
    "fd_write_buf",
    "file_pread_buf",
    "file_pwrite_buf",
    "uring_open",
    "uring_close",
    "uring_prep_nop",
    "uring_prep_poll",
    "uring_prep_timeout",
    "uring_prep_cancel",
    "uring_prep_read",
    "uring_prep_write",
    "uring_prep_accept",
    "uring_prep_connect",
    "uring_prep_fsync",
    "uring_prep_close",
    "uring_submit",
    "uring_wait",
    "atomic_wait",
    "atomic_wake",
    "child_release",
    "raw_mode_hold",
    "next_line",
    "once_begin",
    "once_end",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostedValueType {
    Int,
    Bool,
    Str,
    VecInt,
    VecU8,
    MutBorrowVecU8,
    VecStr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HostedHookSpec {
    pub symbol: &'static str,
    pub params: &'static [HostedValueType],
    pub ret: HostedValueType,
}

pub(crate) fn hosted_hook_spec(name: &str) -> Option<HostedHookSpec> {
    use HostedValueType::{Bool, Int, MutBorrowVecU8, Str, VecInt, VecStr, VecU8};
    const fn spec(
        symbol: &'static str,
        params: &'static [HostedValueType],
        ret: HostedValueType,
    ) -> HostedHookSpec {
        HostedHookSpec {
            symbol,
            params,
            ret,
        }
    }
    Some(match name {
        // () -> int
        "os_error_kind" => spec("fol_rt_os_error_kind", &[], Int),
        "signal_pending" => spec("fol_rt_signal_pending", &[], Int),
        "inotify_open" => spec("fol_rt_inotify_open", &[], Int),
        "epoll_open" => spec("fol_rt_epoll_open", &[], Int),
        "fd_ioctl_rc" => spec("fol_rt_fd_ioctl_rc", &[], Int),
        "process_ppid" => spec("fol_rt_process_ppid", &[], Int),
        "process_setsid" => spec("fol_rt_process_setsid", &[], Int),
        // () -> str
        "read_line" => spec("fol_rt_read_line", &[], Str),
        "read_all" => spec("fol_rt_read_all", &[], Str),
        "backtrace" => spec("fol_rt_backtrace", &[], Str),
        "os_error" => spec("fol_rt_os_error", &[], Str),
        "sys_hostname" => spec("fol_rt_sys_hostname", &[], Str),
        // () -> vec[int]
        "pipe_open" => spec("fol_rt_pipe_open", &[], VecInt),
        "process_ids" => spec("fol_rt_process_ids", &[], VecInt),
        // () -> vec[str]
        "env_vars" => spec("fol_rt_env_vars", &[], VecStr),
        "sys_uname" => spec("fol_rt_sys_uname", &[], VecStr),
        // (int) -> int
        "tz_offset_sec" => spec("fol_rt_tz_offset_sec", &[Int], Int),
        "atomic_new" => spec("fol_rt_atomic_new", &[Int], Int),
        "atomic_load" => spec("fol_rt_atomic_load", &[Int], Int),
        "file_flush" => spec("fol_rt_file_flush", &[Int], Int),
        "file_sync" => spec("fol_rt_file_sync", &[Int], Int),
        "file_close" => spec("fol_rt_file_close", &[Int], Int),
        "file_unlock" => spec("fol_rt_file_unlock", &[Int], Int),
        "child_pid" => spec("fol_rt_child_pid", &[Int], Int),
        "child_try_wait" => spec("fol_rt_child_try_wait", &[Int], Int),
        "child_wait" => spec("fol_rt_child_wait", &[Int], Int),
        "tcp_accept" => spec("fol_rt_tcp_accept", &[Int], Int),
        "tcp_close" => spec("fol_rt_tcp_close", &[Int], Int),
        "signal_trap" => spec("fol_rt_signal_trap", &[Int], Int),
        "fs_umask" => spec("fol_rt_fs_umask", &[Int], Int),
        "fd_close" => spec("fol_rt_fd_close", &[Int], Int),
        "fd_dup" => spec("fol_rt_fd_dup", &[Int], Int),
        "fd_adopt" => spec("fol_rt_fd_adopt", &[Int], Int),
        "fd_raw" => spec("fol_rt_fd_raw", &[Int], Int),
        "timerfd_read" => spec("fol_rt_timerfd_read", &[Int], Int),
        "eventfd_open" => spec("fol_rt_eventfd_open", &[Int], Int),
        "eventfd_read" => spec("fol_rt_eventfd_read", &[Int], Int),
        "unix_accept" => spec("fol_rt_unix_accept", &[Int], Int),
        "mmap_close" => spec("fol_rt_mmap_close", &[Int], Int),
        "mmap_len" => spec("fol_rt_mmap_len", &[Int], Int),
        "mmap_sync" => spec("fol_rt_mmap_sync", &[Int], Int),
        "tty_getpgrp" => spec("fol_rt_tty_getpgrp", &[Int], Int),
        "process_getpgid" => spec("fol_rt_process_getpgid", &[Int], Int),
        "process_set_pdeathsig" => spec("fol_rt_process_set_pdeathsig", &[Int], Int),
        "sys_conf" => spec("fol_rt_sys_conf", &[Int], Int),
        // (int) -> str
        "tcp_read" => spec("fol_rt_tcp_read", &[Int], Str),
        "tcp_local_addr" => spec("fol_rt_tcp_local_addr", &[Int], Str),
        "tcp_try_read" => spec("fol_rt_tcp_try_read", &[Int], Str),
        "tcp_peer_addr" => spec("fol_rt_tcp_peer_addr", &[Int], Str),
        "tty_name" => spec("fol_rt_tty_name", &[Int], Str),
        // (int) -> vec[int]
        "time_parts" => spec("fol_rt_time_parts", &[Int], VecInt),
        "fd_stat" => spec("fol_rt_fd_stat", &[Int], VecInt),
        "signalfd_read" => spec("fol_rt_signalfd_read", &[Int], VecInt),
        "unix_socketpair" => spec("fol_rt_unix_socketpair", &[Int], VecInt),
        "unix_peer_cred" => spec("fol_rt_unix_peer_cred", &[Int], VecInt),
        "tty_size" => spec("fol_rt_tty_size", &[Int], VecInt),
        "tty_getattr" => spec("fol_rt_tty_getattr", &[Int], VecInt),
        "sys_getrlimit" => spec("fol_rt_sys_getrlimit", &[Int], VecInt),
        // (int) -> vec[str]
        "udp_recv_from" => spec("fol_rt_udp_recv_from", &[Int], VecStr),
        "inotify_read" => spec("fol_rt_inotify_read", &[Int], VecStr),
        // (int, int) -> int
        "atomic_store" => spec("fol_rt_atomic_store", &[Int, Int], Int),
        "atomic_add" => spec("fol_rt_atomic_add", &[Int, Int], Int),
        "child_kill" => spec("fol_rt_child_kill", &[Int, Int], Int),
        "tcp_set_timeout" => spec("fol_rt_tcp_set_timeout", &[Int, Int], Int),
        "tcp_shutdown" => spec("fol_rt_tcp_shutdown", &[Int, Int], Int),
        "fd_chmod" => spec("fol_rt_fd_chmod", &[Int, Int], Int),
        "fd_truncate" => spec("fol_rt_fd_truncate", &[Int, Int], Int),
        "inotify_unwatch" => spec("fol_rt_inotify_unwatch", &[Int, Int], Int),
        "fd_dup2" => spec("fol_rt_fd_dup2", &[Int, Int], Int),
        "eventfd_signal" => spec("fol_rt_eventfd_signal", &[Int, Int], Int),
        "sock_get_opt" => spec("fol_rt_sock_get_opt", &[Int, Int], Int),
        "mmap_read_u32" => spec("fol_rt_mmap_read_u32", &[Int, Int], Int),
        "tty_setpgrp" => spec("fol_rt_tty_setpgrp", &[Int, Int], Int),
        "process_setpgid" => spec("fol_rt_process_setpgid", &[Int, Int], Int),
        "kill_pid" => spec("fol_rt_kill_pid", &[Int, Int], Int),
        // (int, bol) -> int
        "tcp_set_nodelay" => spec("fol_rt_tcp_set_nodelay", &[Int, Bool], Int),
        "fd_set_nonblock" => spec("fol_rt_fd_set_nonblock", &[Int, Bool], Int),
        // (int, int) -> vec[u8]
        "file_read" => spec("fol_rt_file_read", &[Int, Int], VecU8),
        "tcp_read_bytes" => spec("fol_rt_tcp_read_bytes", &[Int, Int], VecU8),
        "tcp_try_read_bytes" => spec("fol_rt_tcp_try_read_bytes", &[Int, Int], VecU8),
        "udp_recv_bytes" => spec("fol_rt_udp_recv_bytes", &[Int, Int], VecU8),
        "fd_read" => spec("fol_rt_fd_read", &[Int, Int], VecU8),
        // (int, int, int) -> int
        "atomic_cas" => spec("fol_rt_atomic_cas", &[Int, Int, Int], Int),
        "file_seek" => spec("fol_rt_file_seek", &[Int, Int, Int], Int),
        "fd_chown" => spec("fol_rt_fd_chown", &[Int, Int, Int], Int),
        "timerfd_arm" => spec("fol_rt_timerfd_arm", &[Int, Int, Int], Int),
        "fd_ioctl_int" => spec("fol_rt_fd_ioctl_int", &[Int, Int, Int], Int),
        "sock_set_opt" => spec("fol_rt_sock_set_opt", &[Int, Int, Int], Int),
        "mmap_write_u32" => spec("fol_rt_mmap_write_u32", &[Int, Int, Int], Int),
        "sys_setrlimit" => spec("fol_rt_sys_setrlimit", &[Int, Int, Int], Int),
        // (int, int, int) -> vec[int]
        "epoll_wait" => spec("fol_rt_epoll_wait", &[Int, Int, Int], VecInt),
        "unix_recv_fds" => spec("fol_rt_unix_recv_fds", &[Int, Int, Int], VecInt),
        // (int, int, int) -> vec[u8]
        "file_pread" => spec("fol_rt_file_pread", &[Int, Int, Int], VecU8),
        "mmap_read_bytes" => spec("fol_rt_mmap_read_bytes", &[Int, Int, Int], VecU8),
        // (int, int, int, int) -> int
        "epoll_ctl" => spec("fol_rt_epoll_ctl", &[Int, Int, Int, Int], Int),
        "mmap_fill_u32" => spec("fol_rt_mmap_fill_u32", &[Int, Int, Int, Int], Int),
        // (str) -> int
        "remove_dir_all" => spec("fol_rt_remove_dir_all", &[Str], Int),
        "permissions" => spec("fol_rt_permissions", &[Str], Int),
        "set_current_dir" => spec("fol_rt_set_current_dir", &[Str], Int),
        "tcp_listen" => spec("fol_rt_tcp_listen", &[Str], Int),
        "tcp_connect" => spec("fol_rt_tcp_connect", &[Str], Int),
        "udp_bind" => spec("fol_rt_udp_bind", &[Str], Int),
        "shm_unlink" => spec("fol_rt_shm_unlink", &[Str], Int),
        "process_set_name" => spec("fol_rt_process_set_name", &[Str], Int),
        // (str) -> str
        "dir_list" => spec("fol_rt_dir_list", &[Str], Str),
        "read_link" => spec("fol_rt_read_link", &[Str], Str),
        "realpath" => spec("fol_rt_realpath", &[Str], Str),
        "temp_file" => spec("fol_rt_temp_file", &[Str], Str),
        // (str) -> vec[str]
        "dir_entries" => spec("fol_rt_dir_entries", &[Str], VecStr),
        "dns_resolve" => spec("fol_rt_dns_resolve", &[Str], VecStr),
        // (str, int) -> int
        "set_permissions" => spec("fol_rt_set_permissions", &[Str, Int], Int),
        "file_open" => spec("fol_rt_file_open", &[Str, Int], Int),
        "tcp_connect_timeout" => spec("fol_rt_tcp_connect_timeout", &[Str, Int], Int),
        "file_chmod" => spec("fol_rt_file_chmod", &[Str, Int], Int),
        "file_truncate" => spec("fol_rt_file_truncate", &[Str, Int], Int),
        "file_mkfifo" => spec("fol_rt_file_mkfifo", &[Str, Int], Int),
        "unix_connect" => spec("fol_rt_unix_connect", &[Str, Int], Int),
        "memfd_create" => spec("fol_rt_memfd_create", &[Str, Int], Int),
        // (str, int, int) -> int
        "file_utimens" => spec("fol_rt_file_utimens", &[Str, Int, Int], Int),
        "unix_listen" => spec("fol_rt_unix_listen", &[Str, Int, Int], Int),
        "shm_open" => spec("fol_rt_shm_open", &[Str, Int, Int], Int),
        // (str, str) -> int
        "make_symlink" => spec("fol_rt_make_symlink", &[Str, Str], Int),
        "create_file_new" => spec("fol_rt_create_file_new", &[Str, Str], Int),
        "file_hard_link" => spec("fol_rt_file_hard_link", &[Str, Str], Int),
        // (vec[int]) -> int
        "time_from_parts" => spec("fol_rt_time_from_parts", &[VecInt], Int),
        "signalfd_open" => spec("fol_rt_signalfd_open", &[VecInt], Int),
        // (vec[int], int) -> vec[int]
        "file_poll_read" => spec("fol_rt_file_poll_read", &[VecInt, Int], VecInt),
        "poll_read" => spec("fol_rt_poll_read", &[VecInt, Int], VecInt),
        // (int, vec[u8]) -> int
        "file_write" => spec("fol_rt_file_write", &[Int, VecU8], Int),
        "tcp_write_bytes" => spec("fol_rt_tcp_write_bytes", &[Int, VecU8], Int),
        "fd_write" => spec("fol_rt_fd_write", &[Int, VecU8], Int),
        // (int, int, vec[u8]) -> int
        "file_pwrite" => spec("fol_rt_file_pwrite", &[Int, Int, VecU8], Int),
        "mmap_write_bytes" => spec("fol_rt_mmap_write_bytes", &[Int, Int, VecU8], Int),
        // Unique shapes
        "tty_isatty" => spec("fol_rt_tty_isatty", &[Int], Bool),
        "timerfd_open" => spec("fol_rt_timerfd_open", &[Bool], Int),
        "sys_getrusage" => spec("fol_rt_sys_getrusage", &[Bool], VecInt),
        "child_wait_info" => spec("fol_rt_child_wait_info", &[Int, Bool], VecInt),
        "file_lock" => spec("fol_rt_file_lock", &[Int, Bool, Bool], Int),
        "pty_open" => spec("fol_rt_pty_open", &[Int, Int, Int, Int], VecInt),
        "pty_resize" => spec("fol_rt_pty_resize", &[Int, Int, Int, Int, Int], Int),
        "mmap_open" => spec("fol_rt_mmap_open", &[Int, Int, Int, Int, Bool], Int),
        "mmap_fill_rect_u32" => spec(
            "fol_rt_mmap_fill_rect_u32",
            &[Int, Int, Int, Int, Int, Int, Int],
            Int,
        ),
        "file_is_link" => spec("fol_rt_file_is_link", &[Str], Bool),
        "fs_statvfs" => spec("fol_rt_fs_statvfs", &[Str], VecInt),
        "file_stat" => spec("fol_rt_file_stat", &[Str, Bool], VecInt),
        "file_chown" => spec("fol_rt_file_chown", &[Str, Int, Int, Bool], Int),
        "temp_file_in" => spec("fol_rt_temp_file_in", &[Str, Str], Str),
        "tcp_write" => spec("fol_rt_tcp_write", &[Int, Str], Int),
        "inotify_watch" => spec("fol_rt_inotify_watch", &[Int, Str, Int], Int),
        "udp_send_to" => spec("fol_rt_udp_send_to", &[Int, Str, Str], Int),
        "udp_send_bytes" => spec("fol_rt_udp_send_bytes", &[Int, Str, VecU8], Int),
        "fd_poll" => spec("fol_rt_fd_poll", &[VecInt, VecInt, Int], VecInt),
        "tcp_try_write_bytes" => spec("fol_rt_tcp_try_write_bytes", &[Int, VecU8, Int], Int),
        "fd_ioctl" => spec("fol_rt_fd_ioctl", &[Int, Int, VecU8], VecU8),
        "unix_send_fds" => spec("fol_rt_unix_send_fds", &[Int, VecU8, VecInt], Int),
        "tty_setattr" => spec("fol_rt_tty_setattr", &[Int, Int, VecInt], Int),
        "child_spawn" => spec("fol_rt_child_spawn", &[Str, VecStr], Int),
        "run_capture" => spec("fol_rt_run_capture", &[Str, VecStr], VecStr),
        "run_input" => spec("fol_rt_run_input", &[Str, VecStr, Str], VecStr),
        "child_spawn_io" => spec("fol_rt_child_spawn_io", &[Str, VecStr, VecInt], Int),
        "mmap_blit_alpha" => spec(
            "fol_rt_mmap_blit_alpha",
            &[Int, Int, Int, Int, Int, Int, VecU8, Int, Int],
            Int,
        ),
        "pty_spawn" => spec("fol_rt_pty_spawn", &[Int, Str, VecStr, Str, VecStr], Int),
        "child_spawn_ex" => spec(
            "fol_rt_child_spawn_ex",
            &[Str, VecStr, Str, VecStr, VecInt, Int],
            Int,
        ),
        "atomic_free" => spec("fol_rt_atomic_free", &[Int], Int),
        "bytes_zero" => spec("fol_rt_bytes_zero", &[MutBorrowVecU8], Int),
        "file_datasync" => spec("fol_rt_file_datasync", &[Int], Int),
        "file_open_flags" => spec("fol_rt_file_open_flags", &[Str, Int, Int], Int),
        "create_dir_exclusive" => spec("fol_rt_create_dir_exclusive", &[Str, Int], Int),
        "process_execve" => spec("fol_rt_process_execve", &[Str, VecStr, VecStr], Int),
        "timerfd_arm_ns" => spec("fol_rt_timerfd_arm_ns", &[Int, Int, Int], Int),
        "pidfd_open" => spec("fol_rt_pidfd_open", &[Int, Bool], Int),
        "unix_connect_start" => spec("fol_rt_unix_connect_start", &[Str, Int], Int),
        "unix_accept_nb" => spec("fol_rt_unix_accept_nb", &[Int], Int),
        "netlink_open" => spec("fol_rt_netlink_open", &[Int], Int),
        "sock_open" => spec("fol_rt_sock_open", &[Int, Int, Bool], Int),
        "sock_bind" => spec("fol_rt_sock_bind", &[Int, Str], Int),
        "sock_listen" => spec("fol_rt_sock_listen", &[Int, Int], Int),
        "tcp_connect_start" => spec("fol_rt_tcp_connect_start", &[Str], Int),
        "tcp_accept_nb" => spec("fol_rt_tcp_accept_nb", &[Int], Int),
        "udp_try_recv_from" => spec("fol_rt_udp_try_recv_from", &[Int, Int], VecU8),
        "udp_last_peer" => spec("fol_rt_udp_last_peer", &[], Str),
        "udp_try_send_to" => spec("fol_rt_udp_try_send_to", &[Int, Str, VecU8], Int),
        "udp_join_multicast" => spec("fol_rt_udp_join_multicast", &[Int, Str, Str], Int),
        "udp_leave_multicast" => spec("fol_rt_udp_leave_multicast", &[Int, Str, Str], Int),
        "net_interfaces" => spec("fol_rt_net_interfaces", &[], VecStr),
        "iobuf_alloc" => spec("fol_rt_iobuf_alloc", &[Int], Int),
        "iobuf_free" => spec("fol_rt_iobuf_free", &[Int], Int),
        "iobuf_len" => spec("fol_rt_iobuf_len", &[Int], Int),
        "iobuf_read" => spec("fol_rt_iobuf_read", &[Int, Int, Int], VecU8),
        "iobuf_write" => spec("fol_rt_iobuf_write", &[Int, Int, VecU8], Int),
        "fd_read_buf" => spec("fol_rt_fd_read_buf", &[Int, Int, Int, Int], Int),
        "fd_write_buf" => spec("fol_rt_fd_write_buf", &[Int, Int, Int, Int], Int),
        "file_pread_buf" => spec("fol_rt_file_pread_buf", &[Int, Int, Int, Int, Int], Int),
        "file_pwrite_buf" => spec("fol_rt_file_pwrite_buf", &[Int, Int, Int, Int, Int], Int),
        "uring_open" => spec("fol_rt_uring_open", &[Int], Int),
        "uring_close" => spec("fol_rt_uring_close", &[Int], Int),
        "uring_prep_nop" => spec("fol_rt_uring_prep_nop", &[Int, Int], Int),
        "uring_prep_poll" => spec("fol_rt_uring_prep_poll", &[Int, Int, Int, Int], Int),
        "uring_prep_timeout" => spec("fol_rt_uring_prep_timeout", &[Int, Int, Int], Int),
        "uring_prep_cancel" => spec("fol_rt_uring_prep_cancel", &[Int, Int, Int], Int),
        "uring_prep_read" => spec(
            "fol_rt_uring_prep_read",
            &[Int, Int, Int, Int, Int, Int, Int],
            Int,
        ),
        "uring_prep_write" => spec(
            "fol_rt_uring_prep_write",
            &[Int, Int, Int, Int, Int, Int, Int],
            Int,
        ),
        "uring_prep_accept" => spec("fol_rt_uring_prep_accept", &[Int, Int, Bool, Int], Int),
        "uring_prep_connect" => spec("fol_rt_uring_prep_connect", &[Int, Int, Str, Int], Int),
        "uring_prep_fsync" => spec("fol_rt_uring_prep_fsync", &[Int, Int, Bool, Int], Int),
        "uring_prep_close" => spec("fol_rt_uring_prep_close", &[Int, Int, Int], Int),
        "uring_submit" => spec("fol_rt_uring_submit", &[Int], Int),
        "uring_wait" => spec("fol_rt_uring_wait", &[Int, Int, Int], VecInt),
        "atomic_wait" => spec("fol_rt_atomic_wait", &[Int, Int], Int),
        "atomic_wake" => spec("fol_rt_atomic_wake", &[Int, Int], Int),
        "child_release" => spec("fol_rt_child_release", &[Int], Int),
        "raw_mode_hold" => spec("fol_rt_raw_mode_hold", &[Bool], Bool),
        "next_line" => spec("fol_rt_next_line", &[], VecStr),
        "once_begin" => spec("fol_rt_once_begin", &[Int], Int),
        "once_end" => spec("fol_rt_once_end", &[Int], Int),
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StdFastPathKind {
    StrToInt(&'static str),
    SliceToStr(&'static str),
}

pub(crate) fn classify_hosted_std_fast_path(
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    type_table: &fol_lower::LoweredTypeTable,
) -> Option<StdFastPathKind> {
    if routine.receiver_type.is_some()
        || routine.params.len() != 1
        || !routine.mutex_params.is_empty()
        || routine.asm_spec.is_some()
    {
        return None;
    }
    let sig_id = routine.signature?;
    let Some(LoweredType::Routine(sig)) = type_table.get(sig_id) else {
        return None;
    };
    if sig.error_type.is_some() || sig.params.len() != 1 {
        return None;
    }
    let is_std_pkg = matches!(
        package_identity.source_kind,
        fol_resolver::PackageSourceKind::Standard | fol_resolver::PackageSourceKind::Package
    ) && (matches!(
        package_identity.display_name.as_str(),
        "std" | "hash" | "codec"
    ) || package_identity.canonical_root.ends_with("/std")
        || package_identity.canonical_root.ends_with("\\std")
        || package_identity.canonical_root.ends_with("/std/hash")
        || package_identity.canonical_root.ends_with("/std/codec"));
    if !is_std_pkg {
        return None;
    }
    let is_str = |ty: LoweredTypeId| {
        matches!(
            type_table.get(ty),
            Some(LoweredType::Builtin(LoweredBuiltinType::Str))
        )
    };
    let is_int = |ty: LoweredTypeId| {
        matches!(
            type_table.get(ty),
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(
                IntWidth::DEFAULT
            )))
        )
    };
    let is_borrowed_u8_vec = |ty: LoweredTypeId| match type_table.get(ty) {
        Some(LoweredType::Borrowed {
            inner,
            mutable: false,
        }) => match type_table.get(*inner) {
            Some(LoweredType::Vector { element_type }) => matches!(
                type_table.get(*element_type),
                Some(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::U8)))
            ),
            _ => false,
        },
        _ => false,
    };
    let param_ty = sig.params[0];
    let ret_ty = sig.return_type?;
    match routine.name.as_str() {
        "sha256_bytes_hex" if is_borrowed_u8_vec(param_ty) && is_str(ret_ty) => {
            Some(StdFastPathKind::SliceToStr("fol_rt_fast_sha256_bytes_hex"))
        }
        "sha256_hex" if is_str(param_ty) && is_str(ret_ty) => {
            Some(StdFastPathKind::SliceToStr("fol_rt_fast_sha256_bytes_hex"))
        }
        "fnv1a" if is_str(param_ty) && is_int(ret_ty) => {
            Some(StdFastPathKind::StrToInt("fol_rt_fast_fnv1a_32"))
        }
        "crc32" if is_str(param_ty) && is_int(ret_ty) => {
            Some(StdFastPathKind::StrToInt("fol_rt_fast_crc32"))
        }
        "crc32_hex" if is_str(param_ty) && is_str(ret_ty) => {
            Some(StdFastPathKind::SliceToStr("fol_rt_fast_crc32_hex"))
        }
        "hex_encode" if is_str(param_ty) && is_str(ret_ty) => {
            Some(StdFastPathKind::SliceToStr("fol_rt_fast_hex_encode"))
        }
        "hex_decode" if is_str(param_ty) && is_str(ret_ty) => {
            Some(StdFastPathKind::SliceToStr("fol_rt_fast_hex_decode"))
        }
        "base64_encode" if is_str(param_ty) && is_str(ret_ty) => {
            Some(StdFastPathKind::SliceToStr("fol_rt_fast_base64_encode"))
        }
        "base64_decode" if is_str(param_ty) && is_str(ret_ty) => {
            Some(StdFastPathKind::SliceToStr("fol_rt_fast_base64_decode"))
        }
        _ => None,
    }
}

pub fn is_supported_runtime_hook(name: &str) -> bool {
    SUPPORTED_RUNTIME_HOOKS.contains(&name)
}

/// Whether programs of a target run without a system and the runtime over it.
fn is_pure_fol(arch: TargetArch, os: fol_types::TargetOs) -> bool {
    match arch {
        TargetArch::ThumbV7em => true,
        TargetArch::Riscv64Gc => os != fol_types::TargetOs::Linux,
        _ => false,
    }
}

/// Whether a step of a place path checks something that may fail.
fn can_fault(path: &[LoweredPlaceProj], proven_safe: bool) -> bool {
    path.iter().any(|step| match step {
        LoweredPlaceProj::Field(_) => false,
        LoweredPlaceProj::Index(_) => !proven_safe,
        LoweredPlaceProj::Key(_) | LoweredPlaceProj::Payload => true,
    })
}

fn is_pure_fol_inline_hook(name: &str) -> bool {
    matches!(
        name,
        "widen"
            | "narrow"
            | "min"
            | "max"
            | "abs"
            | "bit_and"
            | "bit_or"
            | "bit_xor"
            | "bit_not"
            | "shl"
            | "shr"
            | "ushr"
            | "ult"
            | "rotl"
            | "rotr"
            | "pop_count"
            | "clz"
            | "ctz"
            | "wrapping_add"
            | "wrapping_sub"
            | "wrapping_mul"
            | "saturating_add"
            | "saturating_sub"
            | "saturating_mul"
            | "checked_add"
            | "checked_sub"
            | "checked_mul"
            | "checked_div"
            | "int_to_flt"
            | "flt_to_int"
            | "flt_abs"
            | "flt_bits"
            | "flt_from_bits"
            | "is_nan"
            | "is_inf"
            | "flt_is_finite"
            | "chr_to_int"
            | "int_to_chr"
            | "assert"
    )
}

fn is_pure_inline_hook(name: &str) -> bool {
    matches!(
        name,
        "widen"
            | "min"
            | "max"
            | "bit_and"
            | "bit_or"
            | "bit_xor"
            | "bit_not"
            | "ult"
            | "rotl"
            | "rotr"
            | "pop_count"
            | "clz"
            | "ctz"
            | "wrapping_add"
            | "wrapping_sub"
            | "wrapping_mul"
            | "saturating_add"
            | "saturating_sub"
            | "saturating_mul"
            | "int_to_flt"
            | "flt_abs"
            | "flt_bits"
            | "flt_from_bits"
            | "is_nan"
            | "is_inf"
            | "flt_is_finite"
            | "chr_to_int"
            | "str_byte_len"
    )
}

fn arity_matches(arity: IntrinsicArity, count: usize) -> bool {
    match arity {
        IntrinsicArity::Exactly(n) => count == usize::from(n),
        IntrinsicArity::AtLeast(n) => count >= usize::from(n),
        IntrinsicArity::Between { min, max } => {
            count >= usize::from(min) && count <= usize::from(max)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScalarOpKind {
    Int(IntWidth),
    Float(FloatWidth),
    Bool,
    Char,
    Str,
}

impl ScalarOpKind {
    fn is_signed_int(self) -> bool {
        matches!(self, Self::Int(w) if w.is_signed())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectEligibilityPlan {
    pub arch: TargetArch,
    pub entry_routine: Option<LoweredRoutineId>,
    pub abi_exported_routines: BTreeSet<LoweredRoutineId>,
    /// The routines to emit again in a program that is otherwise kept.
    pub changed_routines: BTreeSet<LoweredRoutineId>,
    pub reachable_routines: BTreeSet<LoweredRoutineId>,
    pub reachable_globals: BTreeSet<LoweredGlobalId>,
    pub reachable_logic_facts: BTreeSet<(PackageIdentity, fol_logic::RelId)>,
    pub reachable_logic_components: BTreeSet<(PackageIdentity, usize)>,
    pub reachable_logic_relations: BTreeSet<(PackageIdentity, fol_logic::RelId)>,
    /// Whether the program runs without a system.
    pub is_pure: bool,
    pub needs_runtime_archive: bool,
    pub uses_tasks: bool,
    pub monomorphized_workspace: Option<LoweredWorkspace>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectIneligibleReason {
    pub code: &'static str,
    pub message: String,
}

impl DirectIneligibleReason {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for DirectIneligibleReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "this program cannot be built ({}): {}",
            self.code, self.message
        )
    }
}

impl std::error::Error for DirectIneligibleReason {}

/// Adds where an asm routine stands and what makes it buildable.
fn locate_asm_reason(
    reason: DirectIneligibleReason,
    package: &LoweredPackage,
    routine: &LoweredRoutine,
    spec: &LoweredAsmSpec,
) -> DirectIneligibleReason {
    let mut message = reason.message;
    if let Some(arch) = reason.code.strip_prefix("asm-missing-") {
        message.push_str(&format!(
            "; add `{arch} = {{ ... }}` or `fallback = {{ ... }}` to it"
        ));
    }
    let unit = package
        .source_units
        .iter()
        .find(|unit| Some(unit.source_unit_id) == routine.source_unit_id);
    if let Some(unit) = unit {
        let line = spec.arms.first().map_or(1, |arm| arm.body_line);
        message.push_str(&format!("\n  = declared at {}:{line}", unit.path));
    }
    DirectIneligibleReason::new(reason.code, message)
}

pub fn has_remaining_generics(workspace: &LoweredWorkspace) -> bool {
    has_remaining_generics_for_mode(
        workspace,
        !workspace.entry_candidates().is_empty(),
        &BTreeSet::new(),
    )
}

fn has_remaining_generics_for_mode(
    workspace: &LoweredWorkspace,
    has_entry_point: bool,
    changed: &BTreeSet<LoweredRoutineId>,
) -> bool {
    let type_table = workspace.type_table();
    let mut table_has_generic = false;
    for i in 0..type_table.len() {
        if matches!(
            type_table.get(LoweredTypeId(i)),
            Some(LoweredType::GenericParameter { .. })
        ) {
            table_has_generic = true;
            break;
        }
    }

    let mut routines: HashMap<LoweredRoutineId, &LoweredRoutine> = HashMap::default();
    let mut any_constraint_call = false;
    for package in workspace.packages() {
        for (&rid, routine) in &package.routine_decls {
            routines.insert(rid, routine);
            if !table_has_generic {
                for instr in routine.instructions.iter() {
                    if matches!(instr.kind, LoweredInstrKind::ConstraintCall { .. }) {
                        any_constraint_call = true;
                        break;
                    }
                }
            }
        }
    }
    if !table_has_generic && !any_constraint_call {
        return false;
    }

    let mut visited = HashSet::default();
    let mut queue = VecDeque::new();
    if !has_entry_point || workspace.entry_candidates().is_empty() {
        for &rid in workspace.entry_package().routine_decls.keys() {
            if visited.insert(rid) {
                queue.push_back(rid);
            }
        }
    } else {
        for entry in workspace.entry_candidates() {
            if visited.insert(entry.routine_id) {
                queue.push_back(entry.routine_id);
            }
        }
    }

    for &rid in changed {
        if visited.insert(rid) {
            queue.push_back(rid);
        }
    }

    let mut type_memo: HashMap<LoweredTypeId, bool> = HashMap::default();
    while let Some(rid) = queue.pop_front() {
        let Some(&routine) = routines.get(&rid) else {
            continue;
        };
        if routine_mentions_generic(workspace, routine, &mut type_memo) {
            return true;
        }
        for instr in routine.instructions.iter() {
            match &instr.kind {
                LoweredInstrKind::Call { callee, .. }
                | LoweredInstrKind::SpawnCall { callee, .. }
                | LoweredInstrKind::AsyncCall { callee, .. } => {
                    if visited.insert(*callee) {
                        queue.push_back(*callee);
                    }
                }
                LoweredInstrKind::RoutineRef { routine: target }
                | LoweredInstrKind::ClosureRef {
                    routine: target, ..
                } => {
                    if visited.insert(*target) {
                        queue.push_back(*target);
                    }
                }
                LoweredInstrKind::FinalizeEach {
                    callee,
                    secondary_callee,
                    ..
                } => {
                    if visited.insert(*callee) {
                        queue.push_back(*callee);
                    }
                    if let Some(sec) = secondary_callee {
                        if visited.insert(*sec) {
                            queue.push_back(*sec);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    false
}

fn type_mentions_generic(
    workspace: &LoweredWorkspace,
    type_id: LoweredTypeId,
    memo: &mut HashMap<LoweredTypeId, bool>,
    active: &mut HashSet<LoweredTypeId>,
) -> bool {
    if let Some(&cached) = memo.get(&type_id) {
        return cached;
    }
    if !active.insert(type_id) {
        return false;
    }
    let result = match workspace.type_table().get(type_id) {
        Some(LoweredType::GenericParameter { .. }) => true,
        Some(
            LoweredType::Owned { inner }
            | LoweredType::Borrowed { inner, .. }
            | LoweredType::Optional { inner }
            | LoweredType::Pointer { target: inner, .. }
            | LoweredType::Array {
                element_type: inner,
                ..
            }
            | LoweredType::Vector {
                element_type: inner,
            }
            | LoweredType::Sequence {
                element_type: inner,
            }
            | LoweredType::Channel {
                element_type: inner,
            }
            | LoweredType::ChannelSender {
                element_type: inner,
            }
            | LoweredType::ChannelReceiver {
                element_type: inner,
            },
        ) => type_mentions_generic(workspace, *inner, memo, active),
        Some(LoweredType::Eventual {
            value_type,
            error_type,
        }) => {
            type_mentions_generic(workspace, *value_type, memo, active)
                || error_type.is_some_and(|e| type_mentions_generic(workspace, e, memo, active))
        }
        Some(LoweredType::Set { member_types }) => member_types
            .iter()
            .any(|&m| type_mentions_generic(workspace, m, memo, active)),
        Some(LoweredType::Relation { columns }) => columns
            .iter()
            .any(|&c| type_mentions_generic(workspace, c, memo, active)),
        Some(LoweredType::Error { inner: Some(inner) }) => {
            type_mentions_generic(workspace, *inner, memo, active)
        }
        Some(LoweredType::Map {
            key_type,
            value_type,
        }) => {
            type_mentions_generic(workspace, *key_type, memo, active)
                || type_mentions_generic(workspace, *value_type, memo, active)
        }
        Some(LoweredType::Record { fields, .. }) => fields
            .values()
            .any(|&fty| type_mentions_generic(workspace, fty, memo, active)),
        Some(LoweredType::ForeignRecord { fields, .. }) => fields
            .iter()
            .any(|(_, fty)| type_mentions_generic(workspace, *fty, memo, active)),
        Some(LoweredType::Entry { variants, .. }) => variants
            .values()
            .flatten()
            .any(|&pty| type_mentions_generic(workspace, pty, memo, active)),
        Some(LoweredType::Routine(sig)) => {
            sig.params
                .iter()
                .any(|&p| type_mentions_generic(workspace, p, memo, active))
                || sig
                    .return_type
                    .is_some_and(|r| type_mentions_generic(workspace, r, memo, active))
                || sig
                    .error_type
                    .is_some_and(|e| type_mentions_generic(workspace, e, memo, active))
        }
        Some(LoweredType::Named {
            package, symbol, ..
        }) => workspace
            .package(package)
            .and_then(|pkg| pkg.type_decls.get(symbol))
            .is_some_and(|decl| {
                let target = match decl.kind {
                    LoweredTypeDeclKind::Alias { target_type } => target_type,
                    LoweredTypeDeclKind::Record { .. } | LoweredTypeDeclKind::Entry { .. } => {
                        decl.runtime_type
                    }
                };
                type_mentions_generic(workspace, target, memo, active)
            }),
        _ => false,
    };
    active.remove(&type_id);
    memo.insert(type_id, result);
    result
}

fn routine_mentions_generic(
    workspace: &LoweredWorkspace,
    routine: &LoweredRoutine,
    memo: &mut HashMap<LoweredTypeId, bool>,
) -> bool {
    let mut active = HashSet::default();
    if let Some(sig) = routine.signature {
        if type_mentions_generic(workspace, sig, memo, &mut active) {
            return true;
        }
    }
    if let Some(rec) = routine.receiver_type {
        if type_mentions_generic(workspace, rec, memo, &mut active) {
            return true;
        }
    }
    for local in routine.locals.iter() {
        if let Some(ty) = local.type_id {
            if type_mentions_generic(workspace, ty, memo, &mut active) {
                return true;
            }
        }
        if let Some(err_ty) = routine.recoverable_error_type(local.id) {
            if type_mentions_generic(workspace, err_ty, memo, &mut active) {
                return true;
            }
        }
    }
    for instr in routine.instructions.iter() {
        match &instr.kind {
            LoweredInstrKind::ConstraintCall { .. } => return true,
            LoweredInstrKind::Call {
                error_type: Some(ty),
                ..
            }
            | LoweredInstrKind::CallIndirect {
                error_type: Some(ty),
                ..
            }
            | LoweredInstrKind::AsyncCall {
                error_type: Some(ty),
                ..
            }
            | LoweredInstrKind::AwaitEventual {
                error_type: Some(ty),
                ..
            }
            | LoweredInstrKind::RuntimeHook {
                error_type: Some(ty),
                ..
            }
            | LoweredInstrKind::ConstructRecord { type_id: ty, .. }
            | LoweredInstrKind::ConstructEntry { type_id: ty, .. }
            | LoweredInstrKind::ConstructOptional { type_id: ty, .. }
            | LoweredInstrKind::ConstructError { type_id: ty, .. }
            | LoweredInstrKind::ConstructOwned { type_id: ty, .. }
            | LoweredInstrKind::ConstructBorrow { type_id: ty, .. }
            | LoweredInstrKind::ConstructLinear { type_id: ty, .. }
            | LoweredInstrKind::ConstructSet { type_id: ty, .. }
            | LoweredInstrKind::ConstructMap { type_id: ty, .. }
            | LoweredInstrKind::ConstructRelation { type_id: ty, .. }
            | LoweredInstrKind::ConstructPointer { type_id: ty, .. }
            | LoweredInstrKind::WeakDowngrade { type_id: ty, .. }
            | LoweredInstrKind::WeakUpgrade { type_id: ty, .. }
            | LoweredInstrKind::Cast {
                target_type: ty, ..
            } => {
                if type_mentions_generic(workspace, *ty, memo, &mut active) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

pub fn check_direct_eligibility(
    session: &BackendSession,
    config: &BackendConfig,
) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
    check_changed_routines(session, config, &BTreeSet::new())
}

/// Validates routines of a program of which all others are known to be right, with
/// what they reach.
pub fn check_changed_routines(
    session: &BackendSession,
    config: &BackendConfig,
    changed: &BTreeSet<LoweredRoutineId>,
) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
    check_config_preconditions(config)?;

    let raw_workspace = session.workspace();
    if has_remaining_generics_for_mode(
        raw_workspace,
        config.product_kind().has_entry_point(),
        changed,
    ) {
        let mono_ws = raw_workspace
            .monomorphize_all_generics()
            .map_err(|errors| {
                let msg = errors
                    .iter()
                    .map(|e| e.to_string())
                    .collect::<Vec<_>>()
                    .join("; ");
                DirectIneligibleReason::new("monomorphize", msg)
            })?;
        let mut plan = check_workspace_eligibility(session, &mono_ws, config, None, changed)?;
        plan.monomorphized_workspace = Some(mono_ws);
        return Ok(plan);
    }

    check_workspace_eligibility(session, raw_workspace, config, None, changed)
}

/// Validates a pure-FOL entry workspace for standalone RISC-V 64 ELF object emission.
pub fn check_riscv64_object_entry_eligibility(
    session: &BackendSession,
    config: &BackendConfig,
) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
    check_pure_fol_object_entry_eligibility(session, config, TargetArch::Riscv64Gc)
}

/// Validates a program for the generator of Cortex-M code and the form of it that
/// engines for WebAssembly run, which tests compare.
#[cfg(test)]
pub fn check_reference_eligibility(
    session: &BackendSession,
) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
    let raw = session.workspace();
    let monomorphized = has_remaining_generics_for_mode(raw, true, &BTreeSet::new())
        .then(|| raw.monomorphize_all_generics().expect("no generics"));
    let workspace = monomorphized.as_ref().unwrap_or(raw);
    let entry = workspace.entry_candidates()[0].routine_id;
    let checker = EligibilityChecker::new(workspace, TargetArch::ThumbV7em, false).with_pure(true);
    let mut plan = checker.validate_entry_and_walk(entry, BTreeSet::new())?;
    if plan.needs_runtime_archive {
        return Err(DirectIneligibleReason::new(
            "reference-needs-runtime",
            "the program needs the hosted runtime",
        ));
    }
    plan.monomorphized_workspace = monomorphized;
    Ok(plan)
}

/// Validates the program of a board image.
pub(crate) fn check_board_eligibility(
    session: &BackendSession,
    config: &BackendConfig,
    board: fol_types::TargetBoard,
) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
    let arch = match board {
        fol_types::TargetBoard::QemuVirtRv64 => TargetArch::Riscv64Gc,
        fol_types::TargetBoard::Mps2An386 => TargetArch::ThumbV7em,
    };
    check_pure_fol_object_entry_eligibility(session, config, arch)
}

/// Validates the routines that a freestanding C library exports.
pub(crate) fn check_c_archive_eligibility(
    session: &BackendSession,
    config: &BackendConfig,
    surface: &fol_abi::ResolvedAbiSurface,
) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
    let raw_workspace = session.workspace();
    let monomorphized = if has_remaining_generics_for_mode(raw_workspace, false, &BTreeSet::new()) {
        Some(
            raw_workspace
                .monomorphize_all_generics()
                .map_err(|errors| {
                    let errors: Vec<String> = errors.iter().map(ToString::to_string).collect();
                    DirectIneligibleReason::new("monomorphize", errors.join("; "))
                })?,
        )
    } else {
        None
    };
    let workspace = monomorphized.as_ref().unwrap_or(raw_workspace);
    let (exported, needs_runtime) = validate_direct_abi_export_surface(workspace, surface)?;
    let mut plan = EligibilityChecker::new(workspace, TargetArch::ThumbV7em, false)
        .with_linked_imports(config.linked_imports.as_deref())
        .validate_abi_exports_and_walk(exported, needs_runtime)?;
    plan.monomorphized_workspace = monomorphized;
    Ok(plan)
}

/// Validates routines of any package, with what they reach, for a program that
/// calls them one by one.
pub(super) fn check_driven_routines(
    workspace: &LoweredWorkspace,
    config: &BackendConfig,
    routines: BTreeSet<LoweredRoutineId>,
) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
    check_config_preconditions(config)?;
    let mut checker = EligibilityChecker::new(workspace, config.machine_target.arch(), false);
    checker.aarch64_asm_loans = true;
    checker.validate_abi_exports_and_walk(routines, true)
}

fn check_pure_fol_object_entry_eligibility(
    session: &BackendSession,
    config: &BackendConfig,
    arch: TargetArch,
) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
    let raw_workspace = session.workspace();
    if has_remaining_generics_for_mode(raw_workspace, true, &BTreeSet::new()) {
        let mono_ws = raw_workspace
            .monomorphize_all_generics()
            .map_err(|errors| {
                let msg = errors
                    .iter()
                    .map(|e| e.to_string())
                    .collect::<Vec<_>>()
                    .join("; ");
                DirectIneligibleReason::new("monomorphize", msg)
            })?;
        let mut plan =
            check_workspace_eligibility(session, &mono_ws, config, Some(arch), &BTreeSet::new())?;
        plan.monomorphized_workspace = Some(mono_ws);
        return Ok(plan);
    }

    check_workspace_eligibility(session, raw_workspace, config, Some(arch), &BTreeSet::new())
}

fn check_workspace_eligibility(
    session: &BackendSession,
    workspace: &LoweredWorkspace,
    config: &BackendConfig,
    forced_entry_arch: Option<TargetArch>,
    changed: &BTreeSet<LoweredRoutineId>,
) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
    let product_kind = config.product_kind();
    let arch = forced_entry_arch.unwrap_or_else(|| config.machine_target.arch());
    let is_pure = is_pure_fol(arch, config.machine_target.os());
    let has_entry = forced_entry_arch.is_some() || product_kind.has_entry_point();
    let plan = if has_entry {
        let entry_candidate = match workspace.entry_candidates() {
            [single] => single,
            [] => {
                return Err(DirectIneligibleReason::new(
                    "entry-missing",
                    "workspace does not expose an entry routine",
                ));
            }
            many => {
                return Err(DirectIneligibleReason::new(
                    "entry-ambiguous",
                    format!("workspace exposes {} entry routines", many.len()),
                ));
            }
        };
        let checker = EligibilityChecker::new(workspace, arch, false)
            .with_pure(is_pure)
            .with_linked_imports(config.linked_imports.as_deref())
            .with_board(config.board().is_some())
            .with_changed(changed);
        let exports = match arch {
            TargetArch::Wasm => super::wasm::exports::requested(workspace, config)
                .map_err(|error| DirectIneligibleReason::new("script-exports", error))?,
            _ => Vec::new(),
        };
        let exports = exports.into_iter().map(|one| one.id).collect();
        checker.validate_entry_and_walk(entry_candidate.routine_id, exports)?
    } else if let Some(export_set) = &config.abi_exports {
        let artifact_name = config
            .artifact_plan
            .as_ref()
            .map(|p| p.name.as_str())
            .unwrap_or_else(|| workspace.entry_identity().display_name.as_str());
        let surface = crate::abi::surface::resolve_surface(
            session,
            artifact_name,
            export_set,
            config.machine_target.clone(),
        )
        .map_err(|error| DirectIneligibleReason::new("abi-exports-surface", error.to_string()))?;
        let (exported_routines, surface_needs_runtime) =
            validate_direct_abi_export_surface(workspace, &surface)?;
        let checker = EligibilityChecker::new(workspace, arch, !is_pure)
            .with_pure(is_pure)
            .with_linked_imports(config.linked_imports.as_deref());
        // On Windows the runtime also starts the library.
        let is_windows = config.machine_target.os() == fol_types::TargetOs::Windows;
        checker
            .validate_abi_exports_and_walk(exported_routines, surface_needs_runtime || is_windows)?
    } else {
        let checker = EligibilityChecker::new(workspace, arch, false)
            .with_pure(is_pure)
            .with_linked_imports(config.linked_imports.as_deref());
        checker.validate_library_and_walk()?
    };

    if is_pure && plan.needs_runtime_archive {
        return Err(DirectIneligibleReason::new(
            "riscv64-needs-runtime",
            "riscv64 programs cannot use values or operations of the hosted runtime",
        ));
    }

    if !has_entry && config.abi_exports.is_none() && is_pure {
        let has_initialized_global = workspace.packages().any(|pkg| {
            pkg.global_decls.iter().any(|(gid, global)| {
                plan.reachable_globals.contains(gid) && global.initializer.is_some()
            })
        });
        if has_initialized_global {
            return Err(DirectIneligibleReason::new(
                "library-global-init",
                "library products with initialized globals need x86_64 or aarch64",
            ));
        }
    }

    let has_native_link_atoms = config
        .native_link_plan
        .as_ref()
        .is_some_and(|p| !p.atoms.is_empty());

    if product_kind == BackendProductKind::Object && has_native_link_atoms {
        return Err(DirectIneligibleReason::new(
            "object-native-link-plan",
            "an object file cannot carry the libraries it needs; build a library or an executable",
        ));
    }
    Ok(plan)
}

fn check_config_preconditions(config: &BackendConfig) -> Result<(), DirectIneligibleReason> {
    let allow_rv64_object = config.machine_target.arch() == TargetArch::Riscv64Gc
        && config.machine_target.object_format() == ObjectFormat::Elf
        && config.board().is_none()
        && matches!(
            config.product_kind(),
            BackendProductKind::Object | BackendProductKind::StaticLibrary
        );
    if config.machine_target.execution() != TargetExecution::Hosted && !allow_rv64_object {
        return Err(DirectIneligibleReason::new(
            "target-execution",
            format!(
                "target '{}' is not a hosted target",
                config.machine_target.as_str()
            ),
        ));
    }
    if !matches!(
        config.machine_target.arch(),
        TargetArch::X86_64 | TargetArch::Aarch64 | TargetArch::Riscv64Gc | TargetArch::Wasm
    ) {
        return Err(DirectIneligibleReason::new(
            "target-arch",
            format!(
                "target '{}' architecture is not supported",
                config.machine_target.as_str()
            ),
        ));
    }
    let is_windows = config.machine_target.object_format() == ObjectFormat::Pe
        && config.machine_target.arch() == TargetArch::X86_64;
    let is_windows_product = match config.product_kind() {
        BackendProductKind::Executable => is_windows,
        BackendProductKind::SharedLibrary => is_windows && config.abi_exports.is_some(),
        _ if is_windows => {
            return Err(DirectIneligibleReason::new(
                "windows-product",
                "C libraries for Windows (x86-64) can only be shared; build it with add_shared_lib",
            ));
        }
        _ => false,
    };
    let is_wasm_program = config.machine_target.arch() == TargetArch::Wasm
        && config.product_kind() == BackendProductKind::Executable;
    let is_own_format = is_windows_product || is_wasm_program;
    if config.machine_target.object_format() != ObjectFormat::Elf && !is_own_format {
        return Err(DirectIneligibleReason::new(
            "target-format",
            format!(
                "target '{}' object format is not ELF",
                config.machine_target.as_str()
            ),
        ));
    }
    if config.abi_exports.is_some() && !is_wasm_program {
        if is_pure_fol(config.machine_target.arch(), config.machine_target.os()) {
            return Err(DirectIneligibleReason::new(
                "abi-exports-arch",
                "C ABI export surfaces require x86_64 or aarch64",
            ));
        }
        if !matches!(
            config.product_kind(),
            BackendProductKind::StaticLibrary
                | BackendProductKind::SharedLibrary
                | BackendProductKind::Object
        ) {
            return Err(DirectIneligibleReason::new(
                "abi-exports-product",
                "C ABI export surfaces require a library or object product",
            ));
        }
    }
    Ok(())
}

fn validate_direct_abi_export_surface(
    workspace: &LoweredWorkspace,
    surface: &fol_abi::ResolvedAbiSurface,
) -> Result<(BTreeSet<LoweredRoutineId>, bool), DirectIneligibleReason> {
    let table = &surface.interface.types;
    let mut exported_routines = BTreeSet::new();
    let mut needs_runtime = false;

    for routine in surface.interface.facing(fol_abi::AbiFacing::Export) {
        for param in &routine.parameters {
            validate_direct_abi_type(
                table,
                param.type_id,
                Crossing::In,
                false,
                true,
                &mut needs_runtime,
                &mut HashSet::default(),
            )?;
        }
        validate_direct_abi_type(
            table,
            routine.result,
            Crossing::Out,
            true,
            true,
            &mut needs_runtime,
            &mut HashSet::default(),
        )?;
        if let fol_abi::AbiErrorContract::Recoverable { error_type } = &routine.error {
            validate_direct_abi_type(
                table,
                *error_type,
                Crossing::Out,
                false,
                true,
                &mut needs_runtime,
                &mut HashSet::default(),
            )?;
        }
        let (_, fol_routine) = fol_lower::abi::find_exported_routine(workspace, &routine.fol_path)
            .ok_or_else(|| {
                DirectIneligibleReason::new(
                    "abi-exports-missing-routine",
                    format!("exported routine '{}' not found", routine.fol_path),
                )
            })?;
        if !fol_routine.mutex_params.is_empty() {
            return Err(DirectIneligibleReason::new(
                "abi-exports-mutex-param",
                format!(
                    "exported routine '{}' declares mutex parameters",
                    routine.fol_path
                ),
            ));
        }
        if fol_routine.params.len() != routine.parameters.len() {
            return Err(DirectIneligibleReason::new(
                "abi-exports-arity",
                format!(
                    "exported routine '{}' parameter count mismatch",
                    routine.fol_path
                ),
            ));
        }
        exported_routines.insert(fol_routine.id);
    }

    if exported_routines.is_empty() {
        return Err(DirectIneligibleReason::new(
            "abi-exports-empty",
            "C ABI export surface has no exported routines",
        ));
    }
    Ok((exported_routines, needs_runtime))
}

/// The way a value crosses the C boundary.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Crossing {
    /// From C into FOL.
    In,
    /// From FOL to C, which keeps it.
    Out,
    /// From FOL to a C callback, for the length of the call.
    Lent,
}

fn validate_direct_abi_type(
    table: &fol_abi::AbiTypeTable,
    id: fol_abi::AbiTypeId,
    crossing: Crossing,
    allow_void: bool,
    top_level: bool,
    needs_runtime: &mut bool,
    visiting: &mut HashSet<fol_abi::AbiTypeId>,
) -> Result<(), DirectIneligibleReason> {
    if !visiting.insert(id) {
        return Err(DirectIneligibleReason::new(
            "abi-exports-cycle",
            "cyclic ABI type is unsupported",
        ));
    }
    let result = match table.get(id) {
        Some(fol_abi::AbiType::Scalar(fol_abi::AbiScalar::Int(width))) => {
            if width.bits().is_some_and(|b| b <= 64) {
                Ok(())
            } else {
                Err(DirectIneligibleReason::new(
                    "abi-exports-int-width",
                    format!("unsupported ABI integer width {:?}", width),
                ))
            }
        }
        Some(fol_abi::AbiType::Scalar(
            fol_abi::AbiScalar::Float(_) | fol_abi::AbiScalar::Bool | fol_abi::AbiScalar::Char,
        )) => Ok(()),
        Some(fol_abi::AbiType::Void) if allow_void => Ok(()),
        Some(fol_abi::AbiType::CString { .. }) if crossing == Crossing::In && top_level => {
            *needs_runtime = true;
            Ok(())
        }
        Some(fol_abi::AbiType::BorrowedString) if crossing != Crossing::Out => {
            *needs_runtime = true;
            Ok(())
        }
        Some(fol_abi::AbiType::BorrowedSlice { element, .. })
            if crossing == Crossing::In && top_level =>
        {
            *needs_runtime = true;
            validate_direct_abi_type(
                table,
                *element,
                crossing,
                false,
                false,
                needs_runtime,
                visiting,
            )
        }
        Some(fol_abi::AbiType::Pointer { target, .. }) if crossing == Crossing::In && top_level => {
            validate_direct_abi_type(
                table,
                *target,
                crossing,
                false,
                false,
                needs_runtime,
                visiting,
            )
        }
        Some(fol_abi::AbiType::Optional { value }) => validate_direct_abi_type(
            table,
            *value,
            crossing,
            false,
            top_level,
            needs_runtime,
            visiting,
        ),
        Some(fol_abi::AbiType::OwnedString) if crossing == Crossing::Out && top_level => {
            *needs_runtime = true;
            Ok(())
        }
        Some(fol_abi::AbiType::OwnedSlice { element })
            if crossing == Crossing::Out && top_level =>
        {
            *needs_runtime = true;
            validate_direct_abi_type(
                table,
                *element,
                crossing,
                false,
                false,
                needs_runtime,
                visiting,
            )
        }
        Some(fol_abi::AbiType::Array { element, .. }) if !top_level => validate_direct_abi_type(
            table,
            *element,
            crossing,
            false,
            false,
            needs_runtime,
            visiting,
        ),
        Some(fol_abi::AbiType::OpaqueHandle { .. }) if crossing != Crossing::In || top_level => {
            *needs_runtime = true;
            Ok(())
        }
        Some(fol_abi::AbiType::Callback {
            parameters,
            result,
            context,
            keeper_record,
        }) if crossing == Crossing::In
            && top_level
            && *context == fol_abi::CallbackContextSlot::First
            && keeper_record.is_none() =>
        {
            for &cb_param in parameters {
                validate_direct_abi_type(
                    table,
                    cb_param,
                    Crossing::Lent,
                    false,
                    false,
                    needs_runtime,
                    visiting,
                )?;
            }
            validate_direct_abi_type(
                table,
                *result,
                Crossing::In,
                true,
                false,
                needs_runtime,
                visiting,
            )
        }
        Some(fol_abi::AbiType::Record { fields, align, .. }) => {
            if align.is_some_and(|a| a > 16) {
                Err(DirectIneligibleReason::new(
                    "abi-exports-record-align",
                    "C ABI records aligned to more than 16 bytes are not supported",
                ))
            } else {
                fol_abi::record_layout(table, id).map_err(|e| {
                    DirectIneligibleReason::new("abi-exports-record-layout", e.to_string())
                })?;
                for field in fields {
                    validate_direct_abi_type(
                        table,
                        field.type_id,
                        crossing,
                        false,
                        false,
                        needs_runtime,
                        visiting,
                    )?;
                }
                Ok(())
            }
        }
        Some(fol_abi::AbiType::Entry { tag, variants, .. }) => {
            if tag.bits().is_none_or(|b| b > 64) {
                Err(DirectIneligibleReason::new(
                    "abi-exports-entry-tag",
                    format!("unsupported ABI entry tag width {:?}", tag),
                ))
            } else {
                fol_abi::size_and_align(table, id).map_err(|e| {
                    DirectIneligibleReason::new("abi-exports-entry-layout", e.to_string())
                })?;
                for variant in variants {
                    if let Some(payload) = variant.payload {
                        validate_direct_abi_type(
                            table,
                            payload,
                            crossing,
                            false,
                            false,
                            needs_runtime,
                            visiting,
                        )?;
                    }
                }
                Ok(())
            }
        }
        Some(other) => Err(DirectIneligibleReason::new(
            "abi-exports-unsupported-type",
            format!("C ABI type '{}' is not supported", other.kind_name()),
        )),
        None => Err(DirectIneligibleReason::new(
            "abi-exports-missing-type",
            "ABI type id missing from type table",
        )),
    };
    visiting.remove(&id);
    result
}

struct EligibilityChecker<'a> {
    workspace: &'a LoweredWorkspace,
    arch: TargetArch,
    abi_trap_containment: bool,
    layout_cache: LayoutCache<'a>,
    routines: HashMap<LoweredRoutineId, (&'a LoweredPackage, &'a LoweredRoutine)>,
    globals: HashMap<LoweredGlobalId, &'a LoweredGlobal>,
    globals_by_symbol: HashMap<(PackageIdentity, SymbolId), LoweredGlobalId>,
    validated_types: HashSet<LoweredTypeId>,
    global_ref_checked: HashSet<LoweredGlobalId>,
    reachable_routines: BTreeSet<LoweredRoutineId>,
    reachable_globals: BTreeSet<LoweredGlobalId>,
    reachable_logic_facts: BTreeSet<(PackageIdentity, fol_logic::RelId)>,
    reachable_logic_components: BTreeSet<(PackageIdentity, usize)>,
    reachable_logic_relations: BTreeSet<(PackageIdentity, fol_logic::RelId)>,
    changed_routines: BTreeSet<LoweredRoutineId>,
    pending_routines: VecDeque<LoweredRoutineId>,
    pending_globals: VecDeque<LoweredGlobalId>,
    pending_logic_relations: VecDeque<(PackageIdentity, fol_logic::RelId)>,
    seen_logic_relations: HashSet<(PackageIdentity, fol_logic::RelId)>,
    needs_runtime_archive: bool,
    uses_tasks: bool,
    /// Aliases of the C imports whose interfaces were measured.
    linked_imports: HashSet<String>,
    /// Whether the program runs on a board and may use its devices.
    board: bool,
    /// Whether it runs without a system and the runtime over it.
    is_pure: bool,
    /// Whether AArch64 assembly routines may take loans.
    aarch64_asm_loans: bool,
}

impl<'a> EligibilityChecker<'a> {
    fn new(workspace: &'a LoweredWorkspace, arch: TargetArch, abi_trap_containment: bool) -> Self {
        let mut routines = HashMap::default();
        let mut globals = HashMap::default();
        let mut globals_by_symbol = HashMap::default();

        for package in workspace.packages() {
            for (&rid, routine) in &package.routine_decls {
                routines.insert(rid, (package, routine));
            }
            for (&gid, global) in &package.global_decls {
                globals.insert(gid, global);
                globals_by_symbol.insert((package.identity.clone(), global.symbol_id), gid);
            }
        }

        Self {
            workspace,
            arch,
            abi_trap_containment,
            layout_cache: LayoutCache::new_for_arch(workspace, arch),
            routines,
            globals,
            globals_by_symbol,
            validated_types: HashSet::default(),
            global_ref_checked: HashSet::default(),
            reachable_routines: BTreeSet::new(),
            reachable_globals: BTreeSet::new(),
            reachable_logic_facts: BTreeSet::new(),
            reachable_logic_components: BTreeSet::new(),
            reachable_logic_relations: BTreeSet::new(),
            changed_routines: BTreeSet::new(),
            pending_routines: VecDeque::new(),
            pending_globals: VecDeque::new(),
            pending_logic_relations: VecDeque::new(),
            seen_logic_relations: HashSet::default(),
            needs_runtime_archive: false,
            uses_tasks: false,
            linked_imports: HashSet::default(),
            board: false,
            is_pure: arch == TargetArch::Riscv64Gc,
            aarch64_asm_loans: false,
        }
    }

    fn with_changed(mut self, routines: &BTreeSet<LoweredRoutineId>) -> Self {
        self.changed_routines.clone_from(routines);
        self
    }

    fn with_pure(mut self, is_pure: bool) -> Self {
        self.is_pure = is_pure;
        self
    }

    fn with_board(mut self, board: bool) -> Self {
        self.board = board;
        self
    }

    /// Whether calls into this C import become part of a Cortex-M library.
    fn links_import(&self, alias: &str) -> bool {
        self.arch == TargetArch::ThumbV7em && self.linked_imports.contains(alias)
    }

    fn with_linked_imports(mut self, linked: Option<&fol_abi::LinkedImportSet>) -> Self {
        if let Some(linked) = linked {
            self.needs_runtime_archive |= linked.smoke_symbol.is_some();
            self.linked_imports = linked
                .imports
                .iter()
                .map(|import| import.interface.alias.clone())
                .collect();
        }
        self
    }

    fn validate_entry_and_walk(
        mut self,
        entry_routine_id: LoweredRoutineId,
        exports: BTreeSet<LoweredRoutineId>,
    ) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
        self.check_entry_discriminant_conflicts()?;

        let (_, entry_routine) =
            self.routines
                .get(&entry_routine_id)
                .copied()
                .ok_or_else(|| {
                    DirectIneligibleReason::new(
                        "entry-missing-decl",
                        format!("entry routine {:?} not found", entry_routine_id),
                    )
                })?;

        if entry_routine.receiver_type.is_some() {
            return Err(DirectIneligibleReason::new(
                "entry-receiver",
                format!("entry routine '{}' declares a receiver", entry_routine.name),
            ));
        }
        if entry_routine
            .params
            .iter()
            .any(|param| entry_routine.mutex_params.contains(param))
        {
            return Err(DirectIneligibleReason::new(
                "entry-mutex-param",
                format!(
                    "entry routine '{}' declares a mutex parameter",
                    entry_routine.name
                ),
            ));
        }

        if let Some(sig_id) = entry_routine.signature {
            let resolved_sig = self.resolve_type_id(sig_id)?;
            if let Some(LoweredType::Routine(sig)) =
                self.workspace.type_table().get(resolved_sig).cloned()
            {
                {
                    // Tests call Cortex-M code with numbers.
                    let is_reference = self.is_pure && self.arch == TargetArch::ThumbV7em;
                    if !entry_routine.params.is_empty() && !is_reference {
                        self.needs_runtime_archive = true;
                        for &param_ty in &sig.params {
                            if !self.is_entry_cli_param_type(param_ty)? {
                                return Err(DirectIneligibleReason::new(
                                    "entry-param-type",
                                    format!(
                                        "a parameter of '{}' cannot be read from a command-line argument; its type must be a number, bol, chr or str",
                                        entry_routine.name
                                    ),
                                ));
                            }
                        }
                    }
                    if sig.error_type.is_some() {
                        self.needs_runtime_archive = true;
                    }
                }
            }
        }

        self.enqueue_routine(entry_routine_id);
        for id in self.changed_routines.clone() {
            self.enqueue_routine(id);
        }
        for &id in &exports {
            self.needs_runtime_archive = true;
            self.enqueue_routine(id);
        }
        self.walk_pending()?;

        Ok(DirectEligibilityPlan {
            arch: self.arch,
            entry_routine: Some(entry_routine_id),
            abi_exported_routines: exports,
            changed_routines: self.changed_routines,
            reachable_routines: self.reachable_routines,
            reachable_globals: self.reachable_globals,
            reachable_logic_facts: self.reachable_logic_facts,
            reachable_logic_components: self.reachable_logic_components,
            reachable_logic_relations: self.reachable_logic_relations,
            is_pure: self.is_pure,
            needs_runtime_archive: self.needs_runtime_archive,
            uses_tasks: self.uses_tasks,
            monomorphized_workspace: None,
        })
    }

    fn validate_library_and_walk(
        mut self,
    ) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
        self.check_entry_discriminant_conflicts()?;

        let entry_routines: Vec<LoweredRoutineId> = self
            .workspace
            .entry_package()
            .routine_decls
            .keys()
            .copied()
            .collect();
        for rid in entry_routines {
            self.enqueue_routine(rid);
        }
        self.walk_pending()?;

        Ok(DirectEligibilityPlan {
            arch: self.arch,
            entry_routine: None,
            abi_exported_routines: BTreeSet::new(),
            changed_routines: self.changed_routines,
            reachable_routines: self.reachable_routines,
            reachable_globals: self.reachable_globals,
            reachable_logic_facts: self.reachable_logic_facts,
            reachable_logic_components: self.reachable_logic_components,
            reachable_logic_relations: self.reachable_logic_relations,
            is_pure: self.is_pure,
            needs_runtime_archive: self.needs_runtime_archive,
            uses_tasks: self.uses_tasks,
            monomorphized_workspace: None,
        })
    }

    fn validate_abi_exports_and_walk(
        mut self,
        exported_routines: BTreeSet<LoweredRoutineId>,
        surface_needs_runtime: bool,
    ) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
        self.check_entry_discriminant_conflicts()?;
        if surface_needs_runtime {
            self.needs_runtime_archive = true;
        }
        for &rid in &exported_routines {
            self.enqueue_routine(rid);
        }
        self.walk_pending()?;

        Ok(DirectEligibilityPlan {
            arch: self.arch,
            entry_routine: None,
            abi_exported_routines: exported_routines,
            changed_routines: self.changed_routines,
            reachable_routines: self.reachable_routines,
            reachable_globals: self.reachable_globals,
            reachable_logic_facts: self.reachable_logic_facts,
            reachable_logic_components: self.reachable_logic_components,
            reachable_logic_relations: self.reachable_logic_relations,
            is_pure: self.is_pure,
            needs_runtime_archive: self.needs_runtime_archive,
            uses_tasks: self.uses_tasks,
            monomorphized_workspace: None,
        })
    }

    /// Adds where the declaration stands that uses an unsupported set.
    fn locate_set_reason(
        &self,
        reason: DirectIneligibleReason,
        symbol: LoweredSourceSymbol,
    ) -> DirectIneligibleReason {
        if reason.code != "type-set-heterogeneous" {
            return reason;
        }
        let mut entries = self.workspace.source_map().entries().iter();
        let origin = entries
            .find(|entry| entry.symbol == symbol)
            .map(|entry| &entry.origin);
        let message = match origin {
            Some(origin) => {
                let file = origin.file.as_deref().unwrap_or_default();
                format!("{}\n  = used in {file}:{}", reason.message, origin.line)
            }
            None => reason.message,
        };
        DirectIneligibleReason::new(reason.code, message)
    }

    fn walk_pending(&mut self) -> Result<(), DirectIneligibleReason> {
        while !self.pending_routines.is_empty()
            || !self.pending_globals.is_empty()
            || !self.pending_logic_relations.is_empty()
        {
            while let Some(rid) = self.pending_routines.pop_front() {
                let symbol = LoweredSourceSymbol::Routine(rid);
                self.inspect_routine(rid)
                    .map_err(|reason| self.locate_set_reason(reason, symbol))?;
            }
            while let Some(gid) = self.pending_globals.pop_front() {
                let symbol = LoweredSourceSymbol::Global(gid);
                self.inspect_global(gid)
                    .map_err(|reason| self.locate_set_reason(reason, symbol))?;
            }
            while let Some((pkg_id, rel_id)) = self.pending_logic_relations.pop_front() {
                self.inspect_logic_relation(&pkg_id, rel_id)?;
            }
        }
        Ok(())
    }

    fn enqueue_logic_relation(&mut self, package: PackageIdentity, relation: fol_logic::RelId) {
        let key = (package, relation);
        if self.seen_logic_relations.insert(key.clone()) {
            self.pending_logic_relations.push_back(key);
        }
    }

    fn inspect_logic_relation(
        &mut self,
        package: &PackageIdentity,
        rel_id: fol_logic::RelId,
    ) -> Result<(), DirectIneligibleReason> {
        let pkg = self.workspace.package(package).ok_or_else(|| {
            DirectIneligibleReason::new(
                "logic-missing-package",
                format!(
                    "logic relation references unknown package '{}'",
                    package.display_name
                ),
            )
        })?;
        let logic = pkg.logic.as_ref().ok_or_else(|| {
            DirectIneligibleReason::new(
                "logic-missing-table",
                format!(
                    "package '{}' has no lowered logic table",
                    package.display_name
                ),
            )
        })?;
        let program = logic.program.program();
        if rel_id.index() >= program.relations.len() {
            return Err(DirectIneligibleReason::new(
                "logic-invalid-rel",
                format!("logic relation id {:?} out of range", rel_id),
            ));
        }
        self.needs_runtime_archive = true;
        let relation = program.relation(rel_id);
        match &relation.kind {
            fol_logic::RelationKind::Facts(_) => {
                self.reachable_logic_facts.insert((package.clone(), rel_id));
                if let Some(global) =
                    super::relations::facts_global(self.workspace, package, logic, rel_id)
                {
                    self.enqueue_global(global.id);
                }
            }
            fol_logic::RelationKind::Import => {
                let import = logic.imports.get(&rel_id).ok_or_else(|| {
                    DirectIneligibleReason::new(
                        "logic-missing-import",
                        format!(
                            "imported relation '{}' has no import mapping",
                            relation.name
                        ),
                    )
                })?;
                self.enqueue_logic_relation(import.package.clone(), import.relation);
            }
            fol_logic::RelationKind::Rules(_) => {
                self.reachable_logic_relations
                    .insert((package.clone(), rel_id));
                let stratum = super::relations::stratum_of(logic, rel_id).ok_or_else(|| {
                    DirectIneligibleReason::new(
                        "logic-missing-stratum",
                        format!("rule relation '{}' has no lowered stratum", relation.name),
                    )
                })?;
                if self
                    .reachable_logic_components
                    .insert((package.clone(), stratum.component))
                {
                    for &member in &stratum.relations {
                        self.reachable_logic_relations
                            .insert((package.clone(), member));
                        if let Some(rules) = program.relation(member).rules() {
                            for clause in &rules.clauses {
                                for lit in &clause.body {
                                    match lit {
                                        fol_logic::Literal::Goal(goal)
                                        | fol_logic::Literal::Not(goal) => {
                                            self.enqueue_logic_goal_deps(package, program, goal);
                                        }
                                        fol_logic::Literal::Compare(cmp) => {
                                            self.inspect_logic_expr(logic, &cmp.lhs)?;
                                            self.inspect_logic_expr(logic, &cmp.rhs)?;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            fol_logic::RelationKind::Param { .. } => {}
        }
        Ok(())
    }

    fn enqueue_logic_goal_deps(
        &mut self,
        package: &PackageIdentity,
        program: &fol_logic::Program,
        goal: &fol_logic::Goal,
    ) {
        if !matches!(
            program.relation(goal.relation).kind,
            fol_logic::RelationKind::Param { .. }
        ) {
            self.enqueue_logic_relation(package.clone(), goal.relation);
        }
        for &arg in &goal.rel_args {
            if !matches!(
                program.relation(arg).kind,
                fol_logic::RelationKind::Param { .. }
            ) {
                self.enqueue_logic_relation(package.clone(), arg);
            }
        }
    }

    fn inspect_logic_expr(
        &mut self,
        logic: &fol_lower::LoweredLogic,
        expr: &fol_logic::Expr,
    ) -> Result<(), DirectIneligibleReason> {
        match expr {
            fol_logic::Expr::Var(_) | fol_logic::Expr::Const(_) => Ok(()),
            fol_logic::Expr::Neg { operand, .. } => self.inspect_logic_expr(logic, operand),
            fol_logic::Expr::Arith { lhs, rhs, .. } => {
                self.inspect_logic_expr(logic, lhs)?;
                self.inspect_logic_expr(logic, rhs)
            }
            fol_logic::Expr::Call { function, args } => {
                let &rid = logic.functions.get(function.index()).ok_or_else(|| {
                    DirectIneligibleReason::new(
                        "logic-missing-function",
                        format!("logic clause references missing function {:?}", function),
                    )
                })?;
                self.enqueue_routine(rid);
                for arg in args {
                    self.inspect_logic_expr(logic, arg)?;
                }
                Ok(())
            }
        }
    }

    fn check_entry_discriminant_conflicts(&self) -> Result<(), DirectIneligibleReason> {
        let mut seen: HashMap<LoweredTypeId, (&str, &[LoweredVariantLayout])> = HashMap::default();
        for package in self.workspace.packages() {
            for decl in package.type_decls.values() {
                if super::layout::is_synthetic_entry_decl(decl) {
                    continue;
                }
                if let LoweredTypeDeclKind::Entry { variants } = &decl.kind {
                    if let Some((prev_name, prev_variants)) = seen.get(&decl.runtime_type) {
                        if *prev_variants != variants.as_slice() {
                            return Err(DirectIneligibleReason::new(
                                "entry-discriminant-conflict",
                                format!(
                                    "entry declarations '{}' and '{}' share runtime type {:?} with differing variants",
                                    prev_name, decl.name, decl.runtime_type
                                ),
                            ));
                        }
                    } else {
                        seen.insert(decl.runtime_type, (decl.name.as_str(), variants.as_slice()));
                    }
                }
            }
        }
        Ok(())
    }

    /// Adds a routine, unless the source has a body that is not known here.
    fn enqueue_routine(&mut self, id: LoweredRoutineId) {
        let known = self.routines.get(&id);
        if known.is_some_and(|(_, routine)| routine.body_left_out) {
            return;
        }
        if self.reachable_routines.insert(id) {
            self.pending_routines.push_back(id);
        }
    }

    fn enqueue_global(&mut self, id: LoweredGlobalId) {
        if self.reachable_globals.insert(id) {
            self.pending_globals.push_back(id);
        }
    }

    fn inspect_routine(&mut self, rid: LoweredRoutineId) -> Result<(), DirectIneligibleReason> {
        let (package, routine) = self.routines.get(&rid).copied().ok_or_else(|| {
            DirectIneligibleReason::new(
                "missing-routine",
                format!("reachable routine {:?} is missing from workspace", rid),
            )
        })?;

        if !routine.mutex_params.is_empty() {
            self.needs_runtime_archive = true;
        }

        let Some(sig_id) = routine.signature else {
            return Err(DirectIneligibleReason::new(
                "missing-signature",
                format!("routine '{}' has no lowered signature", routine.name),
            ));
        };
        self.validate_type(sig_id)?;
        if let Some(receiver_ty) = routine.receiver_type {
            self.validate_type(receiver_ty)?;
        }

        if classify_hosted_std_fast_path(&package.identity, routine, self.workspace.type_table())
            .is_some()
        {
            self.needs_runtime_archive = true;
            return Ok(());
        }

        let uses_native_asm = match &routine.asm_spec {
            Some(spec) => self
                .validate_asm_spec(routine, spec)
                .map_err(|reason| locate_asm_reason(reason, package, routine, spec))?,
            None => false,
        };

        for local in routine.locals.iter() {
            if let Some(ty) = local.type_id {
                self.validate_type(ty)?;
            }
            if let Some(err_ty) = routine.recoverable_error_type(local.id) {
                self.validate_type(err_ty)?;
            }
        }

        if uses_native_asm {
            return Ok(());
        }
        if !self.needs_runtime_archive && !self.is_pure {
            self.needs_runtime_archive = self
                .reads_allocated_default(routine)
                .map_err(|error| DirectIneligibleReason::new("unset-local", error.to_string()))?;
        }

        for block in routine.blocks.iter() {
            for &instr_id in &block.instructions {
                let instr = routine.instructions.get(instr_id).ok_or_else(|| {
                    DirectIneligibleReason::new(
                        "missing-instr",
                        format!(
                            "routine '{}' references missing instruction {:?}",
                            routine.name, instr_id
                        ),
                    )
                })?;
                self.inspect_instruction(routine, instr)?;
            }
            if let Some(term) = &block.terminator {
                self.inspect_terminator(routine, term)?;
            }
        }

        Ok(())
    }

    /// Whether a routine reads a local before setting it whose default value owns
    /// memory.
    fn reads_allocated_default(&mut self, routine: &LoweredRoutine) -> BackendResult<bool> {
        for local in locals_read_unset(routine, |_, _| Ok(true))? {
            if let Some(type_id) = routine.locals.get(local).and_then(|local| local.type_id) {
                if self.layout_cache.default_allocates(type_id)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn validate_asm_spec(
        &self,
        routine: &LoweredRoutine,
        spec: &LoweredAsmSpec,
    ) -> Result<bool, DirectIneligibleReason> {
        if self.arch == TargetArch::Aarch64 {
            return self.validate_aarch64_asm_spec(routine, spec);
        }
        if self.arch == TargetArch::Riscv64Gc {
            return self.validate_riscv64_asm_spec(routine, spec);
        }
        if self.arch == TargetArch::Wasm {
            if spec.has_fallback && spec.external_file.is_none() {
                return Ok(false);
            }
            return Err(DirectIneligibleReason::new(
                "asm-unsupported-wasm",
                format!(
                    "asm routine '{}' is unsupported on this target",
                    routine.name
                ),
            ));
        }
        let mut has_baseline_x86_64 = false;
        let mut has_feature_x86_64 = false;
        for arm in &spec.arms {
            let is_x86_64 = arm.arch == "x86_64"
                || asma::target::Arch::parse(&arm.arch) == Some(asma::target::Arch::X86_64);
            if !is_x86_64 {
                continue;
            }
            if arm.features.is_empty() {
                has_baseline_x86_64 = true;
            } else {
                for feat in &arm.features {
                    if super::x86_64::x86_64_feature_mask(feat).is_none() {
                        return Err(DirectIneligibleReason::new(
                            "asm-unknown-feature",
                            format!(
                                "asm routine '{}' uses unsupported x86_64 feature '{}'",
                                routine.name, feat
                            ),
                        ));
                    }
                }
                has_feature_x86_64 = true;
            }
        }

        let is_external = spec.external_file.is_some();
        if !is_external && !has_baseline_x86_64 && !has_feature_x86_64 {
            if spec.has_fallback {
                return Ok(false);
            }
            return Err(DirectIneligibleReason::new(
                "asm-missing-x86_64",
                format!(
                    "asm routine '{}' has no baseline x86_64 arm or fallback",
                    routine.name
                ),
            ));
        }
        if !is_external && has_feature_x86_64 && !has_baseline_x86_64 && !spec.has_fallback {
            return Err(DirectIneligibleReason::new(
                "asm-missing-x86_64",
                format!(
                    "asm routine '{}' has feature-gated x86_64 arms without baseline or fallback",
                    routine.name
                ),
            ));
        }

        if !routine.mutex_params.is_empty() {
            return Err(DirectIneligibleReason::new(
                "asm-mutex-param",
                format!("asm routine '{}' uses mutex parameters", routine.name),
            ));
        }
        if matches!(spec.link_symbol.as_str(), "main" | "__fol_init_globals") {
            return Err(DirectIneligibleReason::new(
                "asm-reserved-symbol",
                format!(
                    "asm routine '{}' link symbol '{}' collides with a reserved entry symbol",
                    routine.name, spec.link_symbol
                ),
            ));
        }
        if let Some(raw_abi) = spec.abi.as_deref() {
            let cc = asma::target::CallingConv::parse_for_arch(raw_abi, asma::target::Arch::X86_64);
            if cc != Some(asma::target::CallingConv::SysV64) {
                return Err(DirectIneligibleReason::new(
                    "asm-unsupported-abi",
                    format!(
                        "asm routine '{}' specifies non-SysV64 ABI '{}'",
                        routine.name, raw_abi
                    ),
                ));
            }
        }
        let sig_id = routine.signature.ok_or_else(|| {
            DirectIneligibleReason::new(
                "missing-signature",
                format!("asm routine '{}' has no lowered signature", routine.name),
            )
        })?;
        let resolved_sig = self.resolve_type_id(sig_id)?;
        let Some(LoweredType::Routine(sig)) = self.workspace.type_table().get(resolved_sig) else {
            return Err(DirectIneligibleReason::new(
                "missing-signature",
                format!("asm routine '{}' signature is not a routine", routine.name),
            ));
        };
        if sig.error_type.is_some() {
            return Err(DirectIneligibleReason::new(
                "asm-recoverable",
                format!(
                    "asm routine '{}' declares a recoverable error channel",
                    routine.name
                ),
            ));
        }
        if let Some(receiver_ty) = routine.receiver_type {
            if !self.is_native_asm_abi_type(receiver_ty, false, true)? {
                return Err(DirectIneligibleReason::new(
                    "asm-param-abi",
                    format!(
                        "asm routine '{}' uses an unsupported receiver ABI type",
                        routine.name
                    ),
                ));
            }
        }
        for &param_ty in &sig.params {
            if !self.is_native_asm_abi_type(param_ty, false, true)? {
                return Err(DirectIneligibleReason::new(
                    "asm-param-abi",
                    format!(
                        "asm routine '{}' uses a parameter type requiring C-bridge marshaling",
                        routine.name
                    ),
                ));
            }
        }
        if let Some(ret_ty) = sig.return_type {
            if !self.is_native_asm_abi_type(ret_ty, true, false)? {
                return Err(DirectIneligibleReason::new(
                    "asm-return-abi",
                    format!(
                        "asm routine '{}' uses a non-scalar return type",
                        routine.name
                    ),
                ));
            }
        }

        // Skip fallback MIR inspection when external .asm or baseline x86_64 handles all CPUs.
        Ok(is_external || has_baseline_x86_64)
    }

    fn validate_aarch64_asm_spec(
        &self,
        routine: &LoweredRoutine,
        spec: &LoweredAsmSpec,
    ) -> Result<bool, DirectIneligibleReason> {
        let has_baseline_aarch64 = spec.arms.iter().any(|arm| {
            let is_arm64 = arm.arch == "aarch64"
                || asma::target::Arch::parse(&arm.arch) == Some(asma::target::Arch::Aarch64);
            is_arm64 && arm.features.is_empty()
        });
        let is_external = spec.external_file.is_some();
        if !is_external && !has_baseline_aarch64 {
            if spec.has_fallback {
                return Ok(false);
            }
            return Err(DirectIneligibleReason::new(
                "asm-missing-aarch64",
                format!(
                    "asm routine '{}' has no baseline aarch64 arm or fallback",
                    routine.name
                ),
            ));
        }
        if !routine.mutex_params.is_empty() {
            return Err(DirectIneligibleReason::new(
                "asm-mutex-param",
                format!("asm routine '{}' uses mutex parameters", routine.name),
            ));
        }
        if matches!(spec.link_symbol.as_str(), "main" | "__fol_init_globals") {
            return Err(DirectIneligibleReason::new(
                "asm-reserved-symbol",
                format!(
                    "asm routine '{}' link symbol '{}' collides with a reserved entry symbol",
                    routine.name, spec.link_symbol
                ),
            ));
        }
        if let Some(raw_abi) = spec.abi.as_deref() {
            let cc =
                asma::target::CallingConv::parse_for_arch(raw_abi, asma::target::Arch::Aarch64);
            if cc != Some(asma::target::CallingConv::Aapcs64) {
                return Err(DirectIneligibleReason::new(
                    "asm-unsupported-abi",
                    format!(
                        "asm routine '{}' specifies non-AAPCS64 ABI '{}'",
                        routine.name, raw_abi
                    ),
                ));
            }
        }
        let sig_id = routine.signature.ok_or_else(|| {
            DirectIneligibleReason::new(
                "missing-signature",
                format!("asm routine '{}' has no lowered signature", routine.name),
            )
        })?;
        let resolved_sig = self.resolve_type_id(sig_id)?;
        let Some(LoweredType::Routine(sig)) = self.workspace.type_table().get(resolved_sig) else {
            return Err(DirectIneligibleReason::new(
                "missing-signature",
                format!("asm routine '{}' signature is not a routine", routine.name),
            ));
        };
        if sig.error_type.is_some() {
            return Err(DirectIneligibleReason::new(
                "asm-recoverable",
                format!(
                    "asm routine '{}' declares a recoverable error channel",
                    routine.name
                ),
            ));
        }
        if let Some(receiver_ty) = routine.receiver_type {
            if !self.is_native_asm_abi_type(receiver_ty, false, self.aarch64_asm_loans)? {
                return Err(DirectIneligibleReason::new(
                    "asm-param-abi",
                    format!(
                        "asm routine '{}' uses a non-scalar receiver type",
                        routine.name
                    ),
                ));
            }
        }
        for &param_ty in &sig.params {
            if !self.is_native_asm_abi_type(param_ty, false, self.aarch64_asm_loans)? {
                return Err(DirectIneligibleReason::new(
                    "asm-param-abi",
                    format!(
                        "asm routine '{}' uses a parameter type requiring C-bridge marshaling",
                        routine.name
                    ),
                ));
            }
        }
        if let Some(ret_ty) = sig.return_type {
            if !self.is_native_asm_abi_type(ret_ty, true, false)? {
                return Err(DirectIneligibleReason::new(
                    "asm-return-abi",
                    format!(
                        "asm routine '{}' uses a non-scalar return type",
                        routine.name
                    ),
                ));
            }
        }
        Ok(is_external || has_baseline_aarch64)
    }

    fn validate_riscv64_asm_spec(
        &self,
        routine: &LoweredRoutine,
        spec: &LoweredAsmSpec,
    ) -> Result<bool, DirectIneligibleReason> {
        let has_baseline_riscv64 = spec.arms.iter().any(|arm| {
            let is_rv64 = arm.arch == "riscv64"
                || asma::target::Arch::parse(&arm.arch) == Some(asma::target::Arch::Riscv64);
            is_rv64 && arm.features.is_empty()
        });
        let is_external = spec.external_file.is_some();
        if !is_external && !has_baseline_riscv64 {
            if spec.has_fallback {
                return Ok(false);
            }
            return Err(DirectIneligibleReason::new(
                "asm-missing-riscv64",
                format!(
                    "asm routine '{}' has no baseline riscv64 arm or fallback",
                    routine.name
                ),
            ));
        }
        if !routine.mutex_params.is_empty() {
            return Err(DirectIneligibleReason::new(
                "asm-mutex-param",
                format!("asm routine '{}' uses mutex parameters", routine.name),
            ));
        }
        if matches!(spec.link_symbol.as_str(), "main" | "__fol_init_globals") {
            return Err(DirectIneligibleReason::new(
                "asm-reserved-symbol",
                format!(
                    "asm routine '{}' link symbol '{}' collides with a reserved entry symbol",
                    routine.name, spec.link_symbol
                ),
            ));
        }
        if let Some(raw_abi) = spec.abi.as_deref() {
            let cc =
                asma::target::CallingConv::parse_for_arch(raw_abi, asma::target::Arch::Riscv64);
            if cc != Some(asma::target::CallingConv::Lp64d) {
                return Err(DirectIneligibleReason::new(
                    "asm-unsupported-abi",
                    format!(
                        "asm routine '{}' specifies non-LP64D ABI '{}'",
                        routine.name, raw_abi
                    ),
                ));
            }
        }
        let sig_id = routine.signature.ok_or_else(|| {
            DirectIneligibleReason::new(
                "missing-signature",
                format!("asm routine '{}' has no lowered signature", routine.name),
            )
        })?;
        let resolved_sig = self.resolve_type_id(sig_id)?;
        let Some(LoweredType::Routine(sig)) = self.workspace.type_table().get(resolved_sig) else {
            return Err(DirectIneligibleReason::new(
                "missing-signature",
                format!("asm routine '{}' signature is not a routine", routine.name),
            ));
        };
        if sig.error_type.is_some() {
            return Err(DirectIneligibleReason::new(
                "asm-recoverable",
                format!(
                    "asm routine '{}' declares a recoverable error channel",
                    routine.name
                ),
            ));
        }
        if let Some(receiver_ty) = routine.receiver_type {
            if !self.is_native_asm_abi_type(receiver_ty, false, false)? {
                return Err(DirectIneligibleReason::new(
                    "asm-param-abi",
                    format!(
                        "asm routine '{}' uses a non-scalar receiver type",
                        routine.name
                    ),
                ));
            }
        }
        for &param_ty in &sig.params {
            if !self.is_native_asm_abi_type(param_ty, false, false)? {
                return Err(DirectIneligibleReason::new(
                    "asm-param-abi",
                    format!(
                        "asm routine '{}' uses a parameter type requiring C-bridge marshaling",
                        routine.name
                    ),
                ));
            }
        }
        if let Some(ret_ty) = sig.return_type {
            if !self.is_native_asm_abi_type(ret_ty, true, false)? {
                return Err(DirectIneligibleReason::new(
                    "asm-return-abi",
                    format!(
                        "asm routine '{}' uses a non-scalar return type",
                        routine.name
                    ),
                ));
            }
        }
        Ok(is_external || has_baseline_riscv64)
    }

    fn inspect_global(&mut self, gid: LoweredGlobalId) -> Result<(), DirectIneligibleReason> {
        let global = self.globals.get(&gid).copied().ok_or_else(|| {
            DirectIneligibleReason::new(
                "missing-global",
                format!("reachable global {:?} is missing from workspace", gid),
            )
        })?;

        self.validate_type(global.type_id)?;
        let mut active = HashSet::default();
        self.validate_global_storage_type(global.type_id, &mut active)?;

        match &global.initializer {
            None => {}
            Some(LoweredGlobalInit::Operand(op)) => {
                self.inspect_global_init_operand(op, false)?;
            }
            Some(
                init @ (LoweredGlobalInit::Record { .. }
                | LoweredGlobalInit::Entry { .. }
                | LoweredGlobalInit::Shell(_)),
            ) => {
                self.inspect_nested_global_init(init)?;
            }
            Some(LoweredGlobalInit::GlobalRef { package, symbol }) => {
                let target = self
                    .globals_by_symbol
                    .get(&(package.clone(), *symbol))
                    .copied()
                    .ok_or_else(|| {
                        DirectIneligibleReason::new(
                            "global-ref-missing",
                            format!(
                                "global '{}' references unresolved symbol {:?}",
                                global.name, symbol
                            ),
                        )
                    })?;
                self.enqueue_global(target);
            }
            Some(LoweredGlobalInit::Relation { tuples }) => {
                let resolved = self.resolve_type_id(global.type_id)?;
                let columns = match self.workspace.type_table().get(resolved) {
                    Some(LoweredType::Relation { columns }) => columns.clone(),
                    _ => {
                        return Err(DirectIneligibleReason::new(
                            "global-init-relation",
                            format!(
                                "global '{}' uses a relation initializer for a non-relation type",
                                global.name
                            ),
                        ));
                    }
                };
                self.needs_runtime_archive = true;
                for tuple in tuples {
                    if tuple.len() != columns.len() {
                        return Err(DirectIneligibleReason::new(
                            "global-init-relation-arity",
                            format!(
                                "relation global '{}' tuple arity {} does not match {} columns",
                                global.name,
                                tuple.len(),
                                columns.len()
                            ),
                        ));
                    }
                    for op in tuple {
                        self.inspect_global_init_operand(op, true)?;
                    }
                }
            }
        }

        self.check_global_init_cycles(gid)?;
        Ok(())
    }

    fn check_global_init_cycles(
        &mut self,
        start: LoweredGlobalId,
    ) -> Result<(), DirectIneligibleReason> {
        if self.global_ref_checked.contains(&start) {
            return Ok(());
        }
        let mut visiting = BTreeSet::new();
        let mut current = start;
        loop {
            if self.global_ref_checked.contains(&current) {
                break;
            }
            if !visiting.insert(current) {
                return Err(DirectIneligibleReason::new(
                    "global-init-cycle",
                    format!("cyclic global initializer involving {:?}", current),
                ));
            }
            let Some(global) = self.globals.get(&current).copied() else {
                break;
            };
            let next = match &global.initializer {
                Some(LoweredGlobalInit::GlobalRef { package, symbol }) => self
                    .globals_by_symbol
                    .get(&(package.clone(), *symbol))
                    .copied(),
                Some(LoweredGlobalInit::Operand(LoweredOperand::Global(target))) => Some(*target),
                _ => None,
            };
            match next {
                Some(next_gid) => current = next_gid,
                None => break,
            }
        }
        self.global_ref_checked.extend(visiting);
        Ok(())
    }

    fn validate_global_storage_type(
        &self,
        type_id: LoweredTypeId,
        active: &mut HashSet<LoweredTypeId>,
    ) -> Result<(), DirectIneligibleReason> {
        let resolved = self.resolve_type_id(type_id)?;
        if !active.insert(resolved) {
            return Ok(());
        }
        let ty = self.workspace.type_table().get(resolved).ok_or_else(|| {
            DirectIneligibleReason::new(
                "type-missing",
                format!("lowered type {:?} is missing from type table", resolved),
            )
        })?;
        match ty {
            LoweredType::Builtin(b) => {
                if self.is_pure && *b == LoweredBuiltinType::Str {
                    return Err(DirectIneligibleReason::new(
                        "pure-fol-str",
                        "strings are unsupported on this target",
                    ));
                }
            }
            LoweredType::Optional { inner }
            | LoweredType::Error { inner: Some(inner) }
            | LoweredType::Vector {
                element_type: inner,
            }
            | LoweredType::Sequence {
                element_type: inner,
            }
            | LoweredType::Array {
                element_type: inner,
                size: Some(_),
            } => self.validate_global_storage_type(*inner, active)?,
            LoweredType::Error { inner: None } => {}
            LoweredType::Set {
                member_types: parts,
            }
            | LoweredType::Relation { columns: parts } => {
                for part in parts {
                    self.validate_global_storage_type(*part, active)?;
                }
            }
            LoweredType::Map {
                key_type,
                value_type,
            } => {
                self.validate_global_storage_type(*key_type, active)?;
                self.validate_global_storage_type(*value_type, active)?;
            }
            LoweredType::Record { fields, .. } => {
                for field_ty in fields.values() {
                    self.validate_global_storage_type(*field_ty, active)?;
                }
            }
            LoweredType::Entry { variants, .. } => {
                for payload in variants.values().flatten() {
                    self.validate_global_storage_type(*payload, active)?;
                }
            }
            LoweredType::ForeignHandle { .. } => {}
            LoweredType::ForeignRecord { fields, .. } => {
                for (_, field_ty) in fields {
                    self.validate_global_storage_type(*field_ty, active)?;
                }
            }
            _ => {
                return Err(DirectIneligibleReason::new(
                    "global-storage-type",
                    format!(
                        "global storage type {:?} is not statically initializable",
                        ty
                    ),
                ));
            }
        }
        active.remove(&resolved);
        Ok(())
    }

    /// Checks a constant that stands inside a record or entry.
    fn inspect_nested_global_init(
        &mut self,
        init: &LoweredGlobalInit,
    ) -> Result<(), DirectIneligibleReason> {
        match init {
            LoweredGlobalInit::Operand(op) => self.inspect_global_init_operand(op, true),
            LoweredGlobalInit::Record { fields } => fields
                .iter()
                .try_for_each(|(_, field)| self.inspect_nested_global_init(field)),
            LoweredGlobalInit::Entry { payload, .. } => match payload {
                Some(payload) => self.inspect_nested_global_init(payload),
                None => Ok(()),
            },
            LoweredGlobalInit::Shell(value) => self.inspect_nested_global_init(value),
            LoweredGlobalInit::GlobalRef { .. } | LoweredGlobalInit::Relation { .. } => {
                Err(DirectIneligibleReason::new(
                    "global-init-nested",
                    "a global can only stand alone as the start value of another",
                ))
            }
        }
    }

    fn inspect_global_init_operand(
        &mut self,
        op: &LoweredOperand,
        in_record_field: bool,
    ) -> Result<(), DirectIneligibleReason> {
        match op {
            LoweredOperand::Local(_) => Err(DirectIneligibleReason::new(
                "global-init-local",
                "global initializer cannot reference a local slot",
            )),
            LoweredOperand::Global(_) if in_record_field => Err(DirectIneligibleReason::new(
                "global-init-record-global",
                "record global field initializer referencing another global is unsupported",
            )),
            other => self.inspect_operand(other),
        }
    }

    fn inspect_operand(&mut self, op: &LoweredOperand) -> Result<(), DirectIneligibleReason> {
        match op {
            LoweredOperand::Global(gid) => {
                self.enqueue_global(*gid);
                Ok(())
            }
            LoweredOperand::Str(_) if self.is_pure => Err(DirectIneligibleReason::new(
                "pure-fol-str",
                "string literals are unsupported on this target",
            )),
            LoweredOperand::Int(_)
            | LoweredOperand::UInt(_)
            | LoweredOperand::Local(_)
            | LoweredOperand::Float(_)
            | LoweredOperand::Bool(_)
            | LoweredOperand::Char(_)
            | LoweredOperand::Str(_)
            | LoweredOperand::Nil => Ok(()),
        }
    }

    fn inspect_instruction(
        &mut self,
        routine: &LoweredRoutine,
        instr: &LoweredInstr,
    ) -> Result<(), DirectIneligibleReason> {
        let proven_safe = routine.proven_safe_instrs.contains_key(&instr.id);

        match &instr.kind {
            LoweredInstrKind::Const(op) => self.inspect_operand(op)?,
            LoweredInstrKind::LoadGlobal { global }
            | LoweredInstrKind::StoreGlobal { global, .. } => {
                self.enqueue_global(*global);
            }
            LoweredInstrKind::LoadLocal { .. }
            | LoweredInstrKind::CloneLocal { .. }
            | LoweredInstrKind::StoreLocal { .. }
            | LoweredInstrKind::DropLocal { .. }
            | LoweredInstrKind::CheckRecoverable { .. }
            | LoweredInstrKind::OptionalHasValue { .. }
            | LoweredInstrKind::ReadBorrow { .. }
            | LoweredInstrKind::DerefPointer { .. }
            | LoweredInstrKind::StoreDeref { .. }
            | LoweredInstrKind::GiveBackBorrow { .. }
            | LoweredInstrKind::FieldAccess { .. }
            | LoweredInstrKind::LengthOf { .. }
            | LoweredInstrKind::SizeOfValue { .. } => {}
            LoweredInstrKind::TypeNameOf { .. } => {
                if self.is_pure {
                    return Err(DirectIneligibleReason::new(
                        "pure-fol-unsupported-instr",
                        "TypeNameOf is unsupported on this target",
                    ));
                }
            }
            LoweredInstrKind::ConsumeOwned { .. } => {
                if self.is_pure {
                    return Err(DirectIneligibleReason::new(
                        "pure-fol-unsupported-instr",
                        "ConsumeOwned is unsupported on this target",
                    ));
                }
                self.needs_runtime_archive = true;
            }
            LoweredInstrKind::UnwrapRecoverable { .. }
            | LoweredInstrKind::ExtractRecoverableError { .. }
            | LoweredInstrKind::UnwrapShell { .. } => {
                if !self.is_pure && !self.abi_trap_containment {
                    self.needs_runtime_archive = true;
                }
            }
            LoweredInstrKind::StoreField { path, .. }
            | LoweredInstrKind::ReadPlace { path, .. }
            | LoweredInstrKind::LengthOfPlace { path, .. } => {
                if !self.is_pure && !self.abi_trap_containment && can_fault(path, proven_safe) {
                    self.needs_runtime_archive = true;
                }
            }
            LoweredInstrKind::StoreIndex { .. } | LoweredInstrKind::IndexAccess { .. } => {
                if !self.is_pure && !self.abi_trap_containment && !proven_safe {
                    self.needs_runtime_archive = true;
                }
            }
            LoweredInstrKind::SliceAccess { container, .. } => {
                let container_ty = routine
                    .locals
                    .get(*container)
                    .and_then(|l| l.type_id)
                    .ok_or_else(|| {
                        DirectIneligibleReason::new(
                            "slice-untyped",
                            "slice container local has no lowered type",
                        )
                    })?;
                let peeled = self.peel_place_wrappers(container_ty)?;
                if !matches!(
                    self.workspace.type_table().get(peeled),
                    Some(
                        LoweredType::Vector { .. }
                            | LoweredType::Sequence { .. }
                            | LoweredType::Array { size: Some(_), .. }
                    )
                ) {
                    return Err(DirectIneligibleReason::new(
                        "slice-unsupported-container",
                        "slice access requires a sized array, vector, or sequence container",
                    ));
                }
                self.needs_runtime_archive = true;
            }
            LoweredInstrKind::ContainerMutate { .. } => {
                self.needs_runtime_archive = true;
            }
            LoweredInstrKind::Call {
                callee, error_type, ..
            } => {
                self.enqueue_routine(*callee);
                if let Some(err_ty) = error_type {
                    self.validate_type(*err_ty)?;
                }
            }
            LoweredInstrKind::CallIndirect { error_type, .. } => {
                if !self.is_pure && !self.abi_trap_containment {
                    self.needs_runtime_archive = true;
                }
                if let Some(err_ty) = error_type {
                    self.validate_type(*err_ty)?;
                }
            }
            LoweredInstrKind::RoutineRef { routine: target } => {
                if let Some((_, target_routine)) = self.routines.get(target) {
                    if target_routine.receiver_type.is_some() {
                        return Err(DirectIneligibleReason::new(
                            "routine-ref-receiver",
                            format!(
                                "routine reference to method '{}' with receiver is unsupported",
                                target_routine.name
                            ),
                        ));
                    }
                    if !target_routine.mutex_params.is_empty() {
                        return Err(DirectIneligibleReason::new(
                            "routine-ref-mutex",
                            format!(
                                "routine reference to '{}' with mutex parameters is unsupported",
                                target_routine.name
                            ),
                        ));
                    }
                }
                self.enqueue_routine(*target);
            }
            LoweredInstrKind::ClosureRef {
                routine: target,
                env,
            } => {
                if let Some((_, target_routine)) = self.routines.get(target) {
                    if target_routine.receiver_type.is_some() {
                        return Err(DirectIneligibleReason::new(
                            "routine-ref-receiver",
                            format!(
                                "closure targeting method '{}' with receiver is unsupported",
                                target_routine.name
                            ),
                        ));
                    }
                    if !target_routine.mutex_params.is_empty() {
                        return Err(DirectIneligibleReason::new(
                            "routine-ref-mutex",
                            format!(
                                "closure targeting '{}' with mutex parameters is unsupported",
                                target_routine.name
                            ),
                        ));
                    }
                }
                self.enqueue_routine(*target);
                if !env.is_empty() {
                    self.needs_runtime_archive = true;
                }
            }
            LoweredInstrKind::FinalizeEach {
                callee,
                secondary_callee,
                form,
                ..
            } => {
                if self.is_pure {
                    return Err(DirectIneligibleReason::new(
                        "pure-fol-unsupported-instr",
                        "FinalizeEach is unsupported on this target",
                    ));
                }
                if matches!(
                    form,
                    FinalizeEachForm::Set
                        | FinalizeEachForm::MapKey
                        | FinalizeEachForm::MapValue
                        | FinalizeEachForm::MapKeyValue
                ) {
                    self.needs_runtime_archive = true;
                }
                for target_id in std::iter::once(*callee).chain(secondary_callee.iter().copied()) {
                    if let Some((_, callee_routine)) = self.routines.get(&target_id) {
                        if callee_routine
                            .params
                            .iter()
                            .any(|param| callee_routine.mutex_params.contains(param))
                        {
                            return Err(DirectIneligibleReason::new(
                                "finalize-callee-mutex",
                                format!(
                                    "finalizer '{}' with mutex parameters is unsupported",
                                    callee_routine.name
                                ),
                            ));
                        }
                        let abi = self.layout_cache.routine_abi(callee_routine).map_err(|e| {
                            DirectIneligibleReason::new("finalize-callee-abi", e.to_string())
                        })?;
                        if abi.has_sret || abi.recover_layout.is_some() {
                            return Err(DirectIneligibleReason::new(
                                "finalize-callee-sret",
                                format!(
                                    "finalizer '{}' with aggregate or recoverable return is unsupported",
                                    callee_routine.name
                                ),
                            ));
                        }
                    }
                    self.enqueue_routine(target_id);
                }
            }
            LoweredInstrKind::IntrinsicCall { intrinsic, args } => {
                let entry = intrinsic_by_id(*intrinsic).ok_or_else(|| {
                    DirectIneligibleReason::new(
                        "intrinsic-unknown",
                        format!("unknown intrinsic id {:?}", intrinsic),
                    )
                })?;
                if !arity_matches(entry.arity, args.len()) {
                    return Err(DirectIneligibleReason::new(
                        "intrinsic-arity",
                        format!(
                            "intrinsic '.{}' received unexpected arity {}",
                            entry.name,
                            args.len()
                        ),
                    ));
                }
                match entry.name {
                    "not" => {
                        let kind = self.local_scalar_kind(routine, args[0])?;
                        if !matches!(kind, ScalarOpKind::Bool | ScalarOpKind::Int(_)) {
                            return Err(DirectIneligibleReason::new(
                                "intrinsic-operand-types",
                                "intrinsic '.not' requires a bool or integer operand",
                            ));
                        }
                    }
                    "eq" | "nq" | "lt" | "gt" | "ge" | "le" => {
                        self.validate_comparison_operands(routine, args[0], args[1], entry.name)?;
                    }
                    other => {
                        return Err(DirectIneligibleReason::new(
                            "intrinsic-unsupported",
                            format!("intrinsic '.{other}' is unsupported"),
                        ));
                    }
                }
            }
            LoweredInstrKind::RuntimeHook {
                intrinsic,
                args,
                error_type,
            } => {
                let entry = intrinsic_by_id(*intrinsic).ok_or_else(|| {
                    DirectIneligibleReason::new(
                        "runtime-hook-unknown",
                        format!("unknown runtime hook intrinsic id {:?}", intrinsic),
                    )
                })?;
                let device_hook = self.board && entry.name.starts_with("board_");
                if !device_hook && !is_supported_runtime_hook(entry.name) {
                    return Err(DirectIneligibleReason::new(
                        "runtime-hook-unsupported",
                        format!("runtime hook '.{}' is not known to the backend", entry.name),
                    ));
                }
                if !arity_matches(entry.arity, args.len()) {
                    return Err(DirectIneligibleReason::new(
                        "runtime-hook-arity",
                        format!(
                            "runtime hook '.{}' received unexpected arity {}",
                            entry.name,
                            args.len()
                        ),
                    ));
                }
                if entry.name == "assert" && args.len() > 2 {
                    return Err(DirectIneligibleReason::new(
                        "runtime-hook-arity",
                        "runtime hook '.assert' expects 1 or 2 arguments",
                    ));
                }
                if let Some(err_ty) = error_type {
                    self.validate_type(*err_ty)?;
                }
                let arg_is_128 = args.iter().try_fold(false, |acc, &arg| {
                    let ty = routine.locals.get(arg).and_then(|l| l.type_id);
                    Ok(acc || ty.map_or(Ok(false), |t| self.is_int128_type(t))?)
                })?;
                let res_is_128 = instr
                    .result
                    .and_then(|r| routine.locals.get(r))
                    .and_then(|l| l.type_id)
                    .map_or(Ok(false), |t| self.is_int128_type(t))?;
                let err_is_128 = error_type.map_or(Ok(false), |t| self.is_int128_type(t))?;
                let allow_128 = matches!(entry.name, "echo" | "write" | "widen" | "narrow");
                if !allow_128 && (arg_is_128 || res_is_128 || err_is_128) {
                    return Err(DirectIneligibleReason::new(
                        "runtime-hook-int128",
                        format!(
                            "runtime hook '.{}' on 128-bit integers is unsupported",
                            entry.name
                        ),
                    ));
                }
                if matches!(entry.name, "echo" | "write" | "write_err") {
                    let Some(&operand) = args.first() else {
                        return Err(DirectIneligibleReason::new(
                            "echo-missing-operand",
                            format!("runtime hook '.{}' is missing its operand", entry.name),
                        ));
                    };
                    let operand_ty = routine
                        .locals
                        .get(operand)
                        .and_then(|local| local.type_id)
                        .ok_or_else(|| {
                            DirectIneligibleReason::new(
                                "echo-untyped-operand",
                                format!("runtime hook '.{}' operand has no type", entry.name),
                            )
                        })?;
                    if entry.name == "write_err" && !self.is_str_type(operand_ty)? {
                        return Err(DirectIneligibleReason::new(
                            "write-err-non-str",
                            "runtime hook '.write_err' requires a str operand",
                        ));
                    }
                    if matches!(entry.name, "echo" | "write")
                        && self.type_contains_unformattable_concurrency(
                            operand_ty,
                            &mut HashSet::default(),
                        )
                    {
                        return Err(DirectIneligibleReason::new(
                            "echo-unformattable-concurrency",
                            format!(
                                "runtime hook '.{}' operand contains an unformattable concurrency handle",
                                entry.name
                            ),
                        ));
                    }
                    self.validate_type(operand_ty)?;
                }
                if let Some(spec) = hosted_hook_spec(entry.name) {
                    self.validate_hosted_hook_types(
                        routine,
                        instr,
                        entry.name,
                        args,
                        *error_type,
                        spec,
                    )?;
                }
                if self.is_pure {
                    if !is_pure_fol_inline_hook(entry.name) && !device_hook {
                        return Err(DirectIneligibleReason::new(
                            "pure-fol-unsupported-hook",
                            format!(
                                "runtime hook '.{}' is unsupported on this target",
                                entry.name
                            ),
                        ));
                    }
                    if entry.name == "assert" && args.len() > 1 {
                        return Err(DirectIneligibleReason::new(
                            "pure-fol-unsupported-hook",
                            "runtime hook '.assert' with message string is unsupported on this target",
                        ));
                    }
                } else if !(is_pure_inline_hook(entry.name)
                    || (self.abi_trap_containment && is_pure_fol_inline_hook(entry.name)))
                {
                    self.needs_runtime_archive = true;
                }
            }
            LoweredInstrKind::ConstructRecord { type_id, .. }
            | LoweredInstrKind::ConstructEntry { type_id, .. }
            | LoweredInstrKind::ConstructOptional { type_id, .. }
            | LoweredInstrKind::ConstructError { type_id, .. } => {
                self.validate_type(*type_id)?;
            }
            LoweredInstrKind::ConstructOwned { type_id, .. }
            | LoweredInstrKind::ConstructSet { type_id, .. }
            | LoweredInstrKind::ConstructMap { type_id, .. } => {
                self.validate_type(*type_id)?;
                self.needs_runtime_archive = true;
            }
            LoweredInstrKind::Cast {
                operand,
                target_type,
            } => {
                self.validate_type(*target_type)?;
                let src_ty = routine
                    .locals
                    .get(*operand)
                    .and_then(|l| l.type_id)
                    .ok_or_else(|| {
                        DirectIneligibleReason::new(
                            "cast-untyped",
                            "cast operand has no lowered type",
                        )
                    })?;
                if !self.is_cast_scalar_type(src_ty)? || !self.is_cast_scalar_type(*target_type)? {
                    return Err(DirectIneligibleReason::new(
                        "cast-non-scalar",
                        "cast requires scalar or raw-pointer operand and target types",
                    ));
                }
                let src_peeled = self.peel_wrappers(src_ty)?;
                let dst_peeled = self.peel_wrappers(*target_type)?;
                let src_is_flt = matches!(
                    self.workspace.type_table().get(src_peeled),
                    Some(LoweredType::Builtin(LoweredBuiltinType::Float(_)))
                );
                let dst_is_flt = matches!(
                    self.workspace.type_table().get(dst_peeled),
                    Some(LoweredType::Builtin(LoweredBuiltinType::Float(_)))
                );
                let src_is_ptr = matches!(
                    self.workspace.type_table().get(src_peeled),
                    Some(LoweredType::Pointer { .. })
                );
                let dst_is_ptr = matches!(
                    self.workspace.type_table().get(dst_peeled),
                    Some(LoweredType::Pointer { .. })
                );
                if (src_is_flt && dst_is_ptr) || (src_is_ptr && dst_is_flt) {
                    return Err(DirectIneligibleReason::new(
                        "cast-float-ptr",
                        "casting between float and raw pointer is unsupported",
                    ));
                }
            }
            LoweredInstrKind::ConstructBorrow { type_id, path, .. } => {
                self.validate_type(*type_id)?;
                if !self.is_pure && !self.abi_trap_containment && can_fault(path, proven_safe) {
                    self.needs_runtime_archive = true;
                }
            }
            LoweredInstrKind::ConstructLinear { kind, type_id, .. } => {
                self.validate_type(*type_id)?;
                if matches!(
                    kind,
                    LoweredLinearKind::Vector | LoweredLinearKind::Sequence
                ) {
                    self.needs_runtime_archive = true;
                }
            }
            LoweredInstrKind::ConstructPointer { type_id, .. }
            | LoweredInstrKind::WeakDowngrade { type_id, .. }
            | LoweredInstrKind::WeakUpgrade { type_id, .. } => {
                self.validate_type(*type_id)?;
                self.needs_runtime_archive = true;
            }
            LoweredInstrKind::BinaryOp { op, left, right } => {
                if matches!(
                    op,
                    LoweredBinaryOp::Eq
                        | LoweredBinaryOp::Ne
                        | LoweredBinaryOp::Lt
                        | LoweredBinaryOp::Le
                        | LoweredBinaryOp::Gt
                        | LoweredBinaryOp::Ge
                ) {
                    self.validate_comparison_operands(routine, *left, *right, "cmp")?;
                } else {
                    let lhs = self.local_scalar_kind(routine, *left)?;
                    let rhs = self.local_scalar_kind(routine, *right)?;
                    let valid = match op {
                        LoweredBinaryOp::Add => {
                            matches!(
                                (lhs, rhs),
                                (ScalarOpKind::Int(a), ScalarOpKind::Int(b)) if a == b
                            ) || matches!(
                                (lhs, rhs),
                                (ScalarOpKind::Float(a), ScalarOpKind::Float(b)) if a == b
                            ) || matches!(
                                (lhs, rhs),
                                (ScalarOpKind::Str, ScalarOpKind::Str)
                                    | (ScalarOpKind::Str, ScalarOpKind::Char)
                                    | (ScalarOpKind::Char, ScalarOpKind::Str)
                            )
                        }
                        LoweredBinaryOp::Sub
                        | LoweredBinaryOp::Mul
                        | LoweredBinaryOp::Div
                        | LoweredBinaryOp::Mod
                        | LoweredBinaryOp::Pow => {
                            matches!(
                                (lhs, rhs),
                                (ScalarOpKind::Int(a), ScalarOpKind::Int(b)) if a == b
                            ) || matches!(
                                (lhs, rhs),
                                (ScalarOpKind::Float(a), ScalarOpKind::Float(b)) if a == b
                            )
                        }
                        LoweredBinaryOp::And | LoweredBinaryOp::Or => {
                            matches!((lhs, rhs), (ScalarOpKind::Bool, ScalarOpKind::Bool))
                        }
                        LoweredBinaryOp::Xor => {
                            matches!((lhs, rhs), (ScalarOpKind::Bool, ScalarOpKind::Bool))
                                || matches!(
                                    (lhs, rhs),
                                    (ScalarOpKind::Int(a), ScalarOpKind::Int(b)) if a == b
                                )
                        }
                        _ => unreachable!(),
                    };
                    if !valid {
                        return Err(DirectIneligibleReason::new(
                            "binop-operand-types",
                            format!(
                                "binary operator {:?} has unsupported operand types {:?} and {:?}",
                                op, lhs, rhs
                            ),
                        ));
                    }
                    let float_mod =
                        *op == LoweredBinaryOp::Mod && matches!(lhs, ScalarOpKind::Float(_));
                    let float_pow =
                        *op == LoweredBinaryOp::Pow && matches!(lhs, ScalarOpKind::Float(_));
                    let int128_divmod =
                        matches!(lhs, ScalarOpKind::Int(IntWidth::I128 | IntWidth::U128))
                            && matches!(op, LoweredBinaryOp::Div | LoweredBinaryOp::Mod);
                    let traps_int = !proven_safe
                        && matches!(
                            op,
                            LoweredBinaryOp::Add
                                | LoweredBinaryOp::Sub
                                | LoweredBinaryOp::Mul
                                | LoweredBinaryOp::Div
                                | LoweredBinaryOp::Mod
                        )
                        && matches!(lhs, ScalarOpKind::Int(_));
                    let has_str = lhs == ScalarOpKind::Str || rhs == ScalarOpKind::Str;
                    if self.is_pure {
                        if has_str || float_pow {
                            return Err(DirectIneligibleReason::new(
                                "pure-fol-unsupported-binop",
                                format!(
                                    "binary op {:?} on {:?} is unsupported on this target",
                                    op, lhs
                                ),
                            ));
                        }
                    } else if has_str
                        || *op == LoweredBinaryOp::Pow
                        || float_mod
                        || int128_divmod
                        || (traps_int && !self.abi_trap_containment)
                    {
                        self.needs_runtime_archive = true;
                    }
                }
            }
            LoweredInstrKind::UnaryOp { op, operand } => {
                let kind = self.local_scalar_kind(routine, *operand)?;
                match op {
                    LoweredUnaryOp::Neg => {
                        if !kind.is_signed_int() && !matches!(kind, ScalarOpKind::Float(_)) {
                            return Err(DirectIneligibleReason::new(
                                "unop-operand-type",
                                format!("unary neg does not support operand type {:?}", kind),
                            ));
                        }
                        if !self.is_pure
                            && !self.abi_trap_containment
                            && !proven_safe
                            && kind.is_signed_int()
                        {
                            self.needs_runtime_archive = true;
                        }
                    }
                    LoweredUnaryOp::Not => {
                        if !matches!(kind, ScalarOpKind::Bool | ScalarOpKind::Int(_)) {
                            return Err(DirectIneligibleReason::new(
                                "unop-operand-type",
                                format!("unary not does not support operand type {:?}", kind),
                            ));
                        }
                    }
                }
            }
            LoweredInstrKind::ForeignCall(fc) => {
                self.validate_foreign_call(routine, instr, fc)?;
            }
            LoweredInstrKind::SpawnCall { callee, .. } => {
                self.enqueue_routine(*callee);
                self.needs_runtime_archive = true;
                self.uses_tasks = true;
            }
            LoweredInstrKind::AsyncCall {
                callee, error_type, ..
            } => {
                self.enqueue_routine(*callee);
                if let Some(err_ty) = error_type {
                    self.validate_type(*err_ty)?;
                }
                self.needs_runtime_archive = true;
                self.uses_tasks = true;
            }
            LoweredInstrKind::AwaitEventual { error_type, .. } => {
                if let Some(err_ty) = error_type {
                    self.validate_type(*err_ty)?;
                }
                self.needs_runtime_archive = true;
            }
            LoweredInstrKind::InitChannel { .. }
            | LoweredInstrKind::ChannelSender { .. }
            | LoweredInstrKind::ChannelReceiver { .. }
            | LoweredInstrKind::ChannelSend { .. }
            | LoweredInstrKind::ChannelReceiveOptional { .. }
            | LoweredInstrKind::ChannelTryReceive { .. }
            | LoweredInstrKind::ChannelIsClosed { .. }
            | LoweredInstrKind::ProcessorYield
            | LoweredInstrKind::MutexLock { .. }
            | LoweredInstrKind::MutexUnlock { .. }
            | LoweredInstrKind::StoreMutexValue { .. } => {
                self.needs_runtime_archive = true;
            }
            LoweredInstrKind::ConstructRelation { type_id, tuples } => {
                self.validate_type(*type_id)?;
                let resolved = self.resolve_type_id(*type_id)?;
                let columns = match self.workspace.type_table().get(resolved) {
                    Some(LoweredType::Relation { columns }) => columns.clone(),
                    _ => {
                        return Err(DirectIneligibleReason::new(
                            "instr-construct-relation",
                            "ConstructRelation target type is not a relation",
                        ));
                    }
                };
                for tuple in tuples {
                    if tuple.len() != columns.len() {
                        return Err(DirectIneligibleReason::new(
                            "instr-construct-relation",
                            "ConstructRelation tuple arity does not match column count",
                        ));
                    }
                }
                self.needs_runtime_archive = true;
            }
            LoweredInstrKind::RelationOp {
                base,
                field,
                op,
                values,
            } => {
                let mut current = routine
                    .locals
                    .get(*base)
                    .and_then(|l| l.type_id)
                    .ok_or_else(|| {
                        DirectIneligibleReason::new(
                            "instr-relation-op",
                            "RelationOp base local has no lowered type",
                        )
                    })?;
                if let Some(field_name) = field {
                    current = self.peel_place_wrappers(current)?;
                    current = match self.workspace.type_table().get(current) {
                        Some(LoweredType::Record { fields, .. }) => {
                            fields.get(field_name).copied().ok_or_else(|| {
                                DirectIneligibleReason::new(
                                    "instr-relation-op",
                                    format!("RelationOp field '{field_name}' not found"),
                                )
                            })?
                        }
                        _ => {
                            return Err(DirectIneligibleReason::new(
                                "instr-relation-op",
                                "RelationOp field projection requires a record base",
                            ));
                        }
                    };
                }
                current = self.peel_place_wrappers(current)?;
                let columns = match self.workspace.type_table().get(current) {
                    Some(LoweredType::Relation { columns }) => columns.clone(),
                    _ => {
                        return Err(DirectIneligibleReason::new(
                            "instr-relation-op",
                            "RelationOp target is not a relation",
                        ));
                    }
                };
                match op {
                    RelationOp::Add | RelationOp::Remove | RelationOp::Has => {
                        if values.len() != columns.len() {
                            return Err(DirectIneligibleReason::new(
                                "instr-relation-op",
                                "RelationOp value count does not match relation arity",
                            ));
                        }
                    }
                    RelationOp::Len => {
                        if !values.is_empty() {
                            return Err(DirectIneligibleReason::new(
                                "instr-relation-op",
                                "RelationOp::Len takes no value arguments",
                            ));
                        }
                    }
                }
                self.needs_runtime_archive = true;
            }
            LoweredInstrKind::Query(q) => {
                let arity = match &q.relation {
                    LoweredQueryRelation::Value(local) => {
                        if !q.rel_args.is_empty() {
                            return Err(DirectIneligibleReason::new(
                                "instr-query",
                                "value relation query cannot take relation arguments",
                            ));
                        }
                        let ty = routine
                            .locals
                            .get(*local)
                            .and_then(|l| l.type_id)
                            .ok_or_else(|| {
                                DirectIneligibleReason::new(
                                    "instr-query",
                                    "query value local has no lowered type",
                                )
                            })?;
                        let peeled = self.peel_place_wrappers(ty)?;
                        match self.workspace.type_table().get(peeled) {
                            Some(LoweredType::Relation { columns }) => columns.len(),
                            _ => {
                                return Err(DirectIneligibleReason::new(
                                    "instr-query",
                                    "value query target is not a relation",
                                ));
                            }
                        }
                    }
                    LoweredQueryRelation::Rules { package, relation } => {
                        let logic = self
                            .workspace
                            .package(package)
                            .and_then(|pkg| pkg.logic.as_ref())
                            .ok_or_else(|| {
                                DirectIneligibleReason::new(
                                    "instr-query",
                                    "rule-set query targets a package without a logic table",
                                )
                            })?;
                        let program = logic.program.program();
                        if relation.index() >= program.relations.len() {
                            return Err(DirectIneligibleReason::new(
                                "instr-query",
                                "rule-set query relation id out of range",
                            ));
                        }
                        let rel = program.relation(*relation);
                        if rel.rules().is_none() {
                            return Err(DirectIneligibleReason::new(
                                "instr-query",
                                format!("rule-set query targets non-rule relation '{}'", rel.name),
                            ));
                        }
                        if q.rel_args.len() != rel.params().len() {
                            return Err(DirectIneligibleReason::new(
                                "instr-query",
                                "rule-set query relation argument count mismatch",
                            ));
                        }
                        self.enqueue_logic_relation(package.clone(), *relation);
                        rel.arity()
                    }
                };
                if arity > fol_logic::plan::MAX_ARITY {
                    return Err(DirectIneligibleReason::new(
                        "instr-query",
                        format!(
                            "query relation arity {} exceeds maximum supported arity {}",
                            arity,
                            fol_logic::plan::MAX_ARITY
                        ),
                    ));
                }
                if (q.free_mask & !fol_logic::plan::full_mask(arity)) != 0 {
                    return Err(DirectIneligibleReason::new(
                        "instr-query",
                        "query free_mask has bits set beyond relation arity",
                    ));
                }
                let expected = q.args.len() + q.free_mask.count_ones() as usize;
                if expected != arity {
                    return Err(DirectIneligibleReason::new(
                        "instr-query",
                        "query bound + free column count does not match relation arity",
                    ));
                }
                self.needs_runtime_archive = true;
            }
            LoweredInstrKind::ConstraintCall { .. } => {
                return Err(DirectIneligibleReason::new(
                    "instr-constraint-call",
                    "unmonomorphized constraint calls are unsupported",
                ));
            }
        }

        Ok(())
    }

    fn inspect_terminator(
        &mut self,
        routine: &LoweredRoutine,
        terminator: &LoweredTerminator,
    ) -> Result<(), DirectIneligibleReason> {
        match terminator {
            LoweredTerminator::Jump { .. }
            | LoweredTerminator::Branch { .. }
            | LoweredTerminator::Switch { .. }
            | LoweredTerminator::Return { .. }
            | LoweredTerminator::Report { .. }
            | LoweredTerminator::Unreachable => Ok(()),
            LoweredTerminator::Panic { value, .. } => {
                if !self.is_pure && !self.abi_trap_containment {
                    self.needs_runtime_archive = true;
                }
                if let Some(local_id) = value {
                    if let Some(ty) = routine.locals.get(*local_id).and_then(|l| l.type_id) {
                        if self.type_contains_unformattable_concurrency(ty, &mut HashSet::default())
                        {
                            return Err(DirectIneligibleReason::new(
                                "panic-unformattable-payload",
                                "a panic value contains a concurrency handle, which has no text",
                            ));
                        }
                        self.validate_type(ty)?;
                    }
                }
                Ok(())
            }
        }
    }

    fn validate_type(&mut self, type_id: LoweredTypeId) -> Result<(), DirectIneligibleReason> {
        let mut active = HashSet::default();
        self.validate_type_inner(type_id, &mut active)?;
        self.layout_cache
            .layout_of(type_id)
            .map_err(|error| DirectIneligibleReason::new("type-layout", error.to_string()))?;
        Ok(())
    }

    fn validate_type_inner(
        &mut self,
        type_id: LoweredTypeId,
        active: &mut HashSet<LoweredTypeId>,
    ) -> Result<(), DirectIneligibleReason> {
        if self.validated_types.contains(&type_id) || !active.insert(type_id) {
            return Ok(());
        }

        let ty = self
            .workspace
            .type_table()
            .get(type_id)
            .cloned()
            .ok_or_else(|| {
                DirectIneligibleReason::new(
                    "type-missing",
                    format!("lowered type {:?} is missing from type table", type_id),
                )
            })?;

        match ty {
            LoweredType::Builtin(b) => {
                if self.is_pure && b == LoweredBuiltinType::Str {
                    return Err(DirectIneligibleReason::new(
                        "pure-fol-str",
                        "strings are unsupported on this target",
                    ));
                }
            }
            LoweredType::GenericParameter { name } => {
                return Err(DirectIneligibleReason::new(
                    "type-generic-param",
                    format!("generic parameter '{name}' is unsupported"),
                ));
            }
            LoweredType::ForeignHandle { alias, domain } => {
                if self.arch != TargetArch::X86_64 && !self.links_import(&alias) {
                    return Err(DirectIneligibleReason::new(
                        "type-foreign-handle",
                        format!("foreign handle '{alias}::{domain}' is unsupported"),
                    ));
                }
            }
            LoweredType::ForeignRecord {
                alias,
                name,
                fields,
                align,
            } => {
                if self.arch != TargetArch::X86_64 {
                    return Err(DirectIneligibleReason::new(
                        "type-foreign-record",
                        format!("foreign record '{alias}::{name}' is unsupported"),
                    ));
                }
                if let Some(a) = align {
                    let restaged = self.linked_imports.contains(&alias);
                    if (a > 16 && !restaged) || (a > 0 && !a.is_power_of_two()) {
                        return Err(DirectIneligibleReason::new(
                            "type-foreign-record-align",
                            format!(
                                "foreign record '{alias}::{name}' alignment {a} exceeds 16 or is not a power of two"
                            ),
                        ));
                    }
                }
                for (_, field_ty) in fields {
                    self.validate_type_inner(field_ty, active)?;
                }
            }
            LoweredType::Channel { element_type }
            | LoweredType::ChannelSender { element_type }
            | LoweredType::ChannelReceiver { element_type } => {
                self.needs_runtime_archive = true;
                self.validate_type_inner(element_type, active)?;
            }
            LoweredType::Eventual {
                value_type,
                error_type,
            } => {
                self.needs_runtime_archive = true;
                self.validate_type_inner(value_type, active)?;
                if let Some(err_ty) = error_type {
                    self.validate_type_inner(err_ty, active)?;
                }
            }
            LoweredType::Relation { columns } => {
                if columns.len() > fol_logic::plan::MAX_ARITY {
                    return Err(DirectIneligibleReason::new(
                        "type-relation-arity",
                        format!(
                            "relation arity {} exceeds maximum supported arity {}",
                            columns.len(),
                            fol_logic::plan::MAX_ARITY
                        ),
                    ));
                }
                self.needs_runtime_archive = true;
                for col_ty in columns {
                    self.validate_type_inner(col_ty, active)?;
                    self.layout_cache
                        .lowered_type_to_column_type(col_ty)
                        .map_err(|e| {
                            DirectIneligibleReason::new("type-relation-col", e.to_string())
                        })?;
                }
            }
            LoweredType::Array { size: None, .. } => {
                return Err(DirectIneligibleReason::new(
                    "type-unsized-array",
                    "unsized array types are unsupported",
                ));
            }
            LoweredType::Owned { inner } => {
                self.needs_runtime_archive = true;
                self.validate_type_inner(inner, active)?;
            }
            LoweredType::Set { member_types } => {
                let [element_type] = member_types.as_slice() else {
                    return Err(DirectIneligibleReason::new(
                        "type-set-heterogeneous",
                        format!(
                            "a set with several member types, '{}', cannot run; use a record with one field for each member",
                            self.workspace.type_table().render_type(type_id)
                        ),
                    ));
                };
                if self.type_contains_concurrency_handle(*element_type, &mut HashSet::default()) {
                    return Err(DirectIneligibleReason::new(
                        "set-concurrency-element",
                        "set elements containing concurrency handles are unsupported",
                    ));
                }
                self.needs_runtime_archive = true;
                self.validate_type_inner(*element_type, active)?;
            }
            LoweredType::Vector { element_type } | LoweredType::Sequence { element_type } => {
                self.needs_runtime_archive = true;
                self.validate_type_inner(element_type, active)?;
            }
            LoweredType::Map {
                key_type,
                value_type,
            } => {
                if self.type_contains_concurrency_handle(key_type, &mut HashSet::default()) {
                    return Err(DirectIneligibleReason::new(
                        "map-concurrency-key",
                        "map keys containing concurrency handles are unsupported",
                    ));
                }
                self.needs_runtime_archive = true;
                self.validate_type_inner(key_type, active)?;
                self.validate_type_inner(value_type, active)?;
            }
            LoweredType::Array {
                element_type,
                size: Some(_),
            }
            | LoweredType::Borrowed {
                inner: element_type,
                ..
            }
            | LoweredType::Optional {
                inner: element_type,
            } => {
                self.validate_type_inner(element_type, active)?;
            }
            LoweredType::Pointer {
                target,
                shared,
                weak,
                sync,
                ..
            } => {
                if shared || weak || sync {
                    self.needs_runtime_archive = true;
                }
                self.validate_type_inner(target, active)?;
            }
            LoweredType::Error { inner } => {
                if let Some(inner_ty) = inner {
                    self.validate_type_inner(inner_ty, active)?;
                }
            }
            LoweredType::Record { fields, .. } => {
                for field_ty in fields.values() {
                    self.validate_type_inner(*field_ty, active)?;
                }
            }
            LoweredType::Entry { variants, .. } => {
                for payload_ty in variants.values().flatten() {
                    self.validate_type_inner(*payload_ty, active)?;
                }
            }
            LoweredType::Routine(sig) => {
                for param in sig.params {
                    self.validate_type_inner(param, active)?;
                }
                if let Some(ret) = sig.return_type {
                    self.validate_type_inner(ret, active)?;
                }
                if let Some(err) = sig.error_type {
                    self.validate_type_inner(err, active)?;
                }
            }
            LoweredType::Named {
                package,
                symbol,
                name,
            } => {
                let decl = self
                    .workspace
                    .package(&package)
                    .and_then(|pkg| pkg.type_decls.get(&symbol))
                    .ok_or_else(|| {
                        DirectIneligibleReason::new(
                            "type-unresolved-named",
                            format!("unresolved named type '{name}'"),
                        )
                    })?;
                let target = match decl.kind {
                    LoweredTypeDeclKind::Alias { target_type } => target_type,
                    LoweredTypeDeclKind::Record { .. } | LoweredTypeDeclKind::Entry { .. } => {
                        decl.runtime_type
                    }
                };
                self.validate_type_inner(target, active)?;
            }
        }

        active.remove(&type_id);
        self.validated_types.insert(type_id);
        Ok(())
    }

    fn resolve_type_id(
        &self,
        type_id: LoweredTypeId,
    ) -> Result<LoweredTypeId, DirectIneligibleReason> {
        self.layout_cache
            .resolve_type_id(type_id)
            .map_err(|error| DirectIneligibleReason::new("type-resolve", error.to_string()))
    }

    fn peel_wrappers(
        &self,
        mut type_id: LoweredTypeId,
    ) -> Result<LoweredTypeId, DirectIneligibleReason> {
        let mut seen = fol_types::tables::HashSet::default();
        loop {
            type_id = self.resolve_type_id(type_id)?;
            if !seen.insert(type_id) {
                return Err(DirectIneligibleReason::new(
                    "type-cycle",
                    format!("cyclic wrapper type {:?}", type_id),
                ));
            }
            match self.workspace.type_table().get(type_id) {
                Some(LoweredType::Owned { inner }) | Some(LoweredType::Borrowed { inner, .. }) => {
                    type_id = *inner
                }
                _ => return Ok(type_id),
            }
        }
    }

    fn peel_place_wrappers(
        &self,
        mut type_id: LoweredTypeId,
    ) -> Result<LoweredTypeId, DirectIneligibleReason> {
        let mut seen = fol_types::tables::HashSet::default();
        loop {
            type_id = self.resolve_type_id(type_id)?;
            if !seen.insert(type_id) {
                return Err(DirectIneligibleReason::new(
                    "type-cycle",
                    format!("cyclic wrapper type {:?}", type_id),
                ));
            }
            match self.workspace.type_table().get(type_id) {
                Some(LoweredType::Owned { inner })
                | Some(LoweredType::Borrowed { inner, .. })
                | Some(LoweredType::Pointer { target: inner, .. }) => type_id = *inner,
                _ => return Ok(type_id),
            }
        }
    }

    fn is_int128_type(&self, type_id: LoweredTypeId) -> Result<bool, DirectIneligibleReason> {
        let peeled = self.peel_wrappers(type_id)?;
        Ok(matches!(
            self.workspace.type_table().get(peeled),
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(
                IntWidth::I128 | IntWidth::U128
            )))
        ))
    }

    fn is_entry_cli_param_type(
        &self,
        type_id: LoweredTypeId,
    ) -> Result<bool, DirectIneligibleReason> {
        let resolved = self.resolve_type_id(type_id)?;
        Ok(matches!(
            self.workspace.type_table().get(resolved),
            Some(LoweredType::Builtin(
                LoweredBuiltinType::Int(_)
                    | LoweredBuiltinType::Float(_)
                    | LoweredBuiltinType::Bool
                    | LoweredBuiltinType::Char(_)
                    | LoweredBuiltinType::Str
            ))
        ))
    }

    fn type_contains_str(&self, type_id: LoweredTypeId, seen: &mut HashSet<LoweredTypeId>) -> bool {
        let Ok(resolved) = self.resolve_type_id(type_id) else {
            return false;
        };
        if !seen.insert(resolved) {
            return false;
        }
        match self.workspace.type_table().get(resolved) {
            Some(LoweredType::Builtin(LoweredBuiltinType::Str)) => true,
            Some(
                LoweredType::Owned { inner }
                | LoweredType::Borrowed { inner, .. }
                | LoweredType::Optional { inner }
                | LoweredType::Pointer { target: inner, .. }
                | LoweredType::Array {
                    element_type: inner,
                    ..
                }
                | LoweredType::Vector {
                    element_type: inner,
                }
                | LoweredType::Sequence {
                    element_type: inner,
                },
            ) => self.type_contains_str(*inner, seen),
            Some(LoweredType::Set { member_types }) => member_types
                .iter()
                .any(|&m| self.type_contains_str(m, seen)),
            Some(LoweredType::Relation { columns }) => {
                columns.iter().any(|&c| self.type_contains_str(c, seen))
            }
            Some(LoweredType::Error { inner: Some(inner) }) => self.type_contains_str(*inner, seen),
            Some(LoweredType::Map {
                key_type,
                value_type,
            }) => {
                self.type_contains_str(*key_type, seen) || self.type_contains_str(*value_type, seen)
            }
            Some(LoweredType::Record { fields, .. }) => fields
                .values()
                .any(|&fty| self.type_contains_str(fty, seen)),
            Some(LoweredType::ForeignRecord { fields, .. }) => fields
                .iter()
                .any(|(_, fty)| self.type_contains_str(*fty, seen)),
            Some(LoweredType::Entry { variants, .. }) => variants
                .values()
                .flatten()
                .any(|&pty| self.type_contains_str(pty, seen)),
            _ => false,
        }
    }

    fn type_contains_unformattable_concurrency(
        &self,
        type_id: LoweredTypeId,
        seen: &mut HashSet<LoweredTypeId>,
    ) -> bool {
        let Ok(resolved) = self.resolve_type_id(type_id) else {
            return false;
        };
        if !seen.insert(resolved) {
            return false;
        }
        match self.workspace.type_table().get(resolved) {
            Some(
                LoweredType::Channel { .. }
                | LoweredType::ChannelReceiver { .. }
                | LoweredType::Eventual { .. },
            ) => true,
            Some(
                LoweredType::Owned { inner }
                | LoweredType::Borrowed { inner, .. }
                | LoweredType::Optional { inner }
                | LoweredType::Pointer { target: inner, .. }
                | LoweredType::Array {
                    element_type: inner,
                    ..
                }
                | LoweredType::Vector {
                    element_type: inner,
                }
                | LoweredType::Sequence {
                    element_type: inner,
                },
            ) => self.type_contains_unformattable_concurrency(*inner, seen),
            Some(LoweredType::Set { member_types }) => member_types
                .iter()
                .any(|&m| self.type_contains_unformattable_concurrency(m, seen)),
            Some(LoweredType::Relation { columns }) => columns
                .iter()
                .any(|&c| self.type_contains_unformattable_concurrency(c, seen)),
            Some(LoweredType::Error { inner: Some(inner) }) => {
                self.type_contains_unformattable_concurrency(*inner, seen)
            }
            Some(LoweredType::Map {
                key_type,
                value_type,
            }) => {
                self.type_contains_unformattable_concurrency(*key_type, seen)
                    || self.type_contains_unformattable_concurrency(*value_type, seen)
            }
            Some(LoweredType::Record { fields, .. }) => fields
                .values()
                .any(|&fty| self.type_contains_unformattable_concurrency(fty, seen)),
            Some(LoweredType::ForeignRecord { fields, .. }) => fields
                .iter()
                .any(|(_, fty)| self.type_contains_unformattable_concurrency(*fty, seen)),
            Some(LoweredType::Entry { variants, .. }) => variants
                .values()
                .flatten()
                .any(|&pty| self.type_contains_unformattable_concurrency(pty, seen)),
            _ => false,
        }
    }

    fn type_contains_concurrency_handle(
        &self,
        type_id: LoweredTypeId,
        seen: &mut HashSet<LoweredTypeId>,
    ) -> bool {
        let Ok(resolved) = self.resolve_type_id(type_id) else {
            return false;
        };
        if !seen.insert(resolved) {
            return false;
        }
        match self.workspace.type_table().get(resolved) {
            Some(
                LoweredType::Channel { .. }
                | LoweredType::ChannelSender { .. }
                | LoweredType::ChannelReceiver { .. }
                | LoweredType::Eventual { .. },
            ) => true,
            Some(
                LoweredType::Owned { inner }
                | LoweredType::Borrowed { inner, .. }
                | LoweredType::Optional { inner }
                | LoweredType::Pointer { target: inner, .. }
                | LoweredType::Array {
                    element_type: inner,
                    ..
                }
                | LoweredType::Vector {
                    element_type: inner,
                }
                | LoweredType::Sequence {
                    element_type: inner,
                },
            ) => self.type_contains_concurrency_handle(*inner, seen),
            Some(LoweredType::Set { member_types }) => member_types
                .iter()
                .any(|&m| self.type_contains_concurrency_handle(m, seen)),
            Some(LoweredType::Relation { columns }) => columns
                .iter()
                .any(|&c| self.type_contains_concurrency_handle(c, seen)),
            Some(LoweredType::Error { inner: Some(inner) }) => {
                self.type_contains_concurrency_handle(*inner, seen)
            }
            Some(LoweredType::Map {
                key_type,
                value_type,
            }) => {
                self.type_contains_concurrency_handle(*key_type, seen)
                    || self.type_contains_concurrency_handle(*value_type, seen)
            }
            Some(LoweredType::Record { fields, .. }) => fields
                .values()
                .any(|&fty| self.type_contains_concurrency_handle(fty, seen)),
            Some(LoweredType::ForeignRecord { fields, .. }) => fields
                .iter()
                .any(|(_, fty)| self.type_contains_concurrency_handle(*fty, seen)),
            Some(LoweredType::Entry { variants, .. }) => variants
                .values()
                .flatten()
                .any(|&pty| self.type_contains_concurrency_handle(pty, seen)),
            _ => false,
        }
    }

    fn validate_comparison_operands(
        &mut self,
        routine: &LoweredRoutine,
        left: LoweredLocalId,
        right: LoweredLocalId,
        op_name: &str,
    ) -> Result<(), DirectIneligibleReason> {
        let lhs_ty = routine
            .locals
            .get(left)
            .and_then(|l| l.type_id)
            .ok_or_else(|| {
                DirectIneligibleReason::new(
                    "op-untyped-operand",
                    format!("operand local {:?} has no lowered type", left),
                )
            })?;
        let rhs_ty = routine
            .locals
            .get(right)
            .and_then(|l| l.type_id)
            .ok_or_else(|| {
                DirectIneligibleReason::new(
                    "op-untyped-operand",
                    format!("operand local {:?} has no lowered type", right),
                )
            })?;
        self.validate_type(lhs_ty)?;
        self.validate_type(rhs_ty)?;
        let lhs_peeled = self.peel_wrappers(lhs_ty)?;
        let rhs_peeled = self.peel_wrappers(rhs_ty)?;
        if lhs_peeled != rhs_peeled {
            return Err(DirectIneligibleReason::new(
                "binop-operand-types",
                format!(
                    "comparison operator '{op_name}' has mismatched operand types {:?} and {:?}",
                    lhs_peeled, rhs_peeled
                ),
            ));
        }
        if self.type_contains_concurrency_handle(lhs_peeled, &mut HashSet::default()) {
            return Err(DirectIneligibleReason::new(
                "cmp-concurrency-handle",
                format!("comparison operator '{op_name}' on concurrency handles is unsupported"),
            ));
        }
        let mut seen = fol_types::tables::HashSet::default();
        if self.type_contains_str(lhs_peeled, &mut seen) {
            self.needs_runtime_archive = true;
        }
        Ok(())
    }

    fn is_cast_scalar_type(&self, type_id: LoweredTypeId) -> Result<bool, DirectIneligibleReason> {
        let peeled = self.peel_wrappers(type_id)?;
        Ok(matches!(
            self.workspace.type_table().get(peeled),
            Some(LoweredType::Builtin(
                LoweredBuiltinType::Int(_)
                    | LoweredBuiltinType::Float(_)
                    | LoweredBuiltinType::Bool
                    | LoweredBuiltinType::Char(_)
            )) | Some(LoweredType::Pointer { raw: true, .. })
        ))
    }

    fn is_str_type(&self, type_id: LoweredTypeId) -> Result<bool, DirectIneligibleReason> {
        let peeled = self.peel_wrappers(type_id)?;
        Ok(matches!(
            self.workspace.type_table().get(peeled),
            Some(LoweredType::Builtin(LoweredBuiltinType::Str))
        ))
    }

    fn matches_hosted_value_type(
        &self,
        type_id: LoweredTypeId,
        expected: HostedValueType,
        peel: bool,
    ) -> Result<bool, DirectIneligibleReason> {
        let resolved = if peel && !matches!(expected, HostedValueType::MutBorrowVecU8) {
            self.peel_wrappers(type_id)?
        } else {
            self.resolve_type_id(type_id)?
        };
        let Some(ty) = self.workspace.type_table().get(resolved) else {
            return Ok(false);
        };
        Ok(match expected {
            HostedValueType::Int => matches!(
                ty,
                LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::DEFAULT))
            ),
            HostedValueType::Bool => {
                matches!(ty, LoweredType::Builtin(LoweredBuiltinType::Bool))
            }
            HostedValueType::Str => {
                matches!(ty, LoweredType::Builtin(LoweredBuiltinType::Str))
            }
            HostedValueType::VecInt => match ty {
                LoweredType::Vector { element_type } => matches!(
                    self.workspace
                        .type_table()
                        .get(self.resolve_type_id(*element_type)?),
                    Some(LoweredType::Builtin(LoweredBuiltinType::Int(
                        IntWidth::DEFAULT
                    )))
                ),
                _ => false,
            },
            HostedValueType::VecU8 => match ty {
                LoweredType::Vector { element_type } => matches!(
                    self.workspace
                        .type_table()
                        .get(self.resolve_type_id(*element_type)?),
                    Some(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::U8)))
                ),
                _ => false,
            },
            HostedValueType::MutBorrowVecU8 => match ty {
                LoweredType::Borrowed {
                    inner,
                    mutable: true,
                    ..
                } => match self
                    .workspace
                    .type_table()
                    .get(self.resolve_type_id(*inner)?)
                {
                    Some(LoweredType::Vector { element_type }) => matches!(
                        self.workspace
                            .type_table()
                            .get(self.resolve_type_id(*element_type)?),
                        Some(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::U8)))
                    ),
                    _ => false,
                },
                _ => false,
            },
            HostedValueType::VecStr => match ty {
                LoweredType::Vector { element_type } => matches!(
                    self.workspace
                        .type_table()
                        .get(self.resolve_type_id(*element_type)?),
                    Some(LoweredType::Builtin(LoweredBuiltinType::Str))
                ),
                _ => false,
            },
        })
    }

    fn validate_hosted_hook_types(
        &self,
        routine: &LoweredRoutine,
        instr: &LoweredInstr,
        name: &str,
        args: &[LoweredLocalId],
        error_type: Option<LoweredTypeId>,
        spec: HostedHookSpec,
    ) -> Result<(), DirectIneligibleReason> {
        if error_type.is_some() {
            return Err(DirectIneligibleReason::new(
                "runtime-hook-error-type",
                format!("runtime hook '.{name}' does not support a recoverable error type"),
            ));
        }
        if args.len() != spec.params.len() {
            return Err(DirectIneligibleReason::new(
                "runtime-hook-arity",
                format!(
                    "runtime hook '.{name}' expected {} argument(s), got {}",
                    spec.params.len(),
                    args.len()
                ),
            ));
        }
        for (idx, (&arg_id, &expected)) in args.iter().zip(spec.params.iter()).enumerate() {
            let arg_ty = routine
                .locals
                .get(arg_id)
                .and_then(|l| l.type_id)
                .ok_or_else(|| {
                    DirectIneligibleReason::new(
                        "runtime-hook-untyped-arg",
                        format!("runtime hook '.{name}' argument {idx} has no lowered type"),
                    )
                })?;
            if !self.matches_hosted_value_type(arg_ty, expected, true)? {
                return Err(DirectIneligibleReason::new(
                    "runtime-hook-arg-type",
                    format!(
                        "runtime hook '.{name}' argument {idx} does not match expected type {:?}",
                        expected
                    ),
                ));
            }
        }
        if let Some(res_id) = instr.result {
            let res_ty = routine
                .locals
                .get(res_id)
                .and_then(|l| l.type_id)
                .ok_or_else(|| {
                    DirectIneligibleReason::new(
                        "runtime-hook-untyped-result",
                        format!("runtime hook '.{name}' result has no lowered type"),
                    )
                })?;
            if !self.matches_hosted_value_type(res_ty, spec.ret, false)? {
                return Err(DirectIneligibleReason::new(
                    "runtime-hook-result-type",
                    format!(
                        "runtime hook '.{name}' result does not match expected type {:?}",
                        spec.ret
                    ),
                ));
            }
        }
        Ok(())
    }

    fn is_native_asm_abi_type(
        &self,
        type_id: LoweredTypeId,
        allow_void: bool,
        allow_borrowed: bool,
    ) -> Result<bool, DirectIneligibleReason> {
        let resolved = self.resolve_type_id(type_id)?;
        Ok(match self.workspace.type_table().get(resolved) {
            Some(LoweredType::Builtin(LoweredBuiltinType::Never)) => allow_void,
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(w))) => {
                !matches!(w, IntWidth::I128 | IntWidth::U128)
            }
            Some(LoweredType::Builtin(
                LoweredBuiltinType::Float(_)
                | LoweredBuiltinType::Bool
                | LoweredBuiltinType::Char(_),
            )) => true,
            Some(LoweredType::Pointer { raw: true, .. }) => true,
            Some(LoweredType::Borrowed { inner, .. }) if allow_borrowed && !allow_void => {
                let mut visiting = HashSet::default();
                self.is_native_asm_borrowed_pointee(*inner, &mut visiting)?
            }
            _ => false,
        })
    }

    fn is_native_asm_borrowed_pointee(
        &self,
        type_id: LoweredTypeId,
        visiting: &mut HashSet<LoweredTypeId>,
    ) -> Result<bool, DirectIneligibleReason> {
        let resolved = self.resolve_type_id(type_id)?;
        match self.workspace.type_table().get(resolved) {
            Some(LoweredType::Vector { element_type })
            | Some(LoweredType::Array { element_type, .. }) => {
                Ok(self.is_native_asm_abi_type(*element_type, false, false)?
                    || self.is_native_asm_record(*element_type, visiting)?)
            }
            Some(LoweredType::Record { .. }) => self.is_native_asm_record(resolved, visiting),
            _ => self.is_native_asm_abi_type(resolved, false, false),
        }
    }

    fn is_native_asm_record(
        &self,
        type_id: LoweredTypeId,
        visiting: &mut HashSet<LoweredTypeId>,
    ) -> Result<bool, DirectIneligibleReason> {
        let resolved = self.resolve_type_id(type_id)?;
        if !visiting.insert(resolved) {
            return Ok(false);
        }
        let field_tys: Vec<LoweredTypeId> = match self.workspace.type_table().get(resolved) {
            Some(LoweredType::Record { fields, .. }) => fields.values().copied().collect(),
            _ => {
                visiting.remove(&resolved);
                return Ok(false);
            }
        };
        for ft in field_tys {
            if self.is_native_asm_abi_type(ft, false, false)? {
                continue;
            }
            if !self.is_native_asm_record(ft, visiting)? {
                visiting.remove(&resolved);
                return Ok(false);
            }
        }
        visiting.remove(&resolved);
        Ok(true)
    }

    fn local_scalar_kind(
        &self,
        routine: &LoweredRoutine,
        local_id: LoweredLocalId,
    ) -> Result<ScalarOpKind, DirectIneligibleReason> {
        let ty = routine
            .locals
            .get(local_id)
            .and_then(|local| local.type_id)
            .ok_or_else(|| {
                DirectIneligibleReason::new(
                    "op-untyped-operand",
                    format!("operand local {:?} has no lowered type", local_id),
                )
            })?;
        let peeled = self.peel_wrappers(ty)?;
        match self.workspace.type_table().get(peeled) {
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(w))) => Ok(ScalarOpKind::Int(*w)),
            Some(LoweredType::Builtin(LoweredBuiltinType::Float(w))) => Ok(ScalarOpKind::Float(*w)),
            Some(LoweredType::Builtin(LoweredBuiltinType::Bool)) => Ok(ScalarOpKind::Bool),
            Some(LoweredType::Builtin(LoweredBuiltinType::Char(_))) => Ok(ScalarOpKind::Char),
            Some(LoweredType::Builtin(LoweredBuiltinType::Str)) => Ok(ScalarOpKind::Str),
            other => Err(DirectIneligibleReason::new(
                "op-aggregate-operand",
                format!("operator on non-scalar type {:?} is not supported", other),
            )),
        }
    }

    fn validate_foreign_call(
        &mut self,
        routine: &LoweredRoutine,
        instr: &LoweredInstr,
        fc: &LoweredForeignCall,
    ) -> Result<(), DirectIneligibleReason> {
        if self.arch != TargetArch::X86_64 && !self.links_import(&fc.alias) {
            return Err(DirectIneligibleReason::new(
                "instr-foreign-call",
                "foreign calls are supported only on x86_64",
            ));
        }
        if fc.symbol.is_empty() {
            return Err(DirectIneligibleReason::new(
                "instr-foreign-call-symbol",
                "foreign call target symbol is empty",
            ));
        }
        if self.linked_imports.contains(&fc.alias) {
            self.needs_runtime_archive = true;
            return Ok(());
        }
        if fc.error_type.is_some() {
            return Err(DirectIneligibleReason::new(
                "instr-foreign-call-error",
                format!(
                    "fallible foreign call '{}' requires adapter error marshaling",
                    fc.symbol
                ),
            ));
        }
        let cb = fc.callbacks.as_ref();
        if !cb.callback_args.is_empty()
            || cb.callback_context
            || cb.callback_keeper_context
            || cb.callback_keeper_record.is_some()
            || cb.callback_kept_by.is_some()
            || cb.callback_kept_by_return
            || cb.callback_table_kept
            || cb.releases_kept.is_some()
            || cb.written_arg.is_some()
            || cb.callback_context_setter.is_some()
            || !cb.string_list_args.is_empty()
        {
            return Err(DirectIneligibleReason::new(
                "instr-foreign-call-callbacks",
                format!(
                    "foreign call '{}' uses adapter callback or out-arg protocol",
                    fc.symbol
                ),
            ));
        }

        let arg_count = fc.args.len();
        for &pos in fc
            .buffer_args
            .iter()
            .chain(fc.string_args.iter())
            .chain(cb.raw_bytes_args.iter())
        {
            if pos >= arg_count {
                return Err(DirectIneligibleReason::new(
                    "instr-foreign-call-arg-index",
                    format!(
                        "foreign call '{}' marshaling index {pos} out of bounds for {arg_count} args",
                        fc.symbol
                    ),
                ));
            }
        }

        for (pos, &arg_id) in fc.args.iter().enumerate() {
            let is_str = fc.string_args.contains(&pos);
            let is_buf = fc.buffer_args.contains(&pos);
            let is_raw = cb.raw_bytes_args.contains(&pos);
            if u8::from(is_str) + u8::from(is_buf) + u8::from(is_raw) > 1 {
                return Err(DirectIneligibleReason::new(
                    "instr-foreign-call-arg-conflict",
                    format!(
                        "foreign call '{}' argument {pos} has conflicting marshaling kinds",
                        fc.symbol
                    ),
                ));
            }
            let arg_ty = routine
                .locals
                .get(arg_id)
                .and_then(|l| l.type_id)
                .ok_or_else(|| {
                    DirectIneligibleReason::new(
                        "instr-foreign-call-untyped-arg",
                        format!("foreign call '{}' argument {pos} has no type", fc.symbol),
                    )
                })?;
            let resolved = self.resolve_type_id(arg_ty)?;

            if is_str {
                let inner = match self.workspace.type_table().get(resolved) {
                    Some(LoweredType::Borrowed { inner, .. }) => self.resolve_type_id(*inner)?,
                    _ => resolved,
                };
                if !matches!(
                    self.workspace.type_table().get(inner),
                    Some(LoweredType::Builtin(LoweredBuiltinType::Str))
                ) {
                    return Err(DirectIneligibleReason::new(
                        "instr-foreign-call-string-arg",
                        format!(
                            "foreign call '{}' string argument {pos} is not a string",
                            fc.symbol
                        ),
                    ));
                }
                self.needs_runtime_archive = true;
            } else if is_buf || is_raw {
                let inner = match self.workspace.type_table().get(resolved) {
                    Some(LoweredType::Borrowed { inner, .. }) => self.resolve_type_id(*inner)?,
                    _ => resolved,
                };
                let elem_ty = match self.workspace.type_table().get(inner) {
                    Some(LoweredType::Vector { element_type }) => *element_type,
                    _ => {
                        return Err(DirectIneligibleReason::new(
                            "instr-foreign-call-buffer-arg",
                            format!(
                                "foreign call '{}' buffer argument {pos} is not a vector",
                                fc.symbol
                            ),
                        ));
                    }
                };
                if !self.is_c_ffi_buffer_elem_type(elem_ty)? {
                    return Err(DirectIneligibleReason::new(
                        "instr-foreign-call-buffer-elem",
                        format!(
                            "foreign call '{}' buffer argument {pos} has unsupported element type",
                            fc.symbol
                        ),
                    ));
                }
            } else {
                let ok = match self.workspace.type_table().get(resolved) {
                    Some(LoweredType::Borrowed { inner, .. }) => {
                        let inner_res = self.resolve_type_id(*inner)?;
                        match self.workspace.type_table().get(inner_res) {
                            Some(LoweredType::ForeignHandle { .. }) => true,
                            Some(LoweredType::ForeignRecord { .. }) => {
                                self.is_c_ffi_record_type(inner_res)?
                            }
                            _ => false,
                        }
                    }
                    Some(LoweredType::ForeignRecord { .. }) => {
                        self.is_c_ffi_record_type(resolved)?
                    }
                    _ => self.is_c_ffi_scalar_type(resolved)?,
                };
                if !ok {
                    return Err(DirectIneligibleReason::new(
                        "instr-foreign-call-arg-type",
                        format!(
                            "foreign call '{}' argument {pos} has unsupported C ABI type",
                            fc.symbol
                        ),
                    ));
                }
            }
        }

        if let Some(res_id) = instr.result {
            let res_ty = routine
                .locals
                .get(res_id)
                .and_then(|l| l.type_id)
                .ok_or_else(|| {
                    DirectIneligibleReason::new(
                        "instr-foreign-call-untyped-ret",
                        format!("foreign call '{}' result has no type", fc.symbol),
                    )
                })?;
            let resolved = self.resolve_type_id(res_ty)?;
            match self.workspace.type_table().get(resolved) {
                Some(LoweredType::Builtin(LoweredBuiltinType::Never)) => {}
                Some(LoweredType::ForeignHandle { .. }) => {
                    self.needs_runtime_archive = true;
                }
                Some(LoweredType::Optional { inner }) => {
                    let inner_res = self.resolve_type_id(*inner)?;
                    if !matches!(
                        self.workspace.type_table().get(inner_res),
                        Some(LoweredType::ForeignHandle { .. })
                    ) {
                        return Err(DirectIneligibleReason::new(
                            "instr-foreign-call-ret",
                            format!(
                                "foreign call '{}' optional return must wrap a foreign handle",
                                fc.symbol
                            ),
                        ));
                    }
                }
                Some(LoweredType::Builtin(LoweredBuiltinType::Str)) => {
                    self.needs_runtime_archive = true;
                }
                Some(LoweredType::ForeignRecord { .. }) => {
                    if !self.is_c_ffi_record_type(resolved)? {
                        return Err(DirectIneligibleReason::new(
                            "instr-foreign-call-ret",
                            format!(
                                "foreign call '{}' returned foreign record has unsupported field type",
                                fc.symbol
                            ),
                        ));
                    }
                }
                _ => {
                    if !self.is_c_ffi_scalar_type(resolved)? {
                        return Err(DirectIneligibleReason::new(
                            "instr-foreign-call-ret",
                            format!(
                                "foreign call '{}' has unsupported C ABI return type",
                                fc.symbol
                            ),
                        ));
                    }
                }
            }
        }

        Ok(())
    }

    fn is_c_ffi_scalar_type(&self, type_id: LoweredTypeId) -> Result<bool, DirectIneligibleReason> {
        let resolved = self.resolve_type_id(type_id)?;
        Ok(match self.workspace.type_table().get(resolved) {
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(w))) => {
                !matches!(w, IntWidth::I128 | IntWidth::U128)
            }
            Some(LoweredType::Builtin(
                LoweredBuiltinType::Float(_)
                | LoweredBuiltinType::Bool
                | LoweredBuiltinType::Char(_),
            )) => true,
            Some(LoweredType::Pointer { raw: true, .. })
            | Some(LoweredType::ForeignHandle { .. }) => true,
            _ => false,
        })
    }

    fn is_c_ffi_buffer_elem_type(
        &self,
        type_id: LoweredTypeId,
    ) -> Result<bool, DirectIneligibleReason> {
        let resolved = self.resolve_type_id(type_id)?;
        match self.workspace.type_table().get(resolved) {
            Some(LoweredType::ForeignRecord { .. }) => self.is_c_ffi_record_type(resolved),
            _ => self.is_c_ffi_scalar_type(resolved),
        }
    }

    fn is_c_ffi_record_type(&self, type_id: LoweredTypeId) -> Result<bool, DirectIneligibleReason> {
        let mut active = HashSet::default();
        self.is_c_ffi_record_type_inner(type_id, &mut active)
    }

    fn is_c_ffi_record_type_inner(
        &self,
        type_id: LoweredTypeId,
        active: &mut HashSet<LoweredTypeId>,
    ) -> Result<bool, DirectIneligibleReason> {
        let resolved = self.resolve_type_id(type_id)?;
        if !active.insert(resolved) {
            return Ok(false);
        }
        let ok = match self.workspace.type_table().get(resolved) {
            Some(LoweredType::ForeignRecord { fields, .. }) => {
                let mut all_ok = true;
                for (_, fty) in fields {
                    if !self.is_c_ffi_field_type_inner(*fty, active)? {
                        all_ok = false;
                        break;
                    }
                }
                all_ok
            }
            _ => false,
        };
        active.remove(&resolved);
        Ok(ok)
    }

    fn is_c_ffi_field_type_inner(
        &self,
        type_id: LoweredTypeId,
        active: &mut HashSet<LoweredTypeId>,
    ) -> Result<bool, DirectIneligibleReason> {
        let resolved = self.resolve_type_id(type_id)?;
        match self.workspace.type_table().get(resolved) {
            Some(LoweredType::ForeignRecord { .. }) => {
                self.is_c_ffi_record_type_inner(resolved, active)
            }
            Some(LoweredType::Array {
                element_type,
                size: Some(_),
            }) => self.is_c_ffi_field_type_inner(*element_type, active),
            _ => self.is_c_ffi_scalar_type(resolved),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::check_direct_eligibility;
    use crate::testing::{lowered_workspace_from_entry_path, package_identity};
    use crate::{
        BackendBuildProfile, BackendConfig, BackendSanitizer, BackendSession, ResolvedTarget,
    };
    use fol_intrinsics::intrinsic_by_canonical_name;
    use fol_lower::{
        ContainerMutateOp, FinalizeEachForm, LoweredAsmArm, LoweredAsmSpec, LoweredBlock,
        LoweredBlockId, LoweredBuiltinType, LoweredEntryCandidate, LoweredGlobal, LoweredGlobalId,
        LoweredGlobalInit, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocal,
        LoweredLocalId, LoweredOperand, LoweredPackage, LoweredPackageId, LoweredRecoverableAbi,
        LoweredRoutine, LoweredRoutineId, LoweredRoutineType, LoweredSourceMap, LoweredTerminator,
        LoweredType, LoweredTypeTable, LoweredWorkspace,
    };
    use fol_resolver::{PackageSourceKind, SourceUnitId, SymbolId};
    use fol_types::IntWidth;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;

    fn debug_direct_config() -> BackendConfig {
        BackendConfig {
            build_profile: BackendBuildProfile::Debug,
            ..BackendConfig::default()
        }
    }

    fn session_from_fol(name: &str, source: &str) -> BackendSession {
        let fixture = fol_testkit::TempFixture::new(name);
        fs::create_dir_all(fixture.path()).unwrap();
        let file = fixture.path().join("main.fol");
        fs::write(&file, source).unwrap();
        let ws = lowered_workspace_from_entry_path(&file);
        BackendSession::new(ws)
    }

    fn synthetic_single_routine_workspace(
        configure: impl FnOnce(&mut LoweredTypeTable, &mut LoweredPackage, &mut LoweredRoutine),
    ) -> LoweredWorkspace {
        let entry_id = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let mut table = LoweredTypeTable::new();
        let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
        let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
        let main_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: Vec::new(),
            return_type: Some(t_i64),
            error_type: None,
        }));

        let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
        let mut main = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        main.signature = Some(main_sig);
        let _ = main.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: Vec::new(),
            terminator: Some(LoweredTerminator::Return { value: None }),
        });

        configure(&mut table, &mut pkg, &mut main);

        pkg.routines.push(LoweredRoutineId(0));
        pkg.routine_decls.insert(LoweredRoutineId(0), main);

        let mut packages = BTreeMap::new();
        packages.insert(entry_id.clone(), pkg);

        LoweredWorkspace::new(
            entry_id.clone(),
            packages,
            vec![LoweredEntryCandidate {
                package_identity: entry_id,
                routine_id: LoweredRoutineId(0),
                name: "main".to_string(),
            }],
            table,
            LoweredSourceMap::new(),
            LoweredRecoverableAbi::v1(t_bool),
        )
    }

    #[test]
    fn config_preconditions_name_what_they_refuse() {
        let session =
            session_from_fol("elig_precond", "fun[] main(): int = {\n    return 0;\n};\n");

        let mut san_cfg = debug_direct_config();
        san_cfg.sanitizers = vec![BackendSanitizer::Address];
        check_direct_eligibility(&session, &san_cfg)
            .expect("sanitizers change only the final link");

        let mut cross_cfg = debug_direct_config();
        cross_cfg.machine_target = ResolvedTarget::resolve("aarch64-unknown-linux-gnu").unwrap();
        check_direct_eligibility(&session, &cross_cfg)
            .expect("programs build for another processor");

        let mut darwin_cfg = debug_direct_config();
        darwin_cfg.machine_target = ResolvedTarget::resolve("aarch64-apple-darwin").unwrap();
        assert_eq!(
            check_direct_eligibility(&session, &darwin_cfg)
                .unwrap_err()
                .code,
            "target-format"
        );

        let aarch64_target = ResolvedTarget::resolve("aarch64-unknown-linux-gnu").unwrap();
        let make_arm_product_cfg = |kind: fol_build::plan::ResolvedArtifactKind| {
            let mut cfg = debug_direct_config();
            cfg.machine_target = aarch64_target.clone();
            cfg.artifact_plan = Some(fol_build::plan::ResolvedArtifactPlan {
                name: "arm_lib".to_string(),
                kind,
                provenance: Default::default(),
                root_source: "src/lib.fol".to_string(),
                inputs: Vec::new(),
                fol_model: Default::default(),
                target: aarch64_target.clone(),
                optimize: fol_build::BuildOptimizeMode::Debug,
                board: None,
                abi: Default::default(),
                link_plan: Default::default(),
                native_attachments: Default::default(),
                outputs: Vec::new(),
                installs: Vec::new(),
            });
            cfg
        };
        assert!(check_direct_eligibility(
            &session,
            &make_arm_product_cfg(fol_build::plan::ResolvedArtifactKind::Object),
        )
        .is_ok());
        assert!(check_direct_eligibility(
            &session,
            &make_arm_product_cfg(fol_build::plan::ResolvedArtifactKind::StaticLibrary),
        )
        .is_ok());
    }

    #[test]
    fn pure_fol_program_is_eligible_without_runtime_archive() {
        let session = session_from_fol(
            "elig_pure",
            "fun[] helper(): int = {\n    return 42;\n};\nfun[] main(): int = {\n    return helper();\n};\n",
        );
        let plan = check_direct_eligibility(&session, &debug_direct_config())
            .expect("pure arithmetic-free program should be eligible");
        assert_eq!(plan.reachable_routines.len(), 2);
        assert!(!plan.needs_runtime_archive);
    }

    #[test]
    fn scalar_and_aggregate_echo_are_eligible() {
        let scalar_session = session_from_fol(
            "elig_echo_scalar",
            "pro[] main(): non = {\n    .echo(42);\n    .echo(\"hi\");\n    return;\n};\n",
        );
        let plan = check_direct_eligibility(&scalar_session, &debug_direct_config())
            .expect("scalar echo should be eligible");
        assert!(plan.needs_runtime_archive);

        let agg_session = session_from_fol(
            "elig_echo_agg",
            "typ Point: rec = {\n    x: int;\n    y: int;\n};\npro[] main(): non = {\n    var p: Point = { x = 1, y = 2 };\n    .echo(p);\n    return;\n};\n",
        );
        let agg_plan = check_direct_eligibility(&agg_session, &debug_direct_config())
            .expect("aggregate echo should be eligible");
        assert!(agg_plan.needs_runtime_archive);
    }

    #[test]
    fn unsupported_types_and_instructions_are_rejected() {
        // 128-bit integer is eligible
        let ws_i128 = synthetic_single_routine_workspace(|table, _, main| {
            let t_i128 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I128));
            let _ = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_i128),
                name: Some("big".to_string()),
            });
        });
        assert!(
            check_direct_eligibility(&BackendSession::new(ws_i128), &debug_direct_config()).is_ok()
        );

        // Channel type is accepted and requires runtime archive
        let ws_chan = synthetic_single_routine_workspace(|table, _, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_ch = table.intern(LoweredType::Channel {
                element_type: t_i64,
            });
            let _ = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_ch),
                name: Some("ch".to_string()),
            });
        });
        let chan_plan =
            check_direct_eligibility(&BackendSession::new(ws_chan), &debug_direct_config())
                .unwrap();
        assert!(chan_plan.needs_runtime_archive);

        // Sync pointer is accepted and requires runtime archive
        let ws_sync_ptr = synthetic_single_routine_workspace(|table, _, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_arc = table.intern(LoweredType::Pointer {
                target: t_i64,
                shared: true,
                weak: false,
                sync: true,
                raw: false,
                mutable: false,
            });
            let _ = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_arc),
                name: None,
            });
        });
        let sync_plan =
            check_direct_eligibility(&BackendSession::new(ws_sync_ptr), &debug_direct_config())
                .unwrap();
        assert!(sync_plan.needs_runtime_archive);

        // Mutex params are accepted and require runtime archive
        let ws_mutex = synthetic_single_routine_workspace(|_, _, main| {
            main.mutex_params = BTreeSet::from([LoweredLocalId(0)]);
        });
        let mutex_plan =
            check_direct_eligibility(&BackendSession::new(ws_mutex), &debug_direct_config())
                .unwrap();
        assert!(mutex_plan.needs_runtime_archive);

        // Unsupported RuntimeHook (e.g. device-only board_uart_try_read)
        let ws_hook = synthetic_single_routine_workspace(|_, _, main| {
            let hook = intrinsic_by_canonical_name("board_uart_try_read")
                .unwrap()
                .id;
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::RuntimeHook {
                    intrinsic: hook,
                    args: Vec::new(),
                    error_type: None,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert_eq!(
            check_direct_eligibility(&BackendSession::new(ws_hook), &debug_direct_config())
                .unwrap_err()
                .code,
            "runtime-hook-unsupported"
        );

        // VecSort takes every element type
        let ws_sort_i32 = synthetic_single_routine_workspace(|table, _, main| {
            let t_i32 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I32));
            let t_vec_i32 = table.intern(LoweredType::Vector {
                element_type: t_i32,
            });
            let l_vec = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_vec_i32),
                name: Some("v".to_string()),
            });
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::ContainerMutate {
                    base: l_vec,
                    path: Vec::new(),
                    op: ContainerMutateOp::VecSort,
                    args: Vec::new(),
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert!(check_direct_eligibility(
            &BackendSession::new(ws_sort_i32),
            &debug_direct_config()
        )
        .is_ok());

        let ws_sort_i64 = synthetic_single_routine_workspace(|table, _, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_vec_i64 = table.intern(LoweredType::Vector {
                element_type: t_i64,
            });
            let l_vec = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_vec_i64),
                name: Some("v".to_string()),
            });
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::ContainerMutate {
                    base: l_vec,
                    path: Vec::new(),
                    op: ContainerMutateOp::VecSort,
                    args: Vec::new(),
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert!(check_direct_eligibility(
            &BackendSession::new(ws_sort_i64),
            &debug_direct_config()
        )
        .is_ok());

        // FinalizeEach with Set form is eligible and requires runtime archive
        let ws_fin_set = synthetic_single_routine_workspace(|_, _, main| {
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::FinalizeEach {
                    container: LoweredLocalId(0),
                    start: None,
                    callee: LoweredRoutineId(0),
                    secondary_callee: None,
                    form: FinalizeEachForm::Set,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        let fin_plan =
            check_direct_eligibility(&BackendSession::new(ws_fin_set), &debug_direct_config())
                .expect("FinalizeEach with Set form should be eligible");
        assert!(fin_plan.needs_runtime_archive);
    }

    #[test]
    fn asm_spec_accepts_feature_dispatch_with_fallback_and_rejects_unknown_feature() {
        let ws_baseline = synthetic_single_routine_workspace(|_, _, main| {
            main.asm_spec = Some(LoweredAsmSpec {
                link_symbol: "fol_asm_add".to_string(),
                abi: None,
                allow_unsaved: false,
                inline_hint: false,
                param_names: Vec::new(),
                arms: vec![LoweredAsmArm {
                    arch: "x86_64".to_string(),
                    features: Vec::new(),
                    body: "mov rax, 1\nret".to_string(),
                    body_line: 1,
                    body_col: 1,
                }],
                layout_consts: BTreeMap::new(),
                has_fallback: false,
                external_file: None,
            });
        });
        assert!(check_direct_eligibility(
            &BackendSession::new(ws_baseline),
            &debug_direct_config()
        )
        .is_ok());

        let ws_avx2 = synthetic_single_routine_workspace(|_, _, main| {
            main.asm_spec = Some(LoweredAsmSpec {
                link_symbol: "fol_asm_simd".to_string(),
                abi: None,
                allow_unsaved: false,
                inline_hint: false,
                param_names: Vec::new(),
                arms: vec![LoweredAsmArm {
                    arch: "x86_64".to_string(),
                    features: vec!["avx2".to_string()],
                    body: "ret".to_string(),
                    body_line: 1,
                    body_col: 1,
                }],
                layout_consts: BTreeMap::new(),
                has_fallback: true,
                external_file: None,
            });
        });
        assert!(
            check_direct_eligibility(&BackendSession::new(ws_avx2), &debug_direct_config()).is_ok()
        );

        let ws_no_fallback = synthetic_single_routine_workspace(|_, _, main| {
            main.asm_spec = Some(LoweredAsmSpec {
                link_symbol: "fol_asm_simd_only".to_string(),
                abi: None,
                allow_unsaved: false,
                inline_hint: false,
                param_names: Vec::new(),
                arms: vec![LoweredAsmArm {
                    arch: "x86_64".to_string(),
                    features: vec!["avx2".to_string()],
                    body: "ret".to_string(),
                    body_line: 1,
                    body_col: 1,
                }],
                layout_consts: BTreeMap::new(),
                has_fallback: false,
                external_file: None,
            });
        });
        assert_eq!(
            check_direct_eligibility(&BackendSession::new(ws_no_fallback), &debug_direct_config())
                .unwrap_err()
                .code,
            "asm-missing-x86_64"
        );

        let ws_unknown_feat = synthetic_single_routine_workspace(|_, _, main| {
            main.asm_spec = Some(LoweredAsmSpec {
                link_symbol: "fol_asm_bad_feat".to_string(),
                abi: None,
                allow_unsaved: false,
                inline_hint: false,
                param_names: Vec::new(),
                arms: vec![LoweredAsmArm {
                    arch: "x86_64".to_string(),
                    features: vec!["avx999".to_string()],
                    body: "ret".to_string(),
                    body_line: 1,
                    body_col: 1,
                }],
                layout_consts: BTreeMap::new(),
                has_fallback: true,
                external_file: None,
            });
        });
        assert_eq!(
            check_direct_eligibility(
                &BackendSession::new(ws_unknown_feat),
                &debug_direct_config()
            )
            .unwrap_err()
            .code,
            "asm-unknown-feature"
        );
    }

    #[test]
    fn transitive_global_reachability_and_relation_init_rejection() {
        let ws_globals = synthetic_single_routine_workspace(|table, pkg, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let g0 = LoweredGlobalId(0);
            let g1 = LoweredGlobalId(1);
            pkg.globals.extend([g0, g1]);
            pkg.global_decls.insert(
                g0,
                LoweredGlobal {
                    id: g0,
                    symbol_id: SymbolId(100),
                    source_unit_id: SourceUnitId(0),
                    name: "A".to_string(),
                    type_id: t_i64,
                    mutable: false,
                    initializer: Some(LoweredGlobalInit::GlobalRef {
                        package: pkg.identity.clone(),
                        symbol: SymbolId(101),
                    }),
                },
            );
            pkg.global_decls.insert(
                g1,
                LoweredGlobal {
                    id: g1,
                    symbol_id: SymbolId(101),
                    source_unit_id: SourceUnitId(0),
                    name: "B".to_string(),
                    type_id: t_i64,
                    mutable: false,
                    initializer: Some(LoweredGlobalInit::Operand(LoweredOperand::Int(7))),
                },
            );
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::LoadGlobal { global: g0 },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        let plan =
            check_direct_eligibility(&BackendSession::new(ws_globals), &debug_direct_config())
                .expect("chained scalar globals should be eligible");
        assert!(plan.reachable_globals.contains(&LoweredGlobalId(0)));
        assert!(plan.reachable_globals.contains(&LoweredGlobalId(1)));

        let ws_rel_global_ok = synthetic_single_routine_workspace(|table, pkg, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_rel = table.intern(LoweredType::Relation {
                columns: vec![t_i64],
            });
            let g0 = LoweredGlobalId(0);
            pkg.globals.push(g0);
            pkg.global_decls.insert(
                g0,
                LoweredGlobal {
                    id: g0,
                    symbol_id: SymbolId(100),
                    source_unit_id: SourceUnitId(0),
                    name: "R".to_string(),
                    type_id: t_rel,
                    mutable: false,
                    initializer: Some(LoweredGlobalInit::Relation {
                        tuples: vec![vec![LoweredOperand::Int(1)]],
                    }),
                },
            );
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::LoadGlobal { global: g0 },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        let rel_plan = check_direct_eligibility(
            &BackendSession::new(ws_rel_global_ok),
            &debug_direct_config(),
        )
        .expect("relation global initializer should be eligible");
        assert!(rel_plan.needs_runtime_archive);
        assert!(rel_plan.reachable_globals.contains(&LoweredGlobalId(0)));

        let ws_rel_global_mismatch = synthetic_single_routine_workspace(|table, pkg, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let g0 = LoweredGlobalId(0);
            pkg.globals.push(g0);
            pkg.global_decls.insert(
                g0,
                LoweredGlobal {
                    id: g0,
                    symbol_id: SymbolId(100),
                    source_unit_id: SourceUnitId(0),
                    name: "R".to_string(),
                    type_id: t_i64,
                    mutable: false,
                    initializer: Some(LoweredGlobalInit::Relation { tuples: Vec::new() }),
                },
            );
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::LoadGlobal { global: g0 },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert_eq!(
            check_direct_eligibility(
                &BackendSession::new(ws_rel_global_mismatch),
                &debug_direct_config()
            )
            .unwrap_err()
            .code,
            "global-init-relation"
        );
    }

    #[test]
    fn parameterized_entry_routine_accepts_scalars_and_rejects_aggregates() {
        let ws = crate::testing::sample_lowered_workspace();
        let session = BackendSession::new(ws);
        let plan = check_direct_eligibility(&session, &debug_direct_config())
            .expect("entry routine with scalar bool param should be eligible");
        assert!(plan.needs_runtime_archive);

        let ws_agg_param = synthetic_single_routine_workspace(|table, _, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_rec = table.intern(LoweredType::Record {
                fields: BTreeMap::from([("x".to_string(), t_i64)]),
                finalized: false,
                nominal: Some("app::Arg".to_string()),
            });
            let sig = table.intern(LoweredType::Routine(LoweredRoutineType {
                params: vec![t_rec],
                return_type: Some(t_i64),
                error_type: None,
            }));
            main.signature = Some(sig);
            let p0 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_rec),
                name: Some("arg".to_string()),
            });
            main.params.push(p0);
        });
        let err =
            check_direct_eligibility(&BackendSession::new(ws_agg_param), &debug_direct_config())
                .expect_err("entry routine with aggregate param should be rejected");
        assert_eq!(err.code, "entry-param-type");
    }

    #[test]
    fn unreachable_unsupported_routine_does_not_disqualify_workspace() {
        let ws = synthetic_single_routine_workspace(|table, pkg, _| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_ch = table.intern(LoweredType::Channel {
                element_type: t_i64,
            });
            let dead_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
                params: vec![t_ch],
                return_type: None,
                error_type: None,
            }));
            let mut dead =
                LoweredRoutine::new(LoweredRoutineId(1), "dead_helper", LoweredBlockId(0));
            dead.signature = Some(dead_sig);
            pkg.routines.push(LoweredRoutineId(1));
            pkg.routine_decls.insert(LoweredRoutineId(1), dead);
        });
        let plan = check_direct_eligibility(&BackendSession::new(ws), &debug_direct_config())
            .expect("unreachable routine should not affect eligibility");
        assert_eq!(plan.reachable_routines.len(), 1);
        assert!(plan.reachable_routines.contains(&LoweredRoutineId(0)));
    }

    #[test]
    fn supported_runtime_hooks_match_catalog_names_modes_and_arities() {
        use fol_intrinsics::{
            intrinsics_for_lowering_mode, IntrinsicArity, IntrinsicCategory, IntrinsicLoweringMode,
        };
        let mut seen = fol_types::tables::HashSet::default();
        for &name in super::SUPPORTED_RUNTIME_HOOKS {
            assert!(
                seen.insert(name),
                "duplicate hook '{name}' in SUPPORTED_RUNTIME_HOOKS"
            );
            let entry = intrinsic_by_canonical_name(name)
                .unwrap_or_else(|| panic!("allowlisted hook '{name}' not found in catalog"));
            assert_eq!(
                entry.lowering_mode,
                IntrinsicLoweringMode::RuntimeHook,
                "hook '{name}' has unexpected lowering mode"
            );
            if let Some(spec) = super::hosted_hook_spec(name) {
                assert_eq!(
                    entry.arity,
                    IntrinsicArity::Exactly(spec.params.len() as u8),
                    "hosted hook '{name}' spec arity mismatch with catalog"
                );
            }
        }
        for entry in intrinsics_for_lowering_mode(IntrinsicLoweringMode::RuntimeHook) {
            if entry.category != IntrinsicCategory::Device {
                assert!(
                    seen.contains(entry.name),
                    "hosted catalog hook '{}' missing from SUPPORTED_RUNTIME_HOOKS",
                    entry.name
                );
            }
        }
        assert_eq!(super::SUPPORTED_RUNTIME_HOOKS.len(), 363);
        assert_eq!(
            intrinsic_by_canonical_name("float_to_str").unwrap().arity,
            IntrinsicArity::Exactly(2)
        );
        assert_eq!(
            intrinsic_by_canonical_name("flt_to_str_exact")
                .unwrap()
                .arity,
            IntrinsicArity::Exactly(1)
        );
    }

    #[test]
    fn hosted_hook_type_validation_checks_params_and_return_types() {
        // Valid child_spawn_ex call: (str, vec[str], str, vec[str], vec[int], int) -> int
        let ws_ok = synthetic_single_routine_workspace(|table, _, main| {
            let t_int = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::DEFAULT));
            let t_str = table.intern_builtin(LoweredBuiltinType::Str);
            let t_vstr = table.intern(LoweredType::Vector {
                element_type: t_str,
            });
            let t_vint = table.intern(LoweredType::Vector {
                element_type: t_int,
            });
            let l0 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_str),
                name: None,
            });
            let l1 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(1),
                type_id: Some(t_vstr),
                name: None,
            });
            let l2 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(2),
                type_id: Some(t_str),
                name: None,
            });
            let l3 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(3),
                type_id: Some(t_vstr),
                name: None,
            });
            let l4 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(4),
                type_id: Some(t_vint),
                name: None,
            });
            let l5 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(5),
                type_id: Some(t_int),
                name: None,
            });
            let l6 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(6),
                type_id: Some(t_int),
                name: None,
            });
            let hook = intrinsic_by_canonical_name("child_spawn_ex").unwrap().id;
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l6),
                kind: LoweredInstrKind::RuntimeHook {
                    intrinsic: hook,
                    args: vec![l0, l1, l2, l3, l4, l5],
                    error_type: None,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        let plan =
            check_direct_eligibility(&BackendSession::new(ws_ok), &debug_direct_config()).unwrap();
        assert!(plan.needs_runtime_archive);

        // Wrong argument type rejected
        let ws_bad_arg = synthetic_single_routine_workspace(|table, _, main| {
            let t_int = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::DEFAULT));
            let l0 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_int),
                name: None,
            });
            let hook = intrinsic_by_canonical_name("tcp_listen").unwrap().id;
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::RuntimeHook {
                    intrinsic: hook,
                    args: vec![l0],
                    error_type: None,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert_eq!(
            check_direct_eligibility(&BackendSession::new(ws_bad_arg), &debug_direct_config())
                .unwrap_err()
                .code,
            "runtime-hook-arg-type"
        );

        // Wrong result type rejected
        let ws_bad_res = synthetic_single_routine_workspace(|table, _, main| {
            let t_int = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::DEFAULT));
            let l0 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_int),
                name: None,
            });
            let hook = intrinsic_by_canonical_name("env_vars").unwrap().id;
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l0),
                kind: LoweredInstrKind::RuntimeHook {
                    intrinsic: hook,
                    args: Vec::new(),
                    error_type: None,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert_eq!(
            check_direct_eligibility(&BackendSession::new(ws_bad_res), &debug_direct_config())
                .unwrap_err()
                .code,
            "runtime-hook-result-type"
        );
    }

    #[test]
    fn float_mod_requires_runtime_archive() {
        let ws = synthetic_single_routine_workspace(|table, _, main| {
            let t_f64 = table.intern_builtin(LoweredBuiltinType::Float(fol_types::FloatWidth::F64));
            let l0 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_f64),
                name: Some("a".to_string()),
            });
            let l1 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(1),
                type_id: Some(t_f64),
                name: Some("b".to_string()),
            });
            let l2 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(2),
                type_id: Some(t_f64),
                name: Some("r".to_string()),
            });
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l2),
                kind: LoweredInstrKind::BinaryOp {
                    op: fol_lower::LoweredBinaryOp::Mod,
                    left: l0,
                    right: l1,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        let plan = check_direct_eligibility(&BackendSession::new(ws), &debug_direct_config())
            .expect("float mod should be eligible");
        assert!(plan.needs_runtime_archive);
    }

    #[test]
    fn aggregate_equality_is_eligible_in_binop_and_intrinsic() {
        let ws_binop = synthetic_single_routine_workspace(|table, _, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_rec = table.intern(LoweredType::Record {
                fields: BTreeMap::from([("x".to_string(), t_i64)]),
                finalized: false,
                nominal: Some("app::Box".to_string()),
            });
            let l0 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_rec),
                name: None,
            });
            let l1 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(1),
                type_id: Some(t_rec),
                name: None,
            });
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::BinaryOp {
                    op: fol_lower::LoweredBinaryOp::Eq,
                    left: l0,
                    right: l1,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert!(
            check_direct_eligibility(&BackendSession::new(ws_binop), &debug_direct_config())
                .is_ok()
        );

        let ws_intrinsic = synthetic_single_routine_workspace(|table, _, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_rec = table.intern(LoweredType::Record {
                fields: BTreeMap::from([("x".to_string(), t_i64)]),
                finalized: false,
                nominal: Some("app::Box".to_string()),
            });
            let l0 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_rec),
                name: None,
            });
            let l1 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(1),
                type_id: Some(t_rec),
                name: None,
            });
            let eq_id = intrinsic_by_canonical_name("eq").unwrap().id;
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::IntrinsicCall {
                    intrinsic: eq_id,
                    args: vec![l0, l1],
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert!(check_direct_eligibility(
            &BackendSession::new(ws_intrinsic),
            &debug_direct_config()
        )
        .is_ok());
    }

    #[test]
    fn global_ref_cycle_and_invalid_global_storage_are_rejected() {
        let ws_cycle = synthetic_single_routine_workspace(|table, pkg, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let g0 = LoweredGlobalId(0);
            let g1 = LoweredGlobalId(1);
            pkg.globals.extend([g0, g1]);
            pkg.global_decls.insert(
                g0,
                LoweredGlobal {
                    id: g0,
                    symbol_id: SymbolId(100),
                    source_unit_id: SourceUnitId(0),
                    name: "A".to_string(),
                    type_id: t_i64,
                    mutable: false,
                    initializer: Some(LoweredGlobalInit::GlobalRef {
                        package: pkg.identity.clone(),
                        symbol: SymbolId(101),
                    }),
                },
            );
            pkg.global_decls.insert(
                g1,
                LoweredGlobal {
                    id: g1,
                    symbol_id: SymbolId(101),
                    source_unit_id: SourceUnitId(0),
                    name: "B".to_string(),
                    type_id: t_i64,
                    mutable: false,
                    initializer: Some(LoweredGlobalInit::GlobalRef {
                        package: pkg.identity.clone(),
                        symbol: SymbolId(100),
                    }),
                },
            );
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::LoadGlobal { global: g0 },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert_eq!(
            check_direct_eligibility(&BackendSession::new(ws_cycle), &debug_direct_config())
                .unwrap_err()
                .code,
            "global-init-cycle"
        );

        let with_global_type = |build: fn(fol_lower::LoweredTypeId) -> LoweredType| {
            synthetic_single_routine_workspace(|table, pkg, main| {
                let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
                let t_global = table.intern(build(t_i64));
                let g0 = LoweredGlobalId(0);
                pkg.globals.push(g0);
                pkg.global_decls.insert(
                    g0,
                    LoweredGlobal {
                        id: g0,
                        symbol_id: SymbolId(100),
                        source_unit_id: SourceUnitId(0),
                        name: "V".to_string(),
                        type_id: t_global,
                        mutable: false,
                        initializer: None,
                    },
                );
                let instr_id = main.instructions.push(LoweredInstr {
                    id: LoweredInstrId(0),
                    result: None,
                    kind: LoweredInstrKind::LoadGlobal { global: g0 },
                });
                main.blocks
                    .get_mut(LoweredBlockId(0))
                    .unwrap()
                    .instructions
                    .push(instr_id);
            })
        };
        let vector = with_global_type(|element_type| LoweredType::Vector { element_type });
        assert!(
            check_direct_eligibility(&BackendSession::new(vector), &debug_direct_config()).is_ok()
        );
        let channel = with_global_type(|element_type| LoweredType::Channel { element_type });
        assert_eq!(
            check_direct_eligibility(&BackendSession::new(channel), &debug_direct_config())
                .unwrap_err()
                .code,
            "global-storage-type"
        );
    }

    #[test]
    fn entry_discriminant_conflict_is_rejected() {
        let ws = synthetic_single_routine_workspace(|table, pkg, _| {
            let ent_ty = table.intern(LoweredType::Entry {
                variants: BTreeMap::from([("A".to_string(), None), ("B".to_string(), None)]),
                finalized: false,
                nominal: None,
            });
            pkg.type_decls.insert(
                SymbolId(1),
                fol_lower::LoweredTypeDecl {
                    symbol_id: SymbolId(1),
                    source_unit_id: SourceUnitId(0),
                    name: "First".to_string(),
                    runtime_type: ent_ty,
                    kind: fol_lower::LoweredTypeDeclKind::Entry {
                        variants: vec![
                            fol_lower::LoweredVariantLayout {
                                name: "A".to_string(),
                                payload_type: None,
                                discriminant: 1,
                                explicit: true,
                            },
                            fol_lower::LoweredVariantLayout {
                                name: "B".to_string(),
                                payload_type: None,
                                discriminant: 2,
                                explicit: true,
                            },
                        ],
                    },
                },
            );
            pkg.type_decls.insert(
                SymbolId(2),
                fol_lower::LoweredTypeDecl {
                    symbol_id: SymbolId(2),
                    source_unit_id: SourceUnitId(0),
                    name: "Second".to_string(),
                    runtime_type: ent_ty,
                    kind: fol_lower::LoweredTypeDeclKind::Entry {
                        variants: vec![
                            fol_lower::LoweredVariantLayout {
                                name: "A".to_string(),
                                payload_type: None,
                                discriminant: 10,
                                explicit: true,
                            },
                            fol_lower::LoweredVariantLayout {
                                name: "B".to_string(),
                                payload_type: None,
                                discriminant: 20,
                                explicit: true,
                            },
                        ],
                    },
                },
            );
        });
        assert_eq!(
            check_direct_eligibility(&BackendSession::new(ws), &debug_direct_config())
                .unwrap_err()
                .code,
            "entry-discriminant-conflict"
        );
    }

    #[test]
    fn write_err_rejects_non_str_while_write_accepts_f32() {
        let ws_bad_write_err = synthetic_single_routine_workspace(|table, _, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let l0 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_i64),
                name: None,
            });
            let hook = intrinsic_by_canonical_name("write_err").unwrap().id;
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::RuntimeHook {
                    intrinsic: hook,
                    args: vec![l0],
                    error_type: None,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert_eq!(
            check_direct_eligibility(
                &BackendSession::new(ws_bad_write_err),
                &debug_direct_config()
            )
            .unwrap_err()
            .code,
            "write-err-non-str"
        );

        let ws_write_f32 = synthetic_single_routine_workspace(|table, _, main| {
            let t_f32 = table.intern_builtin(LoweredBuiltinType::Float(fol_types::FloatWidth::F32));
            let l0 = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_f32),
                name: None,
            });
            let hook = intrinsic_by_canonical_name("write").unwrap().id;
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::RuntimeHook {
                    intrinsic: hook,
                    args: vec![l0],
                    error_type: None,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        let plan =
            check_direct_eligibility(&BackendSession::new(ws_write_f32), &debug_direct_config())
                .expect("write on f32 should be eligible");
        assert!(plan.needs_runtime_archive);
    }

    #[test]
    fn native_link_plan_and_asm_abi_constraints_are_enforced() {
        let session = session_from_fol(
            "elig_native_plan",
            "fun[] main(): int = {\n    return 0;\n};\n",
        );
        let mut cfg = debug_direct_config();
        let mut link_plan =
            fol_build::link_plan::NativeLinkPlan::new("app", ResolvedTarget::host().unwrap());
        link_plan.push(fol_build::link_plan::NativeLinkAtom::system_library(
            "z",
            fol_build::native::NativeLinkMode::Dynamic,
        ));
        cfg.native_link_plan = Some(link_plan);
        assert!(check_direct_eligibility(&session, &cfg).is_ok());

        let ws_asm_ext = synthetic_single_routine_workspace(|_, _, main| {
            main.asm_spec = Some(LoweredAsmSpec {
                link_symbol: "ext_fn".to_string(),
                abi: None,
                allow_unsaved: false,
                inline_hint: false,
                param_names: Vec::new(),
                arms: Vec::new(),
                layout_consts: BTreeMap::new(),
                has_fallback: false,
                external_file: Some("helper.asm".to_string()),
            });
        });
        assert!(
            check_direct_eligibility(&BackendSession::new(ws_asm_ext), &debug_direct_config())
                .is_ok()
        );

        let ws_asm_bor_vec = synthetic_single_routine_workspace(|table, pkg, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_vec = table.intern(LoweredType::Vector {
                element_type: t_i64,
            });
            let t_bor_vec = table.intern(LoweredType::Borrowed {
                inner: t_vec,
                mutable: false,
            });
            let helper_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
                params: vec![t_bor_vec],
                return_type: Some(t_i64),
                error_type: None,
            }));
            let mut helper = LoweredRoutine::new(LoweredRoutineId(1), "asm_sum", LoweredBlockId(0));
            helper.signature = Some(helper_sig);
            helper.asm_spec = Some(LoweredAsmSpec {
                link_symbol: "asm_sum".to_string(),
                abi: None,
                allow_unsaved: false,
                inline_hint: false,
                param_names: vec!["xs".to_string()],
                arms: vec![LoweredAsmArm {
                    arch: "x86_64".to_string(),
                    features: Vec::new(),
                    body: "xor rax, rax\nret".to_string(),
                    body_line: 1,
                    body_col: 1,
                }],
                layout_consts: BTreeMap::new(),
                has_fallback: false,
                external_file: None,
            });
            pkg.routines.push(LoweredRoutineId(1));
            pkg.routine_decls.insert(LoweredRoutineId(1), helper);
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::Call {
                    callee: LoweredRoutineId(1),
                    args: Vec::new(),
                    error_type: None,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert!(
            check_direct_eligibility(&BackendSession::new(ws_asm_bor_vec), &debug_direct_config())
                .is_ok(),
            "borrowed vec[int[64]] param on x86_64 asm routine should be eligible"
        );

        let ws_asm_non_abi_param = synthetic_single_routine_workspace(|table, pkg, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_str = table.intern_builtin(LoweredBuiltinType::Str);
            let t_vec_str = table.intern(LoweredType::Vector {
                element_type: t_str,
            });
            let t_bor_vec_str = table.intern(LoweredType::Borrowed {
                inner: t_vec_str,
                mutable: false,
            });
            let helper_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
                params: vec![t_bor_vec_str],
                return_type: Some(t_i64),
                error_type: None,
            }));
            let mut helper =
                LoweredRoutine::new(LoweredRoutineId(1), "asm_bad_vec", LoweredBlockId(0));
            helper.signature = Some(helper_sig);
            helper.asm_spec = Some(LoweredAsmSpec {
                link_symbol: "asm_bad_vec".to_string(),
                abi: None,
                allow_unsaved: false,
                inline_hint: false,
                param_names: vec!["xs".to_string()],
                arms: vec![LoweredAsmArm {
                    arch: "x86_64".to_string(),
                    features: Vec::new(),
                    body: "xor rax, rax\nret".to_string(),
                    body_line: 1,
                    body_col: 1,
                }],
                layout_consts: BTreeMap::new(),
                has_fallback: false,
                external_file: None,
            });
            pkg.routines.push(LoweredRoutineId(1));
            pkg.routine_decls.insert(LoweredRoutineId(1), helper);
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: None,
                kind: LoweredInstrKind::Call {
                    callee: LoweredRoutineId(1),
                    args: Vec::new(),
                    error_type: None,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert_eq!(
            check_direct_eligibility(
                &BackendSession::new(ws_asm_non_abi_param),
                &debug_direct_config()
            )
            .unwrap_err()
            .code,
            "asm-param-abi"
        );
    }

    #[test]
    fn runtime_hooks_only_convert_and_print_128_bit_integers() {
        let ws_narrow_128 = synthetic_single_routine_workspace(|table, _pkg, main| {
            let t_i128 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I128));
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_str = table.intern_builtin(LoweredBuiltinType::Str);
            let l_arg = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_i128),
                name: Some("x".to_string()),
            });
            let l_res = main.locals.push(LoweredLocal {
                id: LoweredLocalId(1),
                type_id: Some(t_i64),
                name: Some("r".to_string()),
            });
            let narrow_id = fol_intrinsics::intrinsic_by_canonical_name("narrow")
                .unwrap()
                .id;
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l_res),
                kind: LoweredInstrKind::RuntimeHook {
                    intrinsic: narrow_id,
                    args: vec![l_arg],
                    error_type: Some(t_str),
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert!(check_direct_eligibility(
            &BackendSession::new(ws_narrow_128),
            &debug_direct_config()
        )
        .is_ok());

        let ws_flip_128 = synthetic_single_routine_workspace(|table, _pkg, main| {
            let t_i128 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I128));
            let l_arg = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_i128),
                name: Some("x".to_string()),
            });
            let l_res = main.locals.push(LoweredLocal {
                id: LoweredLocalId(1),
                type_id: Some(t_i128),
                name: Some("r".to_string()),
            });
            let flip_id = fol_intrinsics::intrinsic_by_canonical_name("bit_not")
                .unwrap()
                .id;
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l_res),
                kind: LoweredInstrKind::RuntimeHook {
                    intrinsic: flip_id,
                    args: vec![l_arg],
                    error_type: None,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert_eq!(
            check_direct_eligibility(&BackendSession::new(ws_flip_128), &debug_direct_config())
                .unwrap_err()
                .code,
            "runtime-hook-int128"
        );

        let ws_widen_to_128 = synthetic_single_routine_workspace(|table, _pkg, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_i128 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I128));
            let l_arg = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_i64),
                name: Some("x".to_string()),
            });
            let l_res = main.locals.push(LoweredLocal {
                id: LoweredLocalId(1),
                type_id: Some(t_i128),
                name: Some("r".to_string()),
            });
            let widen_id = fol_intrinsics::intrinsic_by_canonical_name("widen")
                .unwrap()
                .id;
            let instr_id = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l_res),
                kind: LoweredInstrKind::RuntimeHook {
                    intrinsic: widen_id,
                    args: vec![l_arg],
                    error_type: None,
                },
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(instr_id);
        });
        assert!(check_direct_eligibility(
            &BackendSession::new(ws_widen_to_128),
            &debug_direct_config()
        )
        .is_ok());
    }

    #[test]
    fn relation_arity_free_mask_and_non_rule_query_guards_reject_invalid_ir() {
        let ws_over_arity = synthetic_single_routine_workspace(|table, _pkg, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_rel = table.intern(LoweredType::Relation {
                columns: vec![t_i64; fol_logic::plan::MAX_ARITY + 1],
            });
            let _ = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_rel),
                name: Some("wide".to_string()),
            });
        });
        assert_eq!(
            check_direct_eligibility(&BackendSession::new(ws_over_arity), &debug_direct_config())
                .unwrap_err()
                .code,
            "type-relation-arity"
        );

        let ws_bad_mask = synthetic_single_routine_workspace(|table, _pkg, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_rel = table.intern(LoweredType::Relation {
                columns: vec![t_i64, t_i64],
            });
            let t_set = table.intern(LoweredType::Set {
                member_types: vec![t_i64],
            });
            let l_rel = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_rel),
                name: Some("r".to_string()),
            });
            let l_arg = main.locals.push(LoweredLocal {
                id: LoweredLocalId(1),
                type_id: Some(t_i64),
                name: Some("k".to_string()),
            });
            let l_res = main.locals.push(LoweredLocal {
                id: LoweredLocalId(2),
                type_id: Some(t_set),
                name: Some("out".to_string()),
            });
            let iid = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l_res),
                kind: LoweredInstrKind::Query(Box::new(fol_lower::LoweredQuery {
                    relation: fol_lower::LoweredQueryRelation::Value(l_rel),
                    rel_args: Vec::new(),
                    args: vec![l_arg],
                    free_mask: 0b100,
                })),
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(iid);
        });
        assert_eq!(
            check_direct_eligibility(&BackendSession::new(ws_bad_mask), &debug_direct_config())
                .unwrap_err()
                .code,
            "instr-query"
        );

        let ws_non_rule_query = synthetic_single_routine_workspace(|table, pkg, main| {
            let t_i64 = table.intern_builtin(LoweredBuiltinType::Int(IntWidth::I64));
            let t_bool = table.intern_builtin(LoweredBuiltinType::Bool);
            let mut builder = fol_logic::ProgramBuilder::new();
            let facts_id = builder.facts(
                "edge",
                &[("a", fol_logic::ColumnType::INT)],
                [vec![fol_logic::Value::int(1)]],
            );
            let checked = fol_logic::check(&builder.finish()).expect("checked logic");
            pkg.logic = Some(fol_lower::LoweredLogic {
                strata: Vec::new(),
                namespaces: vec![String::new(); checked.program().relations.len()],
                program: checked,
                functions: Vec::new(),
                imports: BTreeMap::new(),
            });
            let l_arg = main.locals.push(LoweredLocal {
                id: LoweredLocalId(0),
                type_id: Some(t_i64),
                name: Some("x".to_string()),
            });
            let l_res = main.locals.push(LoweredLocal {
                id: LoweredLocalId(1),
                type_id: Some(t_bool),
                name: Some("ok".to_string()),
            });
            let iid = main.instructions.push(LoweredInstr {
                id: LoweredInstrId(0),
                result: Some(l_res),
                kind: LoweredInstrKind::Query(Box::new(fol_lower::LoweredQuery {
                    relation: fol_lower::LoweredQueryRelation::Rules {
                        package: pkg.identity.clone(),
                        relation: facts_id,
                    },
                    rel_args: Vec::new(),
                    args: vec![l_arg],
                    free_mask: 0,
                })),
            });
            main.blocks
                .get_mut(LoweredBlockId(0))
                .unwrap()
                .instructions
                .push(iid);
        });
        assert_eq!(
            check_direct_eligibility(
                &BackendSession::new(ws_non_rule_query),
                &debug_direct_config()
            )
            .unwrap_err()
            .code,
            "instr-query"
        );
    }
}
