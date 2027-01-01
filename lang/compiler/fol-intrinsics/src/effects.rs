use crate::IntrinsicEntry;

/// The host resource an effectful intrinsic touches.
///
/// A `fun` is pure: its result depends only on its arguments and it changes
/// nothing outside itself. An intrinsic with an effect breaks one of the two,
/// so calling it is reserved to `pro`.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum IntrinsicEffect {
    TerminalOutput,
    TerminalInput,
    TerminalControl,
    Clock,
    Sleep,
    Environment,
    Process,
    Signals,
    Filesystem,
    Network,
    Randomness,
    Atomics,
    HostError,
    CallStack,
    Device,
}

impl IntrinsicEffect {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TerminalOutput => "terminal output",
            Self::TerminalInput => "terminal input",
            Self::TerminalControl => "terminal control",
            Self::Clock => "the clock",
            Self::Sleep => "thread scheduling",
            Self::Environment => "the process environment",
            Self::Process => "child processes",
            Self::Signals => "process signals",
            Self::Filesystem => "the filesystem",
            Self::Network => "the network",
            Self::Randomness => "operating-system randomness",
            Self::Atomics => "shared atomic counters",
            Self::HostError => "the last host error",
            Self::CallStack => "the call stack",
            Self::Device => "board hardware",
        }
    }
}

/// The effect an intrinsic performs, or `None` when it is a pure operation.
///
/// Classified per intrinsic rather than per category: `str_find` and
/// `parse_int` are hosted runtime hooks but compute only from their operands,
/// while `os_error` is a diagnostic that reads ambient host state.
pub const fn intrinsic_effect(entry: &IntrinsicEntry) -> Option<IntrinsicEffect> {
    use IntrinsicEffect::*;
    if matches!(entry.category, crate::IntrinsicCategory::Device) {
        return Some(Device);
    }
    Some(match entry.id.index() {
        8 | 57 | 75 => TerminalOutput,
        58 | 68 | 102 | 103 | 415 => TerminalInput,
        59 | 62 | 63 | 306 | 308..=313 | 341..=342 | 414 => TerminalControl,
        61 | 146 | 147 | 220 | 279..=281 | 358 | 372 => Clock,
        60 | 148 | 188 => Sleep,
        69 | 73 | 74 | 114 | 159..=164 | 187 | 189 | 226..=227 | 325 | 345..=350 => Environment,
        70
        | 115
        | 116
        | 165
        | 166
        | 211
        | 228..=232
        | 238
        | 282..=284
        | 307
        | 333..=337
        | 339..=340
        | 351..=352
        | 371
        | 373
        | 413 => Process,
        212 | 213 | 277..=278 | 338 => Signals,
        71
        | 72
        | 76
        | 104..=113
        | 151..=158
        | 205..=210
        | 221..=225
        | 237
        | 263..=264
        | 266..=276
        | 292..=305
        | 314..=324
        | 326..=332
        | 359
        | 361
        | 363..=365
        | 368..=370
        | 388..=410 => Filesystem,
        121..=127 | 178..=186 | 233 | 239..=243 | 261..=262 | 285..=291 | 343..=344 | 374..=387 => {
            Network
        }
        143..=145 => Randomness,
        190..=194 | 366 | 411..=412 | 416..=417 => Atomics,
        218 | 219 | 362 => HostError,
        197 => CallStack,
        _ => return None,
    })
}

/// What an intrinsic may do besides its result.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct IntrinsicDemands {
    /// Whether it can end the program with a fault.
    pub faults: bool,
    /// Whether it can take heap memory, other than to report a fault.
    pub allocates: bool,
}

