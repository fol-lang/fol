//! Runtime CPU feature probing helpers used by feature-gated `asm` dispatch.

#[cfg(all(target_arch = "riscv64", target_os = "linux"))]
use std::sync::atomic::{AtomicU64, Ordering};

const BIT_V: u64 = 1 << 0;
const BIT_ZBA: u64 = 1 << 1;
const BIT_ZBB: u64 = 1 << 2;
const BIT_ZBC: u64 = 1 << 3;
const BIT_ZBS: u64 = 1 << 4;
const BIT_ZKNH: u64 = 1 << 5;
const BIT_ZKNE: u64 = 1 << 6;
const BIT_ZKND: u64 = 1 << 7;
const BIT_INIT: u64 = 1 << 63;

// Linux `arch/riscv/include/uapi/asm/hwprobe.h` constants.
const HWPROBE_IMA_V: u64 = 1 << 2;
const HWPROBE_EXT_ZBA: u64 = 1 << 3;
const HWPROBE_EXT_ZBB: u64 = 1 << 4;
const HWPROBE_EXT_ZBS: u64 = 1 << 5;
const HWPROBE_EXT_ZKND: u64 = 1 << 11;
const HWPROBE_EXT_ZKNE: u64 = 1 << 12;
const HWPROBE_EXT_ZKNH: u64 = 1 << 13;
const HWPROBE_EXT_ZBC: u64 = 1 << 14;

const AT_HWCAP: u64 = 16;
const HWCAP_ISA_V: u64 = 1 << (b'V' - b'A');

fn feature_bit(feature: &str) -> u64 {
    match feature {
        "v" => BIT_V,
        "zba" => BIT_ZBA,
        "zbb" => BIT_ZBB,
        "zbc" => BIT_ZBC,
        "zbs" => BIT_ZBS,
        "zknh" => BIT_ZKNH,
        "zkne" => BIT_ZKNE,
        "zknd" => BIT_ZKND,
        _ => 0,
    }
}

fn decode_hwprobe_ima_ext_0(val: u64) -> u64 {
    let mut mask = 0u64;
    if (val & HWPROBE_IMA_V) != 0 {
        mask |= BIT_V;
    }
    if (val & HWPROBE_EXT_ZBA) != 0 {
        mask |= BIT_ZBA;
    }
    if (val & HWPROBE_EXT_ZBB) != 0 {
        mask |= BIT_ZBB;
    }
    if (val & HWPROBE_EXT_ZBC) != 0 {
        mask |= BIT_ZBC;
    }
    if (val & HWPROBE_EXT_ZBS) != 0 {
        mask |= BIT_ZBS;
    }
    if (val & HWPROBE_EXT_ZKND) != 0 {
        mask |= BIT_ZKND;
    }
    if (val & HWPROBE_EXT_ZKNE) != 0 {
        mask |= BIT_ZKNE;
    }
    if (val & HWPROBE_EXT_ZKNH) != 0 {
        mask |= BIT_ZKNH;
    }
    mask
}

fn parse_auxv_hwcap(bytes: &[u8]) -> Option<u64> {
    for chunk in bytes.chunks_exact(16) {
        let key = u64::from_ne_bytes(chunk[0..8].try_into().ok()?);
        let val = u64::from_ne_bytes(chunk[8..16].try_into().ok()?);
        if key == 0 {
            break;
        }
        if key == AT_HWCAP {
            return Some(val);
        }
    }
    None
}

#[cfg(all(target_arch = "riscv64", target_os = "linux"))]
fn probe_riscv_linux_mask() -> u64 {
    #[repr(C)]
    struct RiscvHwprobe {
        key: i64,
        value: u64,
    }
    const SYS_RISCV_HWPROBE: usize = 258;
    const RISCV_HWPROBE_KEY_IMA_EXT_0: i64 = 4;

    let mut pair = RiscvHwprobe {
        key: RISCV_HWPROBE_KEY_IMA_EXT_0,
        value: 0,
    };
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "ecall",
            in("a7") SYS_RISCV_HWPROBE,
            in("a0") &mut pair as *mut RiscvHwprobe,
            in("a1") 1usize,
            in("a2") 0usize,
            in("a3") 0usize,
            in("a4") 0usize,
            lateout("a0") ret,
            options(nostack),
        );
    }
    let hwprobe_ok = ret == 0 && pair.key == RISCV_HWPROBE_KEY_IMA_EXT_0;
    let mut mask = if hwprobe_ok {
        decode_hwprobe_ima_ext_0(pair.value)
    } else {
        0
    };
    if !hwprobe_ok && (mask & BIT_V) == 0 {
        if let Ok(auxv) = std::fs::read("/proc/self/auxv") {
            if let Some(hwcap) = parse_auxv_hwcap(&auxv) {
                if (hwcap & HWCAP_ISA_V) != 0 {
                    mask |= BIT_V;
                }
            }
        }
    }
    mask | BIT_INIT
}

/// Returns true when the current RISC-V 64 Linux CPU reports `feature` at runtime.
#[inline]
pub fn riscv_has_feature(feature: &str) -> bool {
    let bit = feature_bit(feature);
    if bit == 0 {
        return false;
    }
    #[cfg(all(target_arch = "riscv64", target_os = "linux"))]
    {
        static MASK: AtomicU64 = AtomicU64::new(0);
        let mut cached = MASK.load(Ordering::Relaxed);
        if cached == 0 {
            cached = probe_riscv_linux_mask();
            MASK.store(cached, Ordering::Relaxed);
        }
        (cached & bit) != 0
    }
    #[cfg(not(all(target_arch = "riscv64", target_os = "linux")))]
    {
        let _ = (
            BIT_INIT,
            HWCAP_ISA_V,
            decode_hwprobe_ima_ext_0,
            parse_auxv_hwcap,
        );
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_linux_riscv_hwprobe_ima_ext_0_bits() {
        let mask = decode_hwprobe_ima_ext_0(HWPROBE_IMA_V | HWPROBE_EXT_ZBC | HWPROBE_EXT_ZBB);
        assert_ne!(mask & feature_bit("v"), 0);
        assert_ne!(mask & feature_bit("zbc"), 0);
        assert_ne!(mask & feature_bit("zbb"), 0);
        assert_eq!(mask & feature_bit("zba"), 0);
        assert_eq!(feature_bit("unknown"), 0);
    }

    #[test]
    fn parses_at_hwcap_from_auxv_bytes() {
        let mut auxv = Vec::new();
        auxv.extend_from_slice(&6u64.to_ne_bytes());
        auxv.extend_from_slice(&4096u64.to_ne_bytes());
        auxv.extend_from_slice(&AT_HWCAP.to_ne_bytes());
        auxv.extend_from_slice(&HWCAP_ISA_V.to_ne_bytes());
        auxv.extend_from_slice(&0u64.to_ne_bytes());
        auxv.extend_from_slice(&0u64.to_ne_bytes());
        assert_eq!(parse_auxv_hwcap(&auxv), Some(HWCAP_ISA_V));
    }
}
