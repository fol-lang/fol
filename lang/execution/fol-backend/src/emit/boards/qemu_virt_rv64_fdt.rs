const DRAM: usize = 0x8000_0000;
const DRAM_LAST: usize = DRAM + 512 * 1024 * 1024;
const IMAGE: core::ops::Range<u64> = 0x8020_0000..0x8028_0000;
pub(super) const FRAME_POOL: core::ops::Range<u64> = 0x8040_0000..0x8044_0000;
const HEADER: usize = 40;
const MAX_TREE: usize = 1024 * 1024;

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    len: usize,
}

impl Span {
    fn slice(self, start: usize, len: usize) -> Option<Self> {
        (start.checked_add(len)? <= self.len).then_some(Self {
            start: self.start + start,
            len,
        })
    }

    fn byte(self, at: usize) -> Option<u8> {
        let cell = self.slice(at, 1)?;
        Some(unsafe { core::ptr::read_volatile(cell.start as *const u8) })
    }

    fn word(self, at: usize) -> Option<u32> {
        let cell = self.slice(at, 4)?;
        let mut bytes = [0; 4];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = cell.byte(index)?;
        }
        Some(u32::from_be_bytes(bytes))
    }

    fn wide(self, at: usize) -> Option<u64> {
        Some((u64::from(self.word(at)?) << 32) | u64::from(self.word(at.checked_add(4)?)?))
    }

    fn name(self, from: usize) -> Option<Self> {
        let tail = self.slice(from, self.len.checked_sub(from)?)?;
        let mut len = 0;
        while tail.byte(len)? != 0 {
            len += 1;
        }
        tail.slice(0, len)
    }

    fn begins(self, prefix: &[u8]) -> bool {
        prefix
            .iter()
            .copied()
            .enumerate()
            .all(|(index, value)| self.byte(index) == Some(value))
    }

    fn is(self, name: &[u8]) -> bool {
        self.len == name.len() && self.begins(name)
    }
}

fn clear_of_kernel(start: u64, size: u64) -> bool {
    let Some(end) = start.checked_add(size) else {
        return false;
    };
    size == 0
        || [IMAGE, FRAME_POOL]
            .iter()
            .all(|range| end <= range.start || start >= range.end)
}

fn parse_tree(tree: Span) -> Option<()> {
    let structure = tree.word(8)? as usize;
    let strings = tree.word(12)? as usize;
    let reservations = tree.word(16)? as usize;
    let structure_len = tree.word(36)? as usize;
    if tree.word(20)? < 17
        || tree.word(24)? > 17
        || tree.word(28)? != 0
        || reservations < HEADER
        || reservations % 8 != 0
        || structure % 4 != 0
        || structure < reservations
        || structure.checked_add(structure_len)? > strings
    {
        return None;
    }
    let mut reserved = tree.slice(reservations, structure - reservations)?;
    loop {
        let address = reserved.wide(0)?;
        let length = reserved.wide(8)?;
        if address == 0 && length == 0 {
            break;
        }
        if !clear_of_kernel(address, length) {
            return None;
        }
        reserved = reserved.slice(16, reserved.len.checked_sub(16)?)?;
    }
    let strings = tree.slice(strings, tree.word(32)? as usize)?;
    let bytes = tree.slice(structure, structure_len)?;
    let mut cursor = 0usize;
    let mut depth = 0u32;
    let mut root = false;
    let mut parent = 0u8;
    let mut reservation_has_reg = false;
    let mut cpu_count = 0;
    let mut address_cells = None;
    let mut size_cells = None;
    let mut timer_freq = None;
    let mut mem_limit = None;
    loop {
        let tag = bytes.word(cursor)?;
        cursor += 4;
        match tag {
            1 => {
                let name = bytes.name(cursor)?;
                cursor = (cursor + name.len + 4) & !3;
                depth += 1;
                match depth {
                    1 if !root && name.len == 0 => root = true,
                    1 => return None,
                    2 => {
                        parent = if name.begins(b"memory@") {
                            1
                        } else if name.is(b"cpus") {
                            2
                        } else if name.is(b"reserved-memory") {
                            3
                        } else {
                            0
                        }
                    }
                    3 if parent == 2 && name.begins(b"cpu@") => cpu_count += 1,
                    3 if parent == 3 => reservation_has_reg = false,
                    _ => {}
                }
            }
            2 => {
                if depth == 0 || (depth == 3 && parent == 3 && !reservation_has_reg) {
                    return None;
                }
                depth -= 1;
            }
            3 if depth > 0 => {
                let len = bytes.word(cursor)? as usize;
                let key = strings.name(bytes.word(cursor + 4)? as usize)?;
                let value = bytes.slice(cursor + 8, len)?;
                cursor = (cursor + 8 + len + 3) & !3;
                if depth == 1 && key.is(b"#address-cells") {
                    if address_cells.replace(value.word(0)?).is_some() {
                        return None;
                    }
                } else if depth == 1 && key.is(b"#size-cells") {
                    if size_cells.replace(value.word(0)?).is_some() {
                        return None;
                    }
                } else if depth == 2 && parent == 1 && key.is(b"reg") {
                    let address = value.wide(0)?;
                    let end = address.checked_add(value.wide(8)?)?;
                    if len != 16
                        || address != DRAM as u64
                        || end > DRAM_LAST as u64
                        || end < FRAME_POOL.end
                        || mem_limit.replace(end).is_some()
                    {
                        return None;
                    }
                } else if depth == 2 && parent == 2 && key.is(b"timebase-frequency") {
                    if len != 4 || timer_freq.replace(value.word(0)?).is_some() {
                        return None;
                    }
                } else if depth == 2 && parent == 3 {
                    if key.is(b"#address-cells") || key.is(b"#size-cells") {
                        if value.word(0)? != 2 {
                            return None;
                        }
                    } else if key.is(b"ranges") && len != 0 {
                        return None;
                    }
                } else if depth == 3 && parent == 3 && key.is(b"reg") {
                    if len == 0 || len % 16 != 0 || reservation_has_reg {
                        return None;
                    }
                    for at in (0..len).step_by(16) {
                        if !clear_of_kernel(value.wide(at)?, value.wide(at + 8)?) {
                            return None;
                        }
                    }
                    reservation_has_reg = true;
                }
            }
            4 => {}
            9 if depth == 0 && root => break,
            _ => return None,
        }
    }
    let tree_end = (tree.start + tree.len) as u64;
    if address_cells != Some(2)
        || size_cells != Some(2)
        || cpu_count != 1
        || timer_freq != Some(10_000_000)
        || tree_end > mem_limit?
    {
        return None;
    }
    Some(())
}

pub(crate) fn validate(address: usize) -> bool {
    let inspect = || -> Option<()> {
        if address % 8 != 0 || !(FRAME_POOL.end as usize..=DRAM_LAST - HEADER).contains(&address) {
            return None;
        }
        let header = Span {
            start: address,
            len: HEADER,
        };
        let total = header.word(4)? as usize;
        if header.word(0)? != 0xd00d_feed
            || !(HEADER..=MAX_TREE).contains(&total)
            || address.checked_add(total)? > DRAM_LAST
        {
            return None;
        }
        parse_tree(Span {
            start: address,
            len: total,
        })
    };
    inspect().is_some()
}
