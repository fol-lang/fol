//! What the linker has to know about each processor.

use super::object::Refusal;
use asma::target::{Arch, TargetSpec};

/// How the bytes at a place depend on the address of a symbol.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Form {
    /// The distance, in four bytes.
    Distance,
    /// The distance of a jump or call of AArch64, in words.
    Jump26,
    /// The distance between pages, for `adrp`.
    Pages,
    /// The place in its page, for `add`.
    InPage,
    /// The distance, in an `auipc` and the instruction behind it.
    Pair,
    /// The high part of the distance, for `auipc`.
    High,
    /// The low part of the distance from the `auipc` this many bytes before.
    Low(u64),
}

pub struct Machine {
    pub spec: TargetSpec,
    /// Its number in the header of an ELF file, and the flags there.
    pub number: u16,
    pub flags: u32,
    /// The largest page that its systems have.
    pub page: u64,
    /// The loader of its programs, for one that is not the building computer's.
    pub loader: &'static str,
    /// The relocation that puts the address of a function into the table.
    pub bind: u64,
    pub start: &'static str,
    pub at_fork: &'static str,
    /// The size of a jump to an imported function.
    pub jump: u64,
}

pub const X86_64: Machine = Machine {
    spec: TargetSpec::X86_64_LINUX_ELF,
    number: 62,
    flags: 0,
    page: 4096,
    loader: "/lib64/ld-linux-x86-64.so.2",
    bind: 6,
    start: include_str!("start.asm"),
    at_fork: include_str!("atfork.asm"),
    jump: 8,
};

pub const AARCH64: Machine = Machine {
    spec: TargetSpec::AARCH64_LINUX_ELF,
    number: 183,
    flags: 0,
    page: 65536,
    loader: "/lib/ld-linux-aarch64.so.1",
    bind: 1025,
    start: include_str!("start_aarch64.asm"),
    at_fork: include_str!("atfork_aarch64.asm"),
    jump: 16,
};

pub const RISCV64: Machine = Machine {
    spec: TargetSpec::RISCV64_ELF,
    number: 243,
    // Numbers are passed in registers of their own.
    flags: 4,
    page: 4096,
    loader: "/lib/ld-linux-riscv64-lp64d.so.1",
    bind: 2,
    start: include_str!("start_riscv64.asm"),
    at_fork: include_str!("atfork_riscv64.asm"),
    jump: 16,
};

impl Machine {
    /// The form of a relocation by its number.
    pub fn form(&self, kind: u32) -> Option<Form> {
        Some(match (self.spec.arch, kind) {
            (Arch::X86_64, 2 | 4) | (Arch::Aarch64, 261) | (Arch::Riscv64, 57) => Form::Distance,
            (Arch::Aarch64, 282 | 283) => Form::Jump26,
            (Arch::Aarch64, 275) => Form::Pages,
            (Arch::Aarch64, 277) => Form::InPage,
            (Arch::Riscv64, 18 | 19) => Form::Pair,
            (Arch::Riscv64, 23) => Form::High,
            (Arch::Riscv64, 24) => Form::Low(0),
            _ => return None,
        })
    }

    /// A jump at `address` to the function whose address lies in `slot`.
    pub fn jump_to(&self, address: u64, slot: u64) -> Vec<u8> {
        let words = |words: [u32; 4]| words.iter().flat_map(|word| word.to_le_bytes()).collect();
        match self.spec.arch {
            Arch::Aarch64 => {
                let pages = (slot >> 12).wrapping_sub(address >> 12) as u32;
                // adrp x16; ldr x17, [x16, #at]; br x17; brk
                let adrp = 0x9000_0010 | (pages & 3) << 29 | (pages >> 2 & 0x7ffff) << 5;
                let load = 0xf940_0211 | ((slot & 0xfff) as u32 / 8) << 10;
                words([adrp, load, 0xd61f_0220, 0xd420_0020])
            }
            Arch::Riscv64 => {
                let distance = slot.wrapping_sub(address) as u32;
                // auipc t3; ld t3, at(t3); jr t3; ebreak
                let high = 0xe17 | (distance.wrapping_add(0x800) & 0xffff_f000);
                let load = 0x000e_3e03 | distance << 20;
                words([high, load, 0x000e_0067, 0x0010_0073])
            }
            _ => {
                // jmp [rip + slot]; int3; int3
                let distance = slot.wrapping_sub(address + 6) as u32;
                let [a, b, c, d] = distance.to_le_bytes();
                vec![0xff, 0x25, a, b, c, d, 0xcc, 0xcc]
            }
        }
    }
}

impl Form {
    /// Writes an address into the bytes of a section, at a place whose own address
    /// is `place`.
    pub fn write(
        self,
        bytes: &mut [u8],
        at: usize,
        place: u64,
        target: u64,
    ) -> Result<(), Refusal> {
        const LARGE: &str = "the program is too large";
        let distance = target.wrapping_sub(place) as i64;
        let within = |bits: u32| {
            let most = 1_i64 << (bits - 1);
            (-most..most).contains(&distance).then_some(()).ok_or(LARGE)
        };
        let mut set = |at: usize, bits: u32| {
            let field = bytes.get_mut(at..at + 4);
            let field = field.ok_or("a relocation lies outside its section")?;
            let word = u32::from_le_bytes(field.try_into().expect("four bytes"));
            field.copy_from_slice(&(word | bits).to_le_bytes());
            Ok::<(), &str>(())
        };
        let high = |distance: i64| (distance as u32).wrapping_add(0x800) & 0xffff_f000;
        let low = |distance: i64| (distance as u32) << 20;
        match self {
            Self::Distance => {
                within(32)?;
                let field = bytes.get_mut(at..at + 4);
                let field = field.ok_or("a relocation lies outside its section")?;
                field.copy_from_slice(&(distance as u32).to_le_bytes());
            }
            Self::Jump26 => {
                within(28)?;
                set(at, (distance >> 2) as u32 & 0x03ff_ffff)?;
            }
            Self::Pages => {
                let pages = (target >> 12).wrapping_sub(place >> 12) as i64;
                if !(-(1 << 20)..1 << 20).contains(&pages) {
                    return Err(LARGE.to_string());
                }
                let pages = pages as u32;
                set(at, (pages & 3) << 29 | (pages >> 2 & 0x7ffff) << 5)?;
            }
            Self::InPage => set(at, (target & 0xfff) as u32 * 1024)?,
            Self::Pair => {
                within(32)?;
                set(at, high(distance))?;
                set(at + 4, low(distance))?;
            }
            Self::High => {
                within(32)?;
                set(at, high(distance))?;
            }
            Self::Low(before) => set(at, low(distance.wrapping_add(before as i64)))?,
        }
        Ok(())
    }
}
