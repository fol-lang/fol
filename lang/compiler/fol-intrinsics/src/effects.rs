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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{intrinsic_by_canonical_name, intrinsic_registry, IntrinsicCategory};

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
