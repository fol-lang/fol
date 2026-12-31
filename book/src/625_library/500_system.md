# System

System modules wrap OS primitives with three consistent guarantees:

1. **Unified typed errors (`std::os::Error`)** — fallible procedures return
   `T / Error` instead of magic sentinels like `-1` or `""`.
2. **RAII finalizers (`fin`)** — `fs::File`, `os::Child`, `net::TcpListener`,
   `net::TcpStream`, `net::UdpSocket`, `term::RawMode`, `unix::Mmap`,
   `unix::IoBuf`, and `unix::IoUring` release their OS handles automatically at
   scope exit (a `Child` is only let go), while still allowing explicit close
   when you want to observe
   close errors. Each of them that holds a handle can be made from one with
   `..._from_handle`, lend it with `..._handle`, and give it up with
   `..._into_handle`: that takes the value and closes nothing, so the caller owns the
   handle from then on. A value that was closed before gives -1 (0 for those of
   `std::unix`).
3. **Borrowed reads (`[bor]`)** — buffers and handle wrappers are passed by
   borrow so ownership stays with the caller.

## `std::io` — console and buffered I/O

<!-- fol: fragment -->
```fol
ali[exp] Error: os::Error;

pro[exp] write(value: str): str
pro[exp] write_err(value: str): str
pro[exp] write_bytes(bytes[bor]: vec[u8]): int / Error
pro[exp] flush(): non
pro[exp] read_key(): int
pro[exp] read_key_ms(timeout: int): int
pro[exp] read_line(): opt[str] / Error
pro[exp] read_all(): str / Error
pro[exp] poll_read(handles[bor]: vec[int], timeout_ms: int): vec[int] / Error
pro[exp] echo_int(value: int): int
pro[exp] echo_flt(value: flt): flt
pro[exp] echo_str(value: str): str
pro[exp] echo_bool(value: bol): bol
pro[exp] echo_chr(value: chr): chr

typ[exp] BufReader: rec = { handle: int, buf: vec[u8], pos: int, eof: bol, chunk_size: int };
fun[exp] buf_reader(handle: int, chunk_size: int): BufReader
pro[exp] buf_read_line(reader[mut, bor]: BufReader): opt[str] / Error
pro[exp] buf_read_bytes(reader[mut, bor]: BufReader, count: int): vec[u8] / Error
pro[exp] buf_read_all(reader[mut, bor]: BufReader): vec[u8] / Error

typ[exp] BufWriter()(fin): rec = { handle: int, buf: vec[u8], capacity: int };
fun[exp] buf_writer(handle: int, capacity: int): BufWriter
pro[exp] buf_flush(writer[mut, bor]: BufWriter): non / Error
pro[exp] buf_write(writer[mut, bor]: BufWriter, bytes[bor]: vec[u8]): int / Error
pro[exp] buf_write_str(writer[mut, bor]: BufWriter, text: str): int / Error
```

`read_line` gives `nil` at the end of input, and an empty text for an empty line.
On an input that would block, `read_line` and `read_all` fail with `ERR_WOULD_BLOCK`,
keep what they read, and can be repeated once there is more; it goes to whatever
reads the input next, also to `read_key`.
`write_bytes` writes every byte and waits when standard output has no room.
`poll_read` looks at sockets of `std::net`.

A `BufReader` keeps the bytes that it has read until a call gives them out. A call
that fails on a handle that would block (`ERR_WOULD_BLOCK`) loses nothing and can
be repeated once there is more.

A `BufWriter` keeps what a failed `buf_flush` could not write, and only that, so
the next flush goes on where it stopped. An error of `buf_write` means that none
of its bytes were taken; an error of writing bytes that were taken is reported by
the next call. A writer that is dropped offers what it still holds once more, but
has nobody to tell about an error: call `buf_flush` when that matters.

## `std::fs` — files, metadata, directory walking, and inotify

`File` carries a `fin` finalizer that closes its handle when dropped; call
`close([mut, bor]file)` explicitly when you want to inspect the close result.