/// The demands of an intrinsic, or `None` for one that is not classified.
///
/// They hold for every operand type and every target. Running out of memory is
/// no fault of its own, and ending the program on purpose is one.
pub const fn intrinsic_demands(entry: &IntrinsicEntry) -> Option<IntrinsicDemands> {
    let (faults, allocates) = match entry.id.index() {
        2..=7
        | 12
        | 23..=24
        | 37..=39
        | 42..=46
        | 51..=54
        | 60..=61
        | 66..=67
        | 81..=86
        | 91..=101
        | 117..=120
        | 128
        | 130
        | 133..=136
        | 139..=141
        | 146..=148
        | 150
        | 164
        | 167..=173
        | 175..=176
        | 188
        | 191..=196
        | 198..=199
        | 202..=204
        | 213
        | 215
        | 219
        | 234..=236
        | 244..=255
        | 353..=355
        | 357..=358
        | 362
        | 366..=367
        | 412
        | 417 => (false, false),
        11 | 13 | 30 | 36 | 40..=41 | 49..=50 | 87 | 115 | 129 | 174 | 177 | 356 | 411 => {
            (true, false)
        }
        0..=1
        | 58..=59
        | 62..=65
        | 68
        | 70
        | 73..=74
        | 77..=80
        | 88..=89
        | 102..=103
        | 114
        | 116
        | 122
        | 124..=127
        | 131..=132
        | 137..=138
        | 142
        | 149
        | 160
        | 165..=166
        | 178..=182
        | 185
        | 187
        | 197
        | 200..=201
        | 206
        | 208..=210
        | 212
        | 214
        | 216..=218
        | 220
        | 223..=224
        | 227..=233
        | 237..=242
        | 261..=265
        | 267..=269
        | 271..=291
        | 293..=298
        | 306..=313
        | 315
        | 317
        | 319
        | 321
        | 325
        | 327..=329
        | 331..=337
        | 339..=347
        | 349..=351
        | 360..=361
        | 363..=365
        | 368
        | 372..=393
        | 395..=408
        | 413..=415 => (false, true),
        8
        | 57
        | 69
        | 71..=72
        | 75..=76
        | 104..=113
        | 121
        | 123
        | 143..=145
        | 151..=159
        | 161..=163
        | 183..=184
        | 186
        | 189..=190
        | 205
        | 207
        | 211
        | 221..=222
        | 225..=226
        | 243
        | 266
        | 270
        | 292
        | 299..=305
        | 314
        | 316
        | 318
        | 320
        | 322..=324
        | 326
        | 330
        | 338
        | 348
        | 352
        | 359
        | 369..=371
        | 394
        | 409..=410
        | 416 => (true, true),
        _ => return None,
    };
    Some(IntrinsicDemands { faults, allocates })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{intrinsic_by_canonical_name, intrinsic_registry, IntrinsicCategory};

    #[test]
    fn every_intrinsic_has_its_demands() {
        for entry in intrinsic_registry() {
            assert!(
                intrinsic_demands(entry).is_some(),
                "intrinsic '{}' ({}) needs its demands",
                entry.name,
                entry.id.index()
            );
        }
    }

    #[test]
    fn demands_tell_faults_and_heap_memory_apart() {
        let groups: [(bool, bool, &[&str]); 4] = [
            (
                false,
                false,
                &[
                    "len",
                    "not",
                    "min",
                    "clz",
                    "wrapping_add",
                    "flt_to_int",
                    "narrow",
                    "str_byte",
                    "hash_bytes",
                    "atomic_load",
                    "atomic_cas",
                    "mono_ns",
                    "sleep_ns",
                    "board_ticks",
                ],
            ),
            (
                true,
                false,
                &[
                    "panic",
                    "assert",
                    "abs",
                    "sqrt",
                    "shl",
                    "checked_add",
                    "checked_div",
                    "int_to_chr",
                    "str_char",
                    "exit_process",
                    "atomic_wait",
                ],
            ),
            (
                false,
                true,
                &[
                    "eq",
                    "int_to_str",
                    "str_sub",
                    "parse_int",
                    "str_bytes",
                    "os_error",
                    "fd_read",
                    "tcp_read",
                ],
            ),
            (
                true,
                true,
                &[
                    "echo",
                    "write",
                    "read_file",
                    "random_int",
                    "atomic_new",
                    "once_begin",
                    "mmap_read_u32",
                    "process_execve",
                ],
            ),
        ];
        for (faults, allocates, names) in groups {
            for name in names {
                let entry = intrinsic_by_canonical_name(name).expect("intrinsic should exist");
                assert_eq!(
                    intrinsic_demands(entry),
                    Some(IntrinsicDemands { faults, allocates }),
                    "demands of '{name}'"
                );
            }
        }
    }

    fn effect_of(name: &str) -> Option<IntrinsicEffect> {
        intrinsic_effect(intrinsic_by_canonical_name(name).expect("intrinsic should exist"))
    }

    #[test]
    fn hosted_io_is_an_effect_and_pure_hooks_are_not() {
        assert_eq!(effect_of("echo"), Some(IntrinsicEffect::TerminalOutput));
        assert_eq!(effect_of("read_file"), Some(IntrinsicEffect::Filesystem));
        assert_eq!(effect_of("random_int"), Some(IntrinsicEffect::Randomness));
        assert_eq!(effect_of("os_error"), Some(IntrinsicEffect::HostError));
        assert_eq!(
            effect_of("tcp_try_write_bytes"),
            Some(IntrinsicEffect::Network)
        );
        for pure in [
            "len",
            "assert",
            "panic",
            "check",
            "str_find",
            "parse_int",
            "time_parts",
            "hash_bytes",
            "size_of",
            "narrow",
        ] {
            assert_eq!(effect_of(pure), None, "'{pure}' is pure");
        }
    }

    /// Every host intrinsic is either classified or listed here as pure, so a
    /// new hook cannot slip into `fun` bodies unclassified.
    #[test]
    fn every_host_intrinsic_is_classified() {
        const PURE_HOST: &[&str] = &[
            "str_find",
            "str_find_from",
            "str_replace",
            "parse_int",
            "float_to_str",
            "time_parts",
            "time_from_parts",
        ];
        for entry in intrinsic_registry() {
            if entry.category != IntrinsicCategory::Host {
                continue;
            }
            assert_eq!(
                intrinsic_effect(entry).is_none(),
                PURE_HOST.contains(&entry.name),
                "host intrinsic '{}' must be classified as an effect or listed as pure",
                entry.name
            );
        }
    }
}
