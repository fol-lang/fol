// Runs a FOL program where JavaScript runs: in browsers, Node, Bun and Deno.
//
//   import { load } from "./app.js";
//   const app = await load({ args: ["one"], stdout: (text) => show(text) });
//   const status = app.run();
//
// Options: args, env, stdin (a text, bytes, or a function that returns the next
// ones or null), stdout and stderr (functions that take text), files (contents by
// path, for programs in a page), and system (whether the program sees the files of
// the computer; it does outside of pages).

const MODULE = new URL(import.meta.url.replace(/\.js([?#].*)?$/, ".wasm"));
const WIDE = @WIDE@;
const ROUTINES = @ROUTINES@;

const node = globalThis.process?.versions?.node ? await outside() : null;

async function outside() {
  const [fs, path, url] = await Promise.all([
    import("node:fs"),
    import("node:path"),
    import("node:url"),
  ]);
  return { fs, path, url };
}

const OK = 0;
const ERRORS = {
  EACCES: 2, EAGAIN: 6, EBADF: 8, EBUSY: 10, EEXIST: 20, EFBIG: 22, EINVAL: 28,
  EIO: 29, EISDIR: 31, ELOOP: 32, EMFILE: 33, EMLINK: 34, ENAMETOOLONG: 37,
  ENFILE: 41, ENOENT: 44, ENOSPC: 51, ENOSYS: 52, ENOTDIR: 54, ENOTEMPTY: 55,
  ENOTSUP: 58, EPERM: 63, EPIPE: 64, EROFS: 69, ESPIPE: 70, EXDEV: 75,
};
const FILE = { device: 2, directory: 3, regular: 4, socket: 6, link: 7 };

class Failure extends Error {
  constructor(code) {
    super(code);
    this.code = code;
  }
}

class Exit {
  constructor(status) {
    this.status = status;
  }
}

const fail = (code) => {
  throw new Failure(code);
};
const now = () => BigInt(Date.now()) * 1000000n;
const encoder = new TextEncoder();
const bytesOf = (value) => (typeof value === "string" ? encoder.encode(value) : new Uint8Array(value));

// Files that live in the page.
class PageFiles {
  constructor(contents) {
    this.next = 1n;
    this.root = this.make(FILE.directory);
    for (const [path, content] of Object.entries(contents)) {
      const parts = path.split("/").filter(Boolean);
      const name = parts.pop();
      let place = this.root;
      for (const part of parts) {
        if (!place.entries.has(part)) place.entries.set(part, this.make(FILE.directory));
        place = place.entries.get(part);
      }
      const file = this.make(FILE.regular);
      file.data = bytesOf(content);
      file.size = file.data.length;
      place.entries.set(name, file);
    }
  }

  make(kind) {
    const time = now();
    const entries = kind === FILE.directory ? new Map() : null;
    const data = new Uint8Array(0);
    return { kind, id: this.next++, entries, data, size: 0, links: 1, read: time, written: time };
  }

  // The directory that holds a path, its last name, and what is there.
  find(path, follows = true, depth = 0) {
    if (depth > 32) fail("ELOOP");
    const parts = path.split("/").filter((part) => part && part !== ".");
    const above = [this.root];
    for (const [at, part] of parts.entries()) {
      const place = above[above.length - 1];
      if (place.kind !== FILE.directory) fail("ENOTDIR");
      if (part === "..") {
        if (above.length > 1) above.pop();
        continue;
      }
      const isLast = at === parts.length - 1;
      const found = place.entries.get(part);
      if (found?.kind === FILE.link && (follows || !isLast)) {
        const before = found.target.startsWith("/") ? "" : parts.slice(0, at).join("/");
        const rest = [before, found.target, ...parts.slice(at + 1)].join("/");
        return this.find(rest, follows, depth + 1);
      }
      if (isLast) return { place, name: part, found };
      if (!found) fail("ENOENT");
      above.push(found);
    }
    return { place: null, name: "", found: above[above.length - 1] };
  }

  open(path, { creates, isNew, empties, isDirectory, follows }) {
    const { place, name, found } = this.find(path, follows);
    let file = found;
    if (!file) {
      if (!creates || isDirectory) fail("ENOENT");
      file = this.make(FILE.regular);
      place.entries.set(name, file);
    } else if (creates && isNew) {
      fail("EEXIST");
    }
    if (file.kind === FILE.link) fail("ELOOP");
    if (isDirectory && file.kind !== FILE.directory) fail("ENOTDIR");
    if (empties) this.resize(file, 0);
    return file;
  }

  close() {}
  sync() {}

  status(file) {
    const size = file.kind === FILE.link ? file.target.length : file.size;
    const { kind, id, links, read, written } = file;
    return { kind, id, device: 1n, links, size, read, written, changed: written };
  }

  statusAt(path, follows) {
    return this.status(this.find(path, follows).found ?? fail("ENOENT"));
  }

  read(file, bytes, at) {
    if (file.kind === FILE.directory) fail("EISDIR");
    const part = file.data.subarray(Math.min(at, file.size), Math.min(at + bytes.length, file.size));
    bytes.set(part);
    return part.length;
  }

  write(file, bytes, at) {
    if (at + bytes.length > file.size) this.resize(file, at + bytes.length);
    file.data.set(bytes, at);
    file.written = now();
    return bytes.length;
  }

  resize(file, size) {
    if (size > file.data.length) {
      const data = new Uint8Array(Math.max(size, file.data.length * 2));
      data.set(file.data.subarray(0, file.size));
      file.data = data;
    }
    file.data.fill(0, Math.min(size, file.size));
    file.size = size;
    file.written = now();
  }

  setTimes(file, read, written) {
    file.read = read ?? file.read;
    file.written = written ?? file.written;
  }

  setTimesAt(path, read, written, follows) {
    this.setTimes(this.find(path, follows).found ?? fail("ENOENT"), read, written);
  }

  list(file) {
    const entries = [...file.entries].map(([name, one]) => ({ name, kind: one.kind, id: one.id }));
    const own = (name) => ({ name, kind: FILE.directory, id: file.id });
    return [own("."), own(".."), ...entries];
  }

  makeDirectory(path) {
    const { place, name, found } = this.find(path, false);
    if (found) fail("EEXIST");
    place.entries.set(name, this.make(FILE.directory));
  }

  remove(path, isDirectory) {
    const { place, name, found } = this.find(path, false);
    if (!found) fail("ENOENT");
    if (!place) fail("EBUSY");
    if (isDirectory && found.kind !== FILE.directory) fail("ENOTDIR");
    if (!isDirectory && found.kind === FILE.directory) fail("EISDIR");
    if (isDirectory && found.entries.size > 0) fail("ENOTEMPTY");
    found.links -= 1;
    place.entries.delete(name);
  }

  rename(from, to) {
    const old = this.find(from, false);
    const next = this.find(to, false);
    if (!old.found) fail("ENOENT");
    if (!old.place || !next.place) fail("EBUSY");
    if (old.found === next.found) return;
    if (next.found?.kind === FILE.directory) {
      if (old.found.kind !== FILE.directory) fail("EISDIR");
      if (next.found.entries.size > 0) fail("ENOTEMPTY");
    } else if (next.found && old.found.kind === FILE.directory) {
      fail("ENOTDIR");
    }
    old.place.entries.delete(old.name);
    next.place.entries.set(next.name, old.found);
  }

  link(from, to) {
    const { found } = this.find(from, false);
    const next = this.find(to, false);
    if (!found) fail("ENOENT");
    if (found.kind === FILE.directory) fail("EPERM");
    if (next.found) fail("EEXIST");
    found.links += 1;
    next.place.entries.set(next.name, found);
  }

  symlink(target, path) {
    const { place, name, found } = this.find(path, false);
    if (found) fail("EEXIST");
    const link = this.make(FILE.link);
    link.target = target;
    place.entries.set(name, link);
  }

  readLink(path) {
    const { found } = this.find(path, false);
    if (!found) fail("ENOENT");
    return found.kind === FILE.link ? found.target : fail("EINVAL");
  }

  directories() {
    return [["/", ""]];
  }
}

// The files of the computer.
class SystemFiles {
  constructor({ fs, path }) {
    this.fs = fs;
    this.path = path;
  }

  open(path, { creates, isNew, empties, isDirectory, follows, reads, writes, appends }) {
    const all = this.fs.constants;
    let flags = writes ? (reads ? all.O_RDWR : all.O_WRONLY) : all.O_RDONLY;
    if (creates) flags |= all.O_CREAT;
    if (isNew) flags |= all.O_EXCL;
    if (empties) flags |= all.O_TRUNC;
    if (appends) flags |= all.O_APPEND;
    if (isDirectory) flags |= all.O_DIRECTORY ?? 0;
    if (!follows) flags |= all.O_NOFOLLOW ?? 0;
    const number = this.fs.openSync(path, flags, 0o666);
    const kind = this.kindOf(this.fs.fstatSync(number));
    return { number, path, kind };
  }

  close(file) {
    this.fs.closeSync(file.number);
  }

  sync(file) {
    this.fs.fsyncSync(file.number);
  }

  kindOf(status) {
    if (status.isDirectory()) return FILE.directory;
    if (status.isFile()) return FILE.regular;
    if (status.isSymbolicLink()) return FILE.link;
    if (status.isCharacterDevice()) return FILE.device;
    return status.isSocket() ? FILE.socket : 0;
  }

  told(status) {
    return {
      kind: this.kindOf(status),
      id: status.ino,
      device: status.dev,
      links: Number(status.nlink),
      size: Number(status.size),
      read: status.atimeNs,
      written: status.mtimeNs,
      changed: status.ctimeNs,
    };
  }

  status(file) {
    return this.told(this.fs.fstatSync(file.number, { bigint: true }));
  }

  statusAt(path, follows) {
    const look = follows ? this.fs.statSync : this.fs.lstatSync;
    return this.told(look(path, { bigint: true }));
  }

  read(file, bytes, at) {
    return this.fs.readSync(file.number, bytes, 0, bytes.length, at);
  }

  write(file, bytes, at) {
    return this.fs.writeSync(file.number, bytes, 0, bytes.length, at);
  }

  resize(file, size) {
    this.fs.ftruncateSync(file.number, size);
  }

  // Times in seconds, as the functions of the computer take them.
  times(read, written, old) {
    const seconds = (time) => Number(time) / 1e9;
    return [seconds(read ?? old.read), seconds(written ?? old.written)];
  }

  setTimes(file, read, written) {
    this.fs.futimesSync(file.number, ...this.times(read, written, this.status(file)));
  }

  setTimesAt(path, read, written, follows) {
    const set = follows ? this.fs.utimesSync : this.fs.lutimesSync;
    set(path, ...this.times(read, written, this.statusAt(path, follows)));
  }

  list(file) {
    const entries = this.fs.readdirSync(file.path, { withFileTypes: true });
    const all = entries.map((one) => ({ name: one.name, kind: this.kindOf(one), id: 0n }));
    const own = (name) => ({ name, kind: FILE.directory, id: 0n });
    return [own("."), own(".."), ...all];
  }

  makeDirectory(path) {
    this.fs.mkdirSync(path);
  }

  remove(path, isDirectory) {
    if (isDirectory) {
      this.fs.rmdirSync(path);
    } else if (this.fs.lstatSync(path).isDirectory()) {
      fail("EISDIR");
    } else {
      this.fs.unlinkSync(path);
    }
  }

  rename(from, to) {
    this.fs.renameSync(from, to);
  }

  link(from, to) {
    this.fs.linkSync(from, to);
  }

  symlink(target, path) {
    this.fs.symlinkSync(target, path);
  }

  readLink(path) {
    return this.fs.readlinkSync(path);
  }

  directories() {
    return [[".", process.cwd()], ["/", "/"]];
  }
}

class Host {
  constructor(options) {
    const system = options.system ?? node !== null;
    this.files = system && node ? new SystemFiles(node) : new PageFiles(options.files ?? {});
    this.args = [options.name ?? MODULE.pathname.split("/").pop(), ...(options.args ?? [])].map(String);
    const outer = system && node ? { ...process.env, PWD: process.cwd() } : {};
    this.env = Object.entries(options.env ?? outer).map(([name, value]) => `${name}=${value}`);
    const isShown = (number) => system && node !== null && node.fs.fstatSync(number).isCharacterDevice();
    this.open = [
      { stream: this.input(options.stdin), isTerminal: options.stdin === undefined && isShown(0) },
      { write: this.output(options.stdout, 1), isTerminal: !options.stdout && isShown(1) },
      { write: this.output(options.stderr, 2), isTerminal: !options.stderr && isShown(2) },
    ];
    for (const [name, path] of this.files.directories()) {
      this.open.push({ name, path, file: { kind: FILE.directory, path }, isGiven: true });
    }
  }

  // Where text goes: whole characters to a function, or bytes to the computer.
  output(take, number) {
    if (!take && node) {
      return (bytes) => {
        try {
          return node.fs.writeSync(number, bytes);
        } catch (error) {
          return error.code === "EAGAIN" ? 0 : fail(error.code);
        }
      };
    }
    const decoder = new TextDecoder();
    let line = "";
    const log = number === 1 ? console.log : console.error;
    const show = take ?? ((text) => {
      const lines = (line + text).split("\n");
      line = lines.pop();
      lines.forEach((one) => log(one));
    });
    return (bytes) => {
      // Memory that is shared or may grow has to be copied first.
      show(decoder.decode(bytes.slice(), { stream: true }));
      return bytes.length;
    };
  }

  input(source) {
    if (source === undefined && node) {
      return (bytes) => {
        try {
          return node.fs.readSync(0, bytes, 0, bytes.length, null);
        } catch (error) {
          return error.code === "EOF" ? 0 : fail(error.code);
        }
      };
    }
    let rest = typeof source === "function" ? new Uint8Array(0) : bytesOf(source ?? "");
    return (bytes) => {
      if (rest.length === 0 && typeof source === "function") rest = bytesOf(source() ?? "");
      const part = rest.subarray(0, bytes.length);
      bytes.set(part);
      rest = rest.subarray(part.length);
      return part.length;
    };
  }

  view() {
    return new DataView(this.memory.buffer);
  }

  bytes(at, count) {
    return new Uint8Array(this.memory.buffer, Number(at), Number(count));
  }

  text(at, count) {
    return new TextDecoder().decode(this.bytes(at, count).slice());
  }

  // Stores a size or an address.
  store(at, value) {
    if (WIDE) this.view().setBigUint64(Number(at), BigInt(value), true);
    else this.view().setUint32(Number(at), Number(value), true);
  }

  load(at) {
    return WIDE ? Number(this.view().getBigUint64(at, true)) : this.view().getUint32(at, true);
  }

  pieces(at, count) {
    const size = WIDE ? 8 : 4;
    return Array.from({ length: Number(count) }, (_, index) => {
      const piece = Number(at) + index * size * 2;
      return this.bytes(this.load(piece), this.load(piece + size));
    });
  }

  file(number) {
    return this.open[number] ?? fail("EBADF");
  }

  // A path from an open directory. None leads out of the directory.
  path(number, at, count) {
    const directory = this.file(number);
    if (directory.file?.kind !== FILE.directory) fail("ENOTDIR");
    const text = this.text(at, count);
    if (text.startsWith("/")) fail("EPERM");
    let depth = 0;
    for (const part of text.split("/")) {
      if (part === "..") depth -= 1;
      else if (part && part !== ".") depth += 1;
      if (depth < 0 && directory.path !== "/" && !(node && directory.name === ".")) fail("EPERM");
    }
    return directory.path === "/" ? `/${text}` : `${directory.path}/${text}`;
  }

  storeStatus(at, { kind, id, device, links, size, read, written, changed }) {
    const view = this.view();
    const base = Number(at);
    view.setBigUint64(base, BigInt(device), true);
    view.setBigUint64(base + 8, BigInt(id), true);
    view.setBigUint64(base + 16, BigInt(kind), true);
    [links, size, read, written, changed].forEach((value, index) => {
      view.setBigUint64(base + 24 + index * 8, BigInt.asUintN(64, BigInt(value)), true);
    });
  }

  storeTexts(texts, list, room) {
    let at = Number(room);
    texts.forEach((text, index) => {
      this.store(Number(list) + index * (WIDE ? 8 : 4), at);
      const bytes = encoder.encode(`${text}\0`);
      this.bytes(at, bytes.length).set(bytes);
      at += bytes.length;
    });
  }

  storeSizes(texts, count, size) {
    this.store(count, texts.length);
    this.store(size, texts.reduce((sum, text) => sum + encoder.encode(text).length + 1, 0));
  }

  wait(until) {
    const left = () => Number(until - this.time(1)) / 1e6;
    try {
      const cell = new Int32Array(new SharedArrayBuffer(4));
      while (left() > 0) Atomics.wait(cell, 0, 0, left());
    } catch {
      // The main thread of a page may not sleep.
      while (left() > 0);
    }
  }

  time(clock) {
    if (clock === 0) return BigInt(Math.round((performance.timeOrigin + performance.now()) * 1000)) * 1000n;
    return BigInt(Math.round(performance.now() * 1e6));
  }

  transfer(number, list, count, place, done, action) {
    const one = this.file(number);
    if (one.file?.kind === FILE.directory) fail("EBADF");
    const at = place ?? one.at;
    let sum = 0;
    for (const bytes of this.pieces(list, count)) {
      const size = action(one, bytes, at === undefined ? undefined : at + sum);
      sum += size;
      if (size < bytes.length) break;
    }
    if (place === undefined && one.at !== undefined) one.at += sum;
    this.store(done, sum);
  }

  read(one, bytes, at) {
    if (one.stream) return one.stream(bytes);
    return one.file ? this.files.read(one.file, bytes, at) : fail("EBADF");
  }

  write(one, bytes, at) {
    if (one.write) return one.write(bytes);
    if (!one.file) fail("EBADF");
    const place = one.appends ? this.files.status(one.file).size : at;
    return this.files.write(one.file, bytes, place);
  }

  functions() {
    // The times to set for flags: 1 and 4 those given, 2 and 8 the present.
    const times = (read, written, flags) => [
      flags & 1 ? read : flags & 2 ? now() : undefined,
      flags & 4 ? written : flags & 8 ? now() : undefined,
    ];
    const all = {
      args_sizes_get: (count, size) => this.storeSizes(this.args, count, size),
      args_get: (list, room) => this.storeTexts(this.args, list, room),
      environ_sizes_get: (count, size) => this.storeSizes(this.env, count, size),
      environ_get: (list, room) => this.storeTexts(this.env, list, room),
      clock_time_get: (clock, _, out) => this.view().setBigUint64(Number(out), this.time(clock), true),
      fd_close: (number) => {
        const one = this.file(number);
        if (one.file && !one.isGiven) this.files.close(one.file);
        this.open[number] = undefined;
      },
      fd_datasync: (number) => this.files.sync(this.file(number).file),
      fd_sync: (number) => this.files.sync(this.file(number).file),
      fd_fdstat_get: (number, out) => {
        const one = this.file(number);
        const kind = one.isTerminal ? FILE.device : (one.file?.kind ?? 0);
        const view = this.view();
        const base = Number(out);
        view.setUint16(base, kind, true);
        view.setUint16(base + 2, one.appends ? 1 : 0, true);
        const rights = (one.stream || one.reads ? 2n : 0n) | (one.write || one.writes ? 64n : 0n);
        view.setBigUint64(base + 8, rights, true);
        view.setBigUint64(base + 16, 0n, true);
      },
      fd_fdstat_set_flags: (number, flags) => {
        this.file(number).appends = (flags & 1) !== 0;
      },
      fd_filestat_get: (number, out) => {
        const one = this.file(number);
        const plain = { id: 0, device: 0, links: 1, size: 0, read: 0, written: 0, changed: 0 };
        const status = one.isGiven
          ? this.files.statusAt(one.path || "/", true)
          : one.file
            ? this.files.status(one.file)
            : { kind: one.isTerminal ? FILE.device : 0, ...plain };
        this.storeStatus(out, status);
      },
      fd_filestat_set_size: (number, size) => {
        const { file, writes } = this.file(number);
        if (!file || !writes) fail("EINVAL");
        this.files.resize(file, Number(size));
      },
      fd_filestat_set_times: (number, read, written, flags) => {
        this.files.setTimes(this.file(number).file, ...times(read, written, flags));
      },
      fd_pread: (number, list, count, at, done) => {
        this.transfer(number, list, count, Number(at), done, (...rest) => this.read(...rest));
      },
      fd_pwrite: (number, list, count, at, done) => {
        this.transfer(number, list, count, Number(at), done, (...rest) => this.write(...rest));
      },
      fd_read: (number, list, count, done) => {
        this.transfer(number, list, count, undefined, done, (...rest) => this.read(...rest));
      },
      fd_write: (number, list, count, done) => {
        this.transfer(number, list, count, undefined, done, (...rest) => this.write(...rest));
      },
      fd_prestat_get: (number, out) => {
        const one = this.file(number);
        if (!one.isGiven) fail("EBADF");
        this.view().setUint32(Number(out), 0, true);
        this.store(Number(out) + (WIDE ? 8 : 4), encoder.encode(one.name).length);
      },
      fd_prestat_dir_name: (number, at, count) => {
        this.bytes(at, count).set(encoder.encode(this.file(number).name));
      },
      fd_readdir: (number, at, count, cookie, used) => {
        const one = this.file(number);
        if (one.file?.kind !== FILE.directory) fail("ENOTDIR");
        if (cookie === 0n || !one.entries) one.entries = this.files.list(one.file);
        let place = 0;
        const room = this.bytes(at, count);
        for (let index = Number(cookie); index < one.entries.length && place < room.length; index += 1) {
          const { name, kind, id } = one.entries[index];
          const text = encoder.encode(name);
          const bytes = new Uint8Array(24 + text.length);
          const view = new DataView(bytes.buffer);
          view.setBigUint64(0, BigInt(index + 1), true);
          view.setBigUint64(8, BigInt(id), true);
          view.setUint32(16, text.length, true);
          view.setUint8(20, kind);
          bytes.set(text, 24);
          room.set(bytes.subarray(0, room.length - place), place);
          place += bytes.length;
        }
        this.store(used, Math.min(place, room.length));
      },
      fd_renumber: (from, to) => {
        this.open[to] = this.file(from);
        this.open[from] = undefined;
      },
      fd_seek: (number, by, origin, out) => {
        const one = this.file(number);
        if (one.at === undefined) fail("ESPIPE");
        const from = [0, one.at, origin === 2 ? this.files.status(one.file).size : 0][origin];
        const at = from + Number(by);
        if (at < 0) fail("EINVAL");
        one.at = at;
        this.view().setBigUint64(Number(out), BigInt(at), true);
      },
      path_create_directory: (number, at, count) => this.files.makeDirectory(this.path(number, at, count)),
      path_filestat_get: (number, follows, at, count, out) => {
        this.storeStatus(out, this.files.statusAt(this.path(number, at, count), (follows & 1) !== 0));
      },
      path_filestat_set_times: (number, follows, at, count, read, written, flags) => {
        const path = this.path(number, at, count);
        this.files.setTimesAt(path, ...times(read, written, flags), (follows & 1) !== 0);
      },
      path_link: (from, _, a, aCount, to, b, bCount) => {
        this.files.link(this.path(from, a, aCount), this.path(to, b, bCount));
      },
      path_open: (number, follows, at, count, how, rights, _, flags, out) => {
        const path = this.path(number, at, count);
        const wish = {
          creates: (how & 1) !== 0,
          isDirectory: (how & 2) !== 0,
          isNew: (how & 4) !== 0,
          empties: (how & 8) !== 0,
          follows: (follows & 1) !== 0,
          appends: (flags & 1) !== 0,
          reads: (rights & 2n) !== 0n,
          writes: (rights & 64n) !== 0n,
        };
        const file = this.files.open(path, wish);
        if (file.kind === FILE.directory && wish.writes) {
          this.files.close(file);
          fail("EISDIR");
        }
        const isPlace = file.kind === FILE.regular || file.kind === FILE.directory;
        const one = { ...wish, file, path, at: isPlace ? 0 : undefined };
        let free = this.open.findIndex((other) => other === undefined);
        if (free < 0) free = this.open.length;
        this.open[free] = one;
        this.view().setUint32(Number(out), free, true);
      },
      path_readlink: (number, at, count, out, size, used) => {
        const text = encoder.encode(this.files.readLink(this.path(number, at, count)));
        const part = text.subarray(0, Number(size));
        this.bytes(out, part.length).set(part);
        this.store(used, part.length);
      },
      path_remove_directory: (number, at, count) => this.files.remove(this.path(number, at, count), true),
      path_unlink_file: (number, at, count) => this.files.remove(this.path(number, at, count), false),
      path_rename: (from, a, aCount, to, b, bCount) => {
        this.files.rename(this.path(from, a, aCount), this.path(to, b, bCount));
      },
      path_symlink: (target, size, number, at, count) => {
        this.files.symlink(this.text(target, size), this.path(number, at, count));
      },
      poll_oneoff: (list, _, count, done) => {
        // The runtime asks for one clock at a time.
        const view = this.view();
        const base = Number(list);
        const time = view.getBigUint64(base + 24, true);
        const isPlace = (view.getUint16(base + 40, true) & 1) !== 0;
        this.wait(isPlace ? time : this.time(1) + time);
        this.store(done, count);
      },
      random_get: (at, count) => {
        const bytes = this.bytes(at, count);
        for (let from = 0; from < bytes.length; from += 65536) {
          const part = new Uint8Array(Math.min(65536, bytes.length - from));
          bytes.set(crypto.getRandomValues(part), from);
        }
      },
      sched_yield: () => {},
    };
    const calls = Object.entries(all).map(([name, action]) => [name, (...args) => {
      try {
        action(...args);
        return OK;
      } catch (error) {
        if (typeof error?.code !== "string") throw error;
        return ERRORS[error.code] ?? ERRORS.EIO;
      }
    }]);
    const proc_exit = (status) => {
      throw new Exit(status);
    };
    return { ...Object.fromEntries(calls), proc_exit };
  }
}

async function compiled(source) {
  if (source instanceof WebAssembly.Module) return source;
  if (source) return WebAssembly.compile(await source);
  const place = MODULE;
  if (node && place.protocol === "file:") {
    return WebAssembly.compile(node.fs.readFileSync(node.url.fileURLToPath(place)));
  }
  return WebAssembly.compile(await (await fetch(place)).arrayBuffer());
}

export async function load(options = {}) {
  const host = new Host(options);
  const imports = { wasi_snapshot_preview1: host.functions() };
  const instance = await WebAssembly.instantiate(await compiled(options.module), imports);
  host.memory = instance.exports.memory;
  const app = {
    instance,
    files: host.files,
    // Runs the program to its end and returns its status.
    run() {
      try {
        instance.exports._start();
        return 0;
      } catch (error) {
        if (error instanceof Exit) return error.status;
        throw error;
      }
    },
  };
  return Object.assign(app, routines(host, instance.exports));
}

function routines() {
  return ROUTINES;
}

// Runs the program at once when an engine is started with this script.
if (node && node.url.pathToFileURL(node.fs.realpathSync(process.argv[1] ?? ".")).href === import.meta.url) {
  const app = await load({ args: process.argv.slice(2) });
  try {
    process.exitCode = app.run();
  } catch (error) {
    const isStack = error instanceof RangeError;
    console.error(isStack ? "fol runtime fault: stack overflow" : `fol runtime fault: ${error.message}`);
    process.exitCode = isStack ? 101 : 134;
  }
}