<!-- fol: fragment -->
```fol
typ[exp] File()(fin): rec = { handle: int };
fun[exp] file_from_handle(handle: int): File
fun[exp] file_handle(file[bor]: File): int
fun[exp] file_into_handle(file: File): int

pro[exp] exists(target: str): bol
pro[exp] is_file(target: str): bol
pro[exp] is_dir(target: str): bol
pro[exp] is_link(target: str): bol
pro[exp] file_size(target: str): int / Error
pro[exp] file_mtime(target: str): int / Error
pro[exp] current_dir(): str / Error
pro[exp] set_current_dir(target: str): non / Error
pro[exp] home_dir(): str / Error
pro[exp] temp_dir(): str / Error
pro[exp] dir_list(target: str): str / Error
pro[exp] dir_entries(target: str): vec[str] / Error
pro[exp] walk(root: str): vec[str] / Error
pro[exp] read_file(target: str): str / Error
pro[exp] read_bytes(target: str): vec[u8] / Error
pro[exp] write_file(target: str, contents: str): non / Error
pro[exp] write_bytes(target: str, bytes[bor]: vec[u8]): non / Error
pro[exp] append_file(target: str, contents: str): non / Error
pro[exp] create_new(target: str, contents: str): non / Error
pro[exp] copy_file(src: str, dst: str): non / Error
pro[exp] rename_file(src: str, dst: str): non / Error
pro[exp] remove_file(target: str): non / Error
pro[exp] make_dir(target: str): non / Error
pro[exp] create_dir_exclusive(target: str, mode: int): non / Error
pro[exp] remove_dir_all(target: str): non / Error
pro[exp] read_link(target: str): str / Error
pro[exp] permissions(target: str): int / Error
pro[exp] set_permissions(target: str, mode: int): non / Error
pro[exp] resolve(target: str): str / Error
pro[exp] temp_path(prefix: str): str / Error
pro[exp] temp_path_in(dir: str, prefix: str): str / Error
pro[exp] pipe(): vec[int] / Error
pro[exp] poll_read(handles[bor]: vec[int], timeout_ms: int): vec[int] / Error

pro[exp] open_read(target: str): File / Error
pro[exp] open_write(target: str): File / Error
pro[exp] open_append(target: str): File / Error
pro[exp] open_update(target: str): File / Error
pro[exp] open_flags(target: str, flags: int, mode: int): File / Error
pro[exp] read_chunk(file[bor]: File, count: int): vec[u8] / Error
pro[exp] write_chunk(file[bor]: File, bytes[bor]: vec[u8]): int / Error
pro[exp] write_text(file[bor]: File, text: str): int / Error
pro[exp] seek(file[bor]: File, offset: int, whence: int): int / Error
pro[exp] rewind(file[bor]: File): int / Error
pro[exp] flush(file[bor]: File): non / Error
pro[exp] sync(file[bor]: File): non / Error
pro[exp] datasync(file[bor]: File): non / Error
pro[exp] close(file[mut, bor]: File): non / Error

typ[exp] Decoder: rec = { carry: vec[u8], text: str };
fun[exp] decoder(): Decoder
fun[exp] feed(state: Decoder, chunk[bor]: vec[u8]): Decoder
pro[exp] read_streamed(target: str, chunk: int): str / Error
pro[exp] read_lines(target: str): vec[str] / Error
pro[exp] write_atomic(target: str, contents: str): non / Error
pro[exp] make_link(target: str, link: str): non / Error
pro[exp] lock_exclusive(file[bor]: File): non / Error
pro[exp] try_lock_exclusive(file[bor]: File): bol / Error
pro[exp] lock_shared(file[bor]: File): non / Error
pro[exp] unlock(file[bor]: File): non / Error

fun[exp] stat_from_vec(raw[bor]: vec[int]): Stat
fun[exp] is_reg(mode: int): bol
fun[exp] is_dir_mode(mode: int): bol
fun[exp] is_lnk(mode: int): bol
fun[exp] is_fifo(mode: int): bol
fun[exp] is_sock(mode: int): bol
fun[exp] is_chr(mode: int): bol
fun[exp] is_blk(mode: int): bol
pro[exp] stat(target: str): Stat / Error
pro[exp] lstat(target: str): Stat / Error
pro[exp] fstat(file[bor]: File): Stat / Error
pro[exp] chmod(target: str, mode: int): non / Error
pro[exp] fchmod(file[bor]: File, mode: int): non / Error
pro[exp] chown(target: str, uid: int, gid: int, follow: bol): non / Error
pro[exp] fchown(file[bor]: File, uid: int, gid: int): non / Error
pro[exp] truncate(target: str, length: int): non / Error
pro[exp] ftruncate(file[bor]: File, length: int): non / Error
pro[exp] hard_link(src: str, dst: str): non / Error
pro[exp] mkfifo(target: str, mode: int): non / Error
pro[exp] utimens(target: str, atime_ns: int, mtime_ns: int): non / Error
pro[exp] umask(mask: int): int
pro[exp] statvfs(target: str): vec[int] / Error
pro[exp] pread(file[bor]: File, offset: int, count: int): vec[u8] / Error
pro[exp] pwrite(file[bor]: File, offset: int, bytes[bor]: vec[u8]): int / Error
pro[exp] pread_buf(file[bor]: File, file_off: int, buf_handle: int, buf_off: int, count: int): int / Error
pro[exp] pwrite_buf(file[bor]: File, file_off: int, buf_handle: int, buf_off: int, count: int): int / Error

typ[exp] InotifyEvent: rec = { wd: int, mask: int, cookie: int, name: str };
pro[exp] inotify_open(): int / Error
pro[exp] inotify_watch(handle: int, target: str, mask: int): int / Error
pro[exp] inotify_unwatch(handle: int, wd: int): non / Error
pro[exp] inotify_read(handle: int): vec[InotifyEvent] / Error
```

