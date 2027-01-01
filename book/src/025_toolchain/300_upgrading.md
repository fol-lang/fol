# Upgrading

A release that can stop existing code from compiling raises the middle number
of the version, as in 0.9 to 0.10. This page lists what to change for each.

## From 0.9 to 0.10

Each project needs `fol pack fetch` once. The package store and `fol.lock` have
a new layout; see [Packages and Versions](../055_build/150_packages.md).

These parts of `std` have a new signature or a new name:

| 0.9 | 0.10 |
|-----|------|
| `io::read_line(): str / Error` | `opt[str] / Error`; the end of the input is `nil` |
| `io::BufWriter` is a plain record | it is `fin`, and writes what it holds when it is dropped |
| `sync::WorkerPool`, `worker_pool`, `pool_claim`, `pool_worker_done`, `pool_cancel`, `pool_wait`, `pool_free` | `sync::JobCounter`, `job_counter`, `job_claim`, `job_task_done`, `job_cancel`, `job_wait`, `job_free` |
| `csv::parse`, `parse_sep`, `parse_row`, `parse_row_sep`, `column_count` return a value | they can also report `csv::Error` |
| `path::relative_to(): str` | `str / Error` |
| `json::Value::Num` holds every number | integers are `json::Value::Int` |
| `sets::insert`, `sets::remove` borrow the set | they take it and return the new one |
| `sets::Set.items` is public | it is private |
| `time::DateTime.millisecond` | `time::DateTime.nanosecond` |

These keep their signature and behave differently:

- `io::write_bytes` writes all of the bytes.
- Dropping an `os::Child` no longer waits for the program.
- `os::execve` with an empty environment starts the program with none.
- `os::run_capture`, `run_input` and `run_status` give the status -1 for a
  program that a signal ended. They report an error only when it could not run.
- `fs::walk` lists subfolders that it cannot read.
- The mean, median and other statistics of no values are NaN.

`fol code build` also builds the libraries that `build.fol` installs with
`graph.install`. `fol tool format` indents continued lines, so its first run can
change files that were formatted by 0.9.

## From 0.10 to 0.11

Packages that offer a library to C have to change something. C programs
compile with the new headers, and programs that are already built run with the
new libraries.

- **C++:** the headers are for C only. A C++ program puts the `#include` inside
  `extern "C" { }`.
- **Shared libraries on Linux:** with `set_abi_version`, the library is
  `lib<name>.so.<major>.<minor>`, and `lib<name>.so` is a link to it. Programs
  load `lib<name>.so.<major>`. Copy all three, as `cp -a` does.
- **`fol tool abi check`:** a library that takes back handles counts as changed
  against a manifest from 0.10. Save the manifest that 0.11 writes as the new
  baseline.
- **Names of parameters:** the headers show those of the routine in place of
  `arg0` and `arg1`.

Since 0.11.1, `build.require_fol` names the version of FOL that a package needs,
in place of the comment `//fol 0.11.0`, which has no effect any more. Write
`exact = "0.11.1"` for the same meaning. Older versions of FOL report the call as
unsupported.