`walk` gives every path below a folder. A folder inside that may not be read, or
that disappears meanwhile, is listed without what is in it. The folder that the
walk starts from has to be readable, and every other error ends the walk.

## `std::net` — TCP, UDP, multicast, DNS, and network interfaces

`TcpListener`, `TcpStream`, and `UdpSocket` carry `fin` finalizers so sockets
close automatically when dropped.

<!-- fol: fragment -->
```fol
typ[exp] TcpListener()(fin): rec = { handle: int };
typ[exp] TcpStream()(fin): rec = { handle: int };
typ[exp] UdpSocket()(fin): rec = { handle: int };
typ[exp] UdpPacket: rec = { data: vec[u8], peer: str };
typ[exp] UdpTextPacket: rec = { text: str, peer: str };

fun[exp] tcp_listener_from_handle(handle: int): TcpListener
fun[exp] tcp_listener_handle(listener[bor]: TcpListener): int
fun[exp] tcp_listener_into_handle(listener: TcpListener): int
fun[exp] tcp_stream_from_handle(handle: int): TcpStream
fun[exp] tcp_stream_handle(stream[bor]: TcpStream): int
fun[exp] tcp_stream_into_handle(stream: TcpStream): int
fun[exp] udp_socket_from_handle(handle: int): UdpSocket
fun[exp] udp_socket_handle(sock[bor]: UdpSocket): int
fun[exp] udp_socket_into_handle(sock: UdpSocket): int

pro[exp] sock_open(family: int, kind: int, nonblock: bol): int / Error
pro[exp] sock_bind(handle: int, addr: str): non / Error
pro[exp] sock_listen(handle: int, backlog: int): non / Error
pro[exp] sock_set_opt(handle: int, opt: int, value: int): non / Error
pro[exp] sock_get_opt(handle: int, opt: int): int / Error

pro[exp] tcp_listen(addr: str): TcpListener / Error
pro[exp] tcp_listener_addr(listener[bor]: TcpListener): str / Error
pro[exp] tcp_listener_close(listener[mut, bor]: TcpListener): non / Error
pro[exp] tcp_accept(listener[bor]: TcpListener): TcpStream / Error
pro[exp] tcp_accept_nb(listener[bor]: TcpListener): opt[TcpStream] / Error
pro[exp] tcp_connect(addr: str): TcpStream / Error
pro[exp] tcp_connect_timeout(addr: str, millis: int): TcpStream / Error
pro[exp] tcp_connect_start(addr: str): TcpStream / Error
pro[exp] tcp_read(stream[bor]: TcpStream): str / Error
pro[exp] tcp_try_read(stream[bor]: TcpStream): opt[str] / Error
pro[exp] tcp_read_bytes(stream[bor]: TcpStream, count: int): vec[u8] / Error
pro[exp] tcp_try_read_bytes(stream[bor]: TcpStream, count: int): opt[vec[u8]] / Error
pro[exp] tcp_write(stream[bor]: TcpStream, text: str): int / Error
pro[exp] tcp_write_bytes(stream[bor]: TcpStream, bytes[bor]: vec[u8]): int / Error
pro[exp] tcp_try_write_bytes(stream[bor]: TcpStream, bytes[bor]: vec[u8], offset: int): int / Error
pro[exp] tcp_shutdown(stream[bor]: TcpStream, how: int): non / Error
pro[exp] tcp_close(stream[mut, bor]: TcpStream): non / Error
pro[exp] tcp_local_addr(stream[bor]: TcpStream): str / Error
pro[exp] tcp_peer_addr(stream[bor]: TcpStream): str / Error
pro[exp] tcp_set_nodelay(stream[bor]: TcpStream, enable: bol): non / Error
pro[exp] tcp_set_timeout(stream[bor]: TcpStream, millis: int): non / Error

pro[exp] udp_bind(addr: str): UdpSocket / Error
pro[exp] udp_close(sock[mut, bor]: UdpSocket): non / Error
pro[exp] udp_local_addr(sock[bor]: UdpSocket): str / Error
pro[exp] udp_recv_from(sock[bor]: UdpSocket): UdpTextPacket / Error
pro[exp] udp_send_to(sock[bor]: UdpSocket, addr: str, text: str): int / Error
pro[exp] udp_recv_bytes(sock[bor]: UdpSocket, limit: int): vec[u8] / Error
pro[exp] udp_send_bytes(sock[bor]: UdpSocket, addr: str, bytes[bor]: vec[u8]): int / Error
pro[exp] udp_try_recv_from(sock[bor]: UdpSocket, limit: int): opt[UdpPacket] / Error
pro[exp] udp_try_send_to(sock[bor]: UdpSocket, addr: str, bytes[bor]: vec[u8]): int / Error
pro[exp] udp_join_multicast(sock[bor]: UdpSocket, group: str, iface: str): non / Error
pro[exp] udp_leave_multicast(sock[bor]: UdpSocket, group: str, iface: str): non / Error
pro[exp] dns_resolve(host: str): vec[str] / Error
pro[exp] interfaces(): vec[str] / Error
```

`tcp_accept_nb` never waits: it gives `nil` when nobody has connected, also on a
listener of `tcp_listen`, and other threads may wait in `tcp_accept` on the same
listener meanwhile. The stream that it gives does not block.

`std::net` exports `AF_INET`, `AF_INET6`, `SOCK_STREAM`, `SOCK_DGRAM`,
`SHUT_RD`, `SHUT_WR`, `SHUT_RDWR`, and `OPT_*` socket option constants
(including `OPT_BROADCAST`, `OPT_IP_MTU_DISCOVER`, `OPT_IP_MULTICAST_TTL`,
`OPT_IP_MULTICAST_LOOP`, and `OPT_IP_RECVTOS`).

## `std::os` — errors, environment, commands, children, and host inspection

`std::os::Error` is the unified error record (`{ kind: int, message: str }`)
re-exported across `std::fs`, `std::io`, `std::net`, `std::term`, `std::unix`,
`std::time`, `std::strn`, and `std::codec`.

<!-- fol: fragment -->
```fol
typ[exp] Error: rec = { kind: int, message: str };
fun[exp] make_error(kind: int, message: str): Error
pro[exp] last_error(): Error
pro[exp] error(): str
pro[exp] error_kind(): int
pro[exp] failed(): bol
pro[exp] not_found(): bol
pro[exp] denied(): bol

pro[exp] env(name: str): str
pro[exp] env_vars(): vec[str]
pro[exp] set_env(name: str, value: str): non / Error
pro[exp] unset_env(name: str): non / Error
pro[exp] arg_count(): int
pro[exp] arg(index: int): str
pro[exp] program(): str
pro[exp] process_id(): int
pro[exp] ppid(): int
pro[exp] ids(): vec[int]
pro[exp] exit_process(code: int): nev
pro[exp] backtrace(): str
fun[exp] size_of(T)(value[bor]: T): int
fun[exp] type_name(T)(value[bor]: T): str
pro[exp] shell(command: str): int
pro[exp] shell_out(command: str): str / Error

typ[exp] Child()(fin): rec = { handle: int };
typ[exp] Output: rec = { status: int, stdout: str, stderr: str };
typ[exp] Command: rec = { program: str, args: vec[str], cwd: str, env: vec[str], stdio: vec[int], flags: int };

fun[exp] child_from_handle(handle: int): Child
fun[exp] child_handle(child[bor]: Child): int
fun[exp] child_into_handle(child: Child): int
fun[exp] still_running(): int
pro[exp] run_capture(program: str, args[bor]: vec[str]): Output / Error
pro[exp] run_input(program: str, args[bor]: vec[str], stdin_text: str): Output / Error
pro[exp] run_status(program: str, args[bor]: vec[str]): int / Error
pro[exp] execve(program: str, args[bor]: vec[str], env[bor]: vec[str]): non / Error

fun[exp] command(program: str): Command
fun[exp] cmd_arg(cmd: Command, value: str): Command
fun[exp] cmd_args(cmd: Command, values[bor]: vec[str]): Command
fun[exp] cmd_cwd(cmd: Command, dir: str): Command
fun[exp] cmd_env(cmd: Command, entry: str): Command
fun[exp] cmd_clear_env(cmd: Command): Command
fun[exp] cmd_stdio(cmd: Command, stdin_fd: int, stdout_fd: int, stderr_fd: int): Command
fun[exp] cmd_flags(cmd: Command, flags: int): Command
pro[exp] cmd_capture(cmd[bor]: Command): Output / Error
pro[exp] cmd_input(cmd[bor]: Command, stdin_text: str): Output / Error
pro[exp] cmd_status(cmd[bor]: Command): int / Error
pro[exp] cmd_spawn(cmd[bor]: Command): Child / Error

pro[exp] spawn(program: str, args[bor]: vec[str]): Child / Error
pro[exp] spawn_io(program: str, args[bor]: vec[str], streams[bor]: vec[int]): Child / Error
pro[exp] spawn_ex(program: str, args[bor]: vec[str], cwd: str, env[bor]: vec[str], stdio[bor]: vec[int], flags: int): Child / Error
pro[exp] child_id(child[bor]: Child): int
pro[exp] child_status(child[bor]: Child): int
pro[exp] child_running(child[bor]: Child): bol
pro[exp] await_child(child[mut, bor]: Child): int / Error
pro[exp] wait_info(child[mut, bor]: Child, block: bol): vec[int] / Error
pro[exp] signal_child(child[bor]: Child, signum: int): non / Error

pro[exp] getpgid(pid: int): int / Error
pro[exp] setpgid(pid: int, pgid: int): non / Error
pro[exp] setsid(): int / Error
pro[exp] kill_pid(pid: int, signum: int): non / Error
pro[exp] trap_signal(signum: int): non / Error
pro[exp] pending_signal(): int
pro[exp] set_name(name: str): non / Error
pro[exp] set_pdeathsig(signum: int): non / Error
pro[exp] uname(): vec[str] / Error
pro[exp] hostname(): str / Error
pro[exp] getrlimit(resource: int): vec[int] / Error
pro[exp] setrlimit(resource: int, soft: int, hard: int): non / Error
pro[exp] getrusage(children: bol): vec[int] / Error
pro[exp] sysconf(name: int): int / Error
```

A program that a signal ended has the status `-1`, with whatever it printed before.
`Error` means that it could not be run at all. This holds for `run_*` and `cmd_*`
alike.

`cmd_stdio` gives the command streams of its own: a handle, `-1` for the null
device, or `0` for the usual one. `cmd_capture` and `cmd_input` capture the outputs
that are `0`, and the text of any other is empty. `cmd_input` refuses a command
that has a standard input of its own.

`execve` gives the program exactly the environment `env`, so an empty vector is an
empty environment. Pass `env_vars()` to keep the present one.

A `Child` that is dropped is neither waited for nor stopped. It runs on, and is
reaped after its end when another child is started or dropped, so it leaves no
lasting zombie. Use `await_child` to wait for the end, and `signal_child` to ask
for it.

## `std::path` — path surgery

Pure string manipulation that never touches the filesystem.

<!-- fol: fragment -->
```fol
con[exp] SEP: str = "/";

fun[exp] is_absolute(value: str): bol
fun[exp] join(left: str, right: str): str
fun[exp] file_name(value: str): str
fun[exp] parent(value: str): str
fun[exp] extension(value: str): str
fun[exp] file_stem(value: str): str
fun[exp] with_extension(value: str, ext: str): str
fun[exp] components(value: str): vec[str]
fun[exp] normalize(value: str): str
fun[exp] relative_to(target: str, base: str): str / Error
```

## `std::term` — terminal RAII raw mode and PTYs

`enter_raw_mode` returns a `RawMode` guard with a `fin` finalizer that restores
the terminal automatically on scope exit.

<!-- fol: fragment -->
```fol
typ[exp] RawMode()(fin): rec = { active: bol };

pro[exp] enter_raw_mode(): RawMode / Error
pro[exp] leave_raw_mode(guard[mut, bor]: RawMode): non
pro[exp] raw_mode(enable: bol): bol
pro[exp] cols(): int
pro[exp] rows(): int
pro[exp] pty_open(cols: int, rows: int, xpixel: int, ypixel: int): vec[int] / Error
pro[exp] pty_spawn(slave: int, program: str, args[bor]: vec[str], cwd: str, env[bor]: vec[str]): os::Child / Error
pro[exp] pty_resize(master: int, cols: int, rows: int, xpixel: int, ypixel: int): non / Error
pro[exp] isatty(handle: int): bol
pro[exp] tty_name(handle: int): str / Error
pro[exp] tty_size(handle: int): vec[int] / Error
pro[exp] getattr(handle: int): vec[int] / Error
pro[exp] setattr(handle: int, action: int, attrs[bor]: vec[int]): non / Error
pro[exp] getpgrp(handle: int): int / Error
pro[exp] setpgrp(handle: int, pgid: int): non / Error
```

Guards may overlap: raw mode ends with the last of them, and the terminal then is
as it was before the first. `raw_mode(false)` switches it off at once.

## `std::unix` — descriptors, epoll, AF_UNIX, mmap, IoBuf, and io_uring

`Mmap`, `IoBuf`, and `IoUring` carry `fin` finalizers so mappings, pinned
buffers, and io_uring instances are cleaned up on scope exit.

<!-- fol: fragment -->
```fol
pro[exp] poll(handles[bor]: vec[int], events[bor]: vec[int], timeout_ms: int): vec[int] / Error
pro[exp] set_nonblock(handle: int, enable: bol): non / Error
pro[exp] read(handle: int, count: int): vec[u8] / Error
pro[exp] write(handle: int, bytes[bor]: vec[u8]): int / Error
pro[exp] close(handle: int): non / Error
pro[exp] dup(handle: int): int / Error
pro[exp] dup2(from: int, to_fd: int): non / Error
pro[exp] adopt_fd(raw_fd: int): int / Error
pro[exp] raw_fd(handle: int): int / Error
pro[exp] ioctl(handle: int, req: int, arg[mut, bor]: vec[u8]): int / Error
pro[exp] ioctl_int(handle: int, req: int, value: int): int / Error

pro[exp] epoll_open(): int / Error
pro[exp] epoll_ctl(ep: int, op: int, fd: int, events: int): non / Error
pro[exp] epoll_wait(ep: int, max_events: int, timeout_ms: int): vec[int] / Error

pro[exp] signalfd_open(signals[bor]: vec[int]): int / Error
pro[exp] signalfd_read(handle: int): vec[int] / Error
pro[exp] timerfd_open(monotonic: bol): int / Error
pro[exp] timerfd_arm(handle: int, initial_ms: int, interval_ms: int): non / Error
pro[exp] timerfd_arm_ns(handle: int, initial_ns: int, interval_ns: int): non / Error
pro[exp] timerfd_read(handle: int): int / Error
pro[exp] eventfd_open(initial: int): int / Error
pro[exp] eventfd_signal(handle: int, value: int): non / Error
pro[exp] eventfd_read(handle: int): int / Error
pro[exp] pidfd_open(pid: int, nonblock: bol): int / Error

pro[exp] connect(target: str, kind: int): int / Error
pro[exp] connect_start(target: str, kind: int): int / Error
pro[exp] listen(target: str, kind: int, backlog: int): int / Error
pro[exp] accept(listener: int): int / Error
pro[exp] accept_nb(listener: int): opt[int] / Error
pro[exp] socketpair(kind: int): vec[int] / Error
pro[exp] send_fds(sock: int, bytes[bor]: vec[u8], fds[bor]: vec[int]): int / Error
pro[exp] recv_fds(sock: int, max_bytes: int, max_fds: int): vec[int] / Error
pro[exp] peer_cred(sock: int): vec[int] / Error
pro[exp] netlink_open(protocol: int): int / Error

pro[exp] memfd_create(name: str, initial_size: int): int / Error
pro[exp] shm_open(name: str, mode: int, size: int): int / Error
pro[exp] shm_unlink(name: str): non / Error

typ[exp] Mmap()(fin): rec = { handle: int };
fun[exp] mmap_from_handle(handle: int): Mmap
fun[exp] mmap_handle(mapping[bor]: Mmap): int
fun[exp] mmap_into_handle(mapping: Mmap): int
pro[exp] mmap_open(fd: int, offset: int, length: int, prot: int, shared: bol): Mmap / Error
pro[exp] mmap_close(mapping[mut, bor]: Mmap): non / Error
pro[exp] mmap_len(mapping[bor]: Mmap): int / Error
pro[exp] mmap_sync(mapping[bor]: Mmap): non / Error
pro[exp] mmap_read_bytes(mapping[bor]: Mmap, offset: int, count: int): vec[u8] / Error
pro[exp] mmap_write_bytes(mapping[bor]: Mmap, offset: int, bytes[bor]: vec[u8]): int / Error
pro[exp] mmap_read_u32(mapping[bor]: Mmap, byte_offset: int): int / Error
pro[exp] mmap_write_u32(mapping[bor]: Mmap, byte_offset: int, value: int): non / Error
pro[exp] mmap_fill_u32(mapping[bor]: Mmap, byte_offset: int, count: int, value: int): non / Error
pro[exp] mmap_fill_rect_u32(mapping[bor]: Mmap, stride_px: int, x: int, y: int, w: int, h: int, color: int): non / Error
pro[exp] mmap_blit_alpha(mapping[bor]: Mmap, stride_px: int, x: int, y: int, w: int, h: int, alpha[bor]: vec[u8], fg_rgb: int, bg_rgb: int): non / Error

typ[exp] IoBuf()(fin): rec = { handle: int };
fun[exp] iobuf_from_handle(handle: int): IoBuf
fun[exp] iobuf_handle(buf[bor]: IoBuf): int
fun[exp] iobuf_into_handle(buf: IoBuf): int
pro[exp] iobuf_alloc(length: int): IoBuf / Error
pro[exp] iobuf_free(buf[mut, bor]: IoBuf): non / Error
pro[exp] iobuf_len(buf[bor]: IoBuf): int / Error
pro[exp] iobuf_read(buf[bor]: IoBuf, offset: int, count: int): vec[u8] / Error
pro[exp] iobuf_write(buf[bor]: IoBuf, offset: int, bytes[bor]: vec[u8]): int / Error
pro[exp] fd_read_buf(fd: int, buf[bor]: IoBuf, offset: int, count: int): int / Error
pro[exp] fd_write_buf(fd: int, buf[bor]: IoBuf, offset: int, count: int): int / Error

typ[exp] IoUring()(fin): rec = { handle: int };
typ[exp] UringCqe: rec = { user_data: int, res: int, flags: int };
fun[exp] uring_from_handle(handle: int): IoUring
fun[exp] uring_handle(ring[bor]: IoUring): int
fun[exp] uring_into_handle(ring: IoUring): int
pro[exp] uring_open(entries: int): IoUring / Error
pro[exp] uring_close(ring[mut, bor]: IoUring): non / Error
pro[exp] uring_prep_nop(ring[bor]: IoUring, user_data: int): non / Error
pro[exp] uring_prep_poll(ring[bor]: IoUring, fd: int, events: int, user_data: int): non / Error
pro[exp] uring_prep_timeout(ring[bor]: IoUring, timeout_ns: int, user_data: int): non / Error
pro[exp] uring_prep_cancel(ring[bor]: IoUring, target_user_data: int, user_data: int): non / Error
pro[exp] uring_prep_read(ring[bor]: IoUring, fd: int, buf[bor]: IoBuf, buf_off: int, count: int, file_off: int, user_data: int): non / Error
pro[exp] uring_prep_write(ring[bor]: IoUring, fd: int, buf[bor]: IoBuf, buf_off: int, count: int, file_off: int, user_data: int): non / Error
pro[exp] uring_prep_accept(ring[bor]: IoUring, listener: int, nonblock: bol, user_data: int): non / Error
pro[exp] uring_prep_connect(ring[bor]: IoUring, sock: int, addr: str, user_data: int): non / Error
pro[exp] uring_prep_fsync(ring[bor]: IoUring, fd: int, datasync: bol, user_data: int): non / Error
pro[exp] uring_prep_close(ring[bor]: IoUring, fd: int, user_data: int): non / Error
pro[exp] uring_submit(ring[bor]: IoUring): int / Error
pro[exp] uring_wait(ring[bor]: IoUring, min_complete: int, max_events: int): vec[UringCqe] / Error
```

`connect_start` starts a connect without waiting for its end. When the listener
has no room for another peer it reports `ERR_WOULD_BLOCK` and nothing has started.
`accept_nb` gives `nil` when nobody waits, whether the listener blocks or not.

A ring borrows the descriptors and buffers of its requests until their completion
is taken, so both can be closed and freed as soon as a request is prepared. All
threads may use a ring while one of them waits in `uring_wait`. A `min_complete` of
zero gives what is there. A request that still waits when the thread that submitted it
has ended gives `-125` (cancelled) and does not run.

Closing a ring drops what was not submitted, cancels what is still running, and
takes the memory back only when the kernel has let go of it. Threads that wait on
the ring return. Peers that were accepted but not yet taken are closed, and so are
descriptors given to `uring_prep_close`. A request that cannot be cancelled holds
the close back for about a second at most; its ring is then freed by a later call.

## `std::time` — Duration, Instant, DateTime, and RFC 3339

<!-- fol: fragment -->
```fol
typ[exp] Duration: rec = { nanos: int };
typ[exp] Instant: rec = { nanos: int };
typ[exp] DateTime: rec = {
    year: int,
    month: int,
    day: int,
    hour: int,
    minute: int,
    second: int,
    nanosecond: int,
    offset_secs: int,
};

fun[exp] from_nanos(nanos: int): Duration
fun[exp] from_micros(micros: int): Duration
fun[exp] from_millis(millis: int): Duration
fun[exp] from_secs(secs: int): Duration
fun[exp] as_nanos(d: Duration): int
fun[exp] as_micros(d: Duration): int
fun[exp] as_millis(d: Duration): int
fun[exp] as_secs(d: Duration): int
fun[exp] duration_add(left: Duration, right: Duration): Duration
fun[exp] duration_sub(left: Duration, right: Duration): Duration

pro[exp] sleep_ms(ms: int): int
pro[exp] sleep_ns(nanos: int): int
pro[exp] sleep(d: Duration): int
pro[exp] now_ms(): int
pro[exp] now_ns(): int
pro[exp] mono_ns(): int
pro[exp] instant_now(): Instant
pro[exp] elapsed(since: Instant): Duration
fun[exp] instant_diff(later: Instant, earlier: Instant): Duration
fun[exp] instant_add(point: Instant, delta: Duration): Instant
fun[exp] instant_sub(point: Instant, delta: Duration): Instant
pro[exp] local_offset(epoch_secs: int): int
fun[exp] utc_from_epoch_ms(epoch_ms: int): DateTime
pro[exp] local_from_epoch_ms(epoch_ms: int): DateTime
pro[exp] utc_now(): DateTime
pro[exp] local_now(): DateTime
fun[exp] to_epoch_ms(dt: DateTime): int / Error
fun[exp] datetime_add(dt: DateTime, delta: Duration): DateTime / Error
fun[exp] datetime_sub(dt: DateTime, delta: Duration): DateTime / Error
fun[exp] weekday(dt: DateTime): int
fun[exp] format_rfc3339(dt: DateTime): str
fun[exp] parse_rfc3339(text: str): DateTime / Error
```

## `std::sync` — atomics, Once, WaitGroup, Semaphore, and JobCounter

All atomic cells support explicit `*_free(...)` recycling via the runtime
freelist so short-lived synchronization primitives do not use up memory.

<!-- fol: fragment -->
```fol
typ[exp] Counter: rec = { handle: int };
pro[exp] counter(initial: int): Counter
pro[exp] counter_free(slot: Counter): int
pro[exp] read(slot: Counter): int
pro[exp] write(slot: Counter, value: int): int
pro[exp] add(slot: Counter, delta: int): int
pro[exp] next(slot: Counter): int
pro[exp] compare_swap(slot: Counter, expected: int, desired: int): int
pro[exp] swapped(slot: Counter, expected: int, desired: int): bol
pro[exp] add_saturating(slot: Counter, delta: int, ceiling: int): int

typ[exp] AtomicInt: rec = { handle: int };
pro[exp] atomic_int(initial: int): AtomicInt
pro[exp] atomic_int_load(cell: AtomicInt): int
pro[exp] atomic_int_store(cell: AtomicInt, value: int): int
pro[exp] atomic_int_add(cell: AtomicInt, delta: int): int
pro[exp] atomic_int_sub(cell: AtomicInt, delta: int): int
pro[exp] atomic_int_cas(cell: AtomicInt, expected: int, desired: int): bol
pro[exp] atomic_int_free(cell: AtomicInt): int

typ[exp] AtomicBool: rec = { handle: int };
pro[exp] atomic_bool(initial: bol): AtomicBool
pro[exp] atomic_bool_load(cell: AtomicBool): bol
pro[exp] atomic_bool_store(cell: AtomicBool, value: bol): int
pro[exp] atomic_bool_swap(cell: AtomicBool, value: bol): bol
pro[exp] atomic_bool_cas(cell: AtomicBool, expected: bol, desired: bol): bol
pro[exp] atomic_bool_free(cell: AtomicBool): int

typ[exp] AtomicU64: rec = { handle: int };
pro[exp] atomic_u64(initial: int): AtomicU64
pro[exp] atomic_u64_load(cell: AtomicU64): int
pro[exp] atomic_u64_store(cell: AtomicU64, value: int): int
pro[exp] atomic_u64_add(cell: AtomicU64, delta: int): int
pro[exp] atomic_u64_cas(cell: AtomicU64, expected: int, desired: int): bol
pro[exp] atomic_u64_free(cell: AtomicU64): int

typ[exp] Once: rec = { handle: int };
pro[exp] once_new(): Once
pro[exp] once_call(cell: Once, init: {pro (): non}): non
pro[exp] once_is_done(cell: Once): bol
pro[exp] once_free(cell: Once): int

typ[exp] WaitGroup: rec = { handle: int };
pro[exp] wait_group(): WaitGroup
pro[exp] wg_add(wg: WaitGroup, delta: int): int
pro[exp] wg_done(wg: WaitGroup): int
pro[exp] wg_count(wg: WaitGroup): int
pro[exp] wg_wait(wg: WaitGroup): non
pro[exp] wg_free(wg: WaitGroup): int

typ[exp] Semaphore: rec = { handle: int };
pro[exp] semaphore(permits: int): Semaphore
pro[exp] sem_try_acquire(sem: Semaphore): bol
pro[exp] sem_acquire(sem: Semaphore): non
pro[exp] sem_release(sem: Semaphore): int
pro[exp] sem_available(sem: Semaphore): int
pro[exp] sem_free(sem: Semaphore): int

typ[exp] JobCounter: rec = { cursor: Counter, total: int, wg: WaitGroup, closed: AtomicBool };
pro[exp] job_counter(total_jobs: int, tasks: int): JobCounter
pro[exp] job_claim(jobs: JobCounter): int
pro[exp] job_task_done(jobs: JobCounter): non
pro[exp] job_cancel(jobs: JobCounter): non
pro[exp] job_wait(jobs: JobCounter): non
pro[exp] job_free(jobs: JobCounter): non

pro[exp] cores(): int
pro[exp] this_thread(): int
pro[exp] relax(): int
```

A handle is good for one cell. After `*_free` it reaches nothing, also when the
cell's memory serves another one: a load gives `0`, and a store or a second free
gives `-1`.

`once_call`, `wg_wait`, `sem_acquire` and `job_wait` sleep until they are woken.
`sem_acquire` and `once_call` on a freed handle are faults, and `wg_wait` returns.
When `init` faults inside a library that C calls, the next `once_call` runs it
again. On WebAssembly tasks run one after another, so a wait that only another task
could end is a fault there.

A `JobCounter` hands out the numbers of jobs and runs nothing itself, because a
routine value cannot cross to another thread. Start the tasks and let each claim
jobs until it gets `-1`:

```fol
pro[] worker(jobs: std::sync::JobCounter): non = {
    var[mut] job: int = std::sync::job_claim(jobs);
    loop (job >= 0) {
        work_on(job);
        job = std::sync::job_claim(jobs);
    };
    std::sync::job_task_done(jobs);
    return;
};
```
