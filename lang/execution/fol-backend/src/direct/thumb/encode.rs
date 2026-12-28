//! Encodes Thumb-2 instructions and lays out functions with short branches.

pub(crate) type Reg = u8;

pub(crate) const R0: Reg = 0;
pub(crate) const R1: Reg = 1;
pub(crate) const R2: Reg = 2;
pub(crate) const R3: Reg = 3;
pub(crate) const R12: Reg = 12;
pub(crate) const SP: Reg = 13;
pub(crate) const LR: Reg = 14;
pub(crate) const PC: Reg = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cond {
    Eq = 0,
    Ne = 1,
    Hs = 2,
    Lo = 3,
    Hi = 8,
    Ls = 9,
    Ge = 10,
    Lt = 11,
    Gt = 12,
    Le = 13,
}

impl Cond {
    pub fn inverted(self) -> Self {
        match self {
            Self::Eq => Self::Ne,
            Self::Ne => Self::Eq,
            Self::Hs => Self::Lo,
            Self::Lo => Self::Hs,
            Self::Hi => Self::Ls,
            Self::Ls => Self::Hi,
            Self::Ge => Self::Lt,
            Self::Lt => Self::Ge,
            Self::Gt => Self::Le,
            Self::Le => Self::Gt,
        }
    }
}

/// Data processing operations by their Thumb-2 number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    And = 0,
    Bic = 1,
    Orr = 2,
    Eor = 4,
    Add = 8,
    Adc = 10,
    Sbc = 11,
    Sub = 13,
    Rsb = 14,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shift {
    Lsl = 0,
    Lsr = 1,
    Asr = 2,
}

/// The width and extension of a memory access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Word,
    Half,
    Byte,
    SignedHalf,
    SignedByte,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Label(pub u32);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    Code(u32, bool),
    Label(Label),
    Branch(Option<Cond>, Label),
    Call(String),
    Address(Reg, String),
    Word(String),
    Align,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RelocationKind {
    Call,
    MoveLow,
    MoveHigh,
    Word,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Relocation {
    pub offset: u32,
    pub kind: RelocationKind,
    pub symbol: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Assembled {
    pub name: String,
    pub bytes: Vec<u8>,
    pub relocations: Vec<Relocation>,
}

/// The instructions of one function.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Code {
    items: Vec<Item>,
    labels: u32,
}

/// The twelve encoded bits of a constant that data processing can hold.
pub(crate) fn expandable(value: u32) -> Option<u32> {
    let byte = value & 0xff;
    if value == byte {
        return Some(byte);
    }
    if value == byte | byte << 16 {
        return Some(0x100 | byte);
    }
    if value == byte * 0x0101_0101 {
        return Some(0x300 | byte);
    }
    let second = value >> 8 & 0xff;
    if value == second << 8 | second << 24 {
        return Some(0x200 | second);
    }
    let rotation = value.leading_zeros() + 8;
    let rotated = value.rotate_left(rotation);
    (rotated <= 0xff && rotation < 32).then_some(rotation << 7 | rotated & 0x7f)
}

/// Splits twelve immediate bits over the two halves of an instruction.
fn split(value: u32) -> u32 {
    (value >> 11 & 1) << 26 | (value >> 8 & 7) << 12 | value & 0xff
}

impl Code {
    /// Empty code whose new labels differ from the ones used here.
    pub fn sibling(&self) -> Code {
        Code {
            items: Vec::new(),
            labels: self.labels,
        }
    }

    pub fn append(&mut self, other: Code) {
        self.items.extend(other.items);
        self.labels = self.labels.max(other.labels);
    }

    pub fn fresh(&mut self) -> Label {
        self.labels += 1;
        Label(self.labels)
    }

    pub fn place(&mut self, label: Label) {
        self.items.push(Item::Label(label));
    }

    pub fn narrow(&mut self, half: u32) {
        self.items.push(Item::Code(half, false));
    }

    pub fn wide(&mut self, word: u32) {
        self.items.push(Item::Code(word, true));
    }

    pub fn branch(&mut self, target: Label) {
        self.items.push(Item::Branch(None, target));
    }

    pub fn branch_if(&mut self, cond: Cond, target: Label) {
        self.items.push(Item::Branch(Some(cond), target));
    }

    pub fn call(&mut self, symbol: impl Into<String>) {
        self.items.push(Item::Call(symbol.into()));
    }

    pub fn call_register(&mut self, target: Reg) {
        self.narrow(0x4780 | u32::from(target) << 3);
    }

    pub fn return_to(&mut self, target: Reg) {
        self.narrow(0x4700 | u32::from(target) << 3);
    }

    pub fn address(&mut self, target: Reg, symbol: impl Into<String>) {
        self.items.push(Item::Address(target, symbol.into()));
    }

    pub fn word(&mut self, symbol: impl Into<String>) {
        self.items.push(Item::Align);
        self.items.push(Item::Word(symbol.into()));
    }

    pub fn trap(&mut self) {
        self.narrow(0xde00);
    }

    pub fn mov(&mut self, target: Reg, source: Reg) {
        if target != source {
            let (target, source) = (u32::from(target), u32::from(source));
            self.narrow(0x4600 | (target & 8) << 4 | source << 3 | target & 7);
        }
    }

    /// Loads a constant. The flags are kept.
    pub fn constant(&mut self, target: Reg, value: u32) {
        let place = u32::from(target) << 8;
        if let Some(bits) = expandable(value) {
            self.wide(0xf04f_0000 | place | split(bits));
        } else if let Some(bits) = expandable(!value) {
            self.wide(0xf06f_0000 | place | split(bits));
        } else {
            self.move_half(target, value & 0xffff, false);
            if value > 0xffff {
                self.move_half(target, value >> 16, true);
            }
        }
    }

    /// Loads a constant and may change the flags.
    pub fn constant_any(&mut self, target: Reg, value: u32) {
        if target < 8 && value < 256 {
            self.narrow(0x2000 | u32::from(target) << 8 | value);
        } else {
            self.constant(target, value);
        }
    }

    fn move_half(&mut self, target: Reg, value: u32, high: bool) {
        self.wide(half_move(target, value, high));
    }

    /// Computes `left op right`. The flags change in an unspecified way.
    pub fn op(&mut self, op: Op, target: Reg, left: Reg, right: Reg) {
        let low = target < 8 && left < 8 && right < 8;
        let (t, l, r) = (u32::from(target), u32::from(left), u32::from(right));
        match op {
            Op::Add if low => return self.narrow(0x1800 | r << 6 | l << 3 | t),
            Op::Sub if low => return self.narrow(0x1a00 | r << 6 | l << 3 | t),
            Op::Add if target == left && target != SP => {
                return self.narrow(0x4400 | (t & 8) << 4 | r << 3 | t & 7)
            }
            _ => {}
        }
        let number = match op {
            Op::And => Some(0),
            Op::Eor => Some(1),
            Op::Orr => Some(12),
            Op::Bic => Some(14),
            _ => None,
        };
        if let (Some(number), true) = (number, low) {
            if target == left {
                return self.narrow(0x4000 | number << 6 | r << 3 | t);
            }
            if target == right && op != Op::Bic {
                return self.narrow(0x4000 | number << 6 | l << 3 | t);
            }
        }
        self.register_op(op, false, target, left, right);
    }

    /// Computes `left op right` and sets the flags from it.
    pub fn op_flags(&mut self, op: Op, target: Reg, left: Reg, right: Reg) {
        let low = target < 8 && left < 8 && right < 8;
        let (t, l, r) = (u32::from(target), u32::from(left), u32::from(right));
        match op {
            Op::Add if low => self.narrow(0x1800 | r << 6 | l << 3 | t),
            Op::Sub if low => self.narrow(0x1a00 | r << 6 | l << 3 | t),
            Op::Adc if low && target == left => self.narrow(0x4140 | r << 3 | t),
            Op::Sbc if low && target == left => self.narrow(0x4180 | r << 3 | t),
            Op::Orr if low && target == left => self.narrow(0x4300 | r << 3 | t),
            _ => self.register_op(op, true, target, left, right),
        }
    }

    /// Computes `left op right` and keeps the flags.
    pub fn op_wide(&mut self, op: Op, target: Reg, left: Reg, right: Reg) {
        self.register_op(op, false, target, left, right);
    }

    fn register_op(&mut self, op: Op, flags: bool, target: Reg, left: Reg, right: Reg) {
        self.wide(
            0xea00_0000
                | (op as u32) << 21
                | u32::from(flags) << 20
                | u32::from(left) << 16
                | u32::from(target) << 8
                | u32::from(right),
        );
    }

    /// Computes `left op (right shifted)`, setting the flags when asked.
    pub fn op_shifted(
        &mut self,
        op: Op,
        flags: bool,
        target: Reg,
        left: Reg,
        right: Reg,
        shift: (Shift, u32),
    ) {
        let (kind, amount) = shift;
        self.wide(
            0xea00_0000
                | (op as u32) << 21
                | u32::from(flags) << 20
                | u32::from(left) << 16
                | (amount >> 2 & 7) << 12
                | u32::from(target) << 8
                | (amount & 3) << 6
                | (kind as u32) << 4
                | u32::from(right),
        );
    }

    /// Whether an operation can take a value as part of its instruction.
    pub fn holds(op: Op, value: u32) -> bool {
        expandable(value).is_some()
            || match op {
                Op::Add | Op::Sub => value < 4096 || expandable(value.wrapping_neg()).is_some(),
                Op::And => expandable(!value).is_some(),
                _ => false,
            }
    }

    /// Computes `left op value` when the value can be encoded.
    pub fn op_constant(&mut self, op: Op, flags: bool, target: Reg, left: Reg, value: u32) -> bool {
        let (t, l) = (u32::from(target), u32::from(left));
        if target == left && target < 8 && value < 256 {
            match op {
                Op::Add => {
                    self.narrow(0x3000 | t << 8 | value);
                    return true;
                }
                Op::Sub => {
                    self.narrow(0x3800 | t << 8 | value);
                    return true;
                }
                _ => {}
            }
        }
        if target < 8 && left < 8 && value < 8 && matches!(op, Op::Add | Op::Sub) {
            let kind = if op == Op::Add { 0x1c00 } else { 0x1e00 };
            self.narrow(kind | value << 6 | l << 3 | t);
            return true;
        }
        let Some(bits) = expandable(value) else {
            if !flags && value < 4096 && matches!(op, Op::Add | Op::Sub) {
                let distance = value as i32;
                self.offset(
                    target,
                    left,
                    if op == Op::Add { distance } else { -distance },
                );
                return true;
            }
            let opposite = match op {
                Op::And => (Op::Bic, !value),
                Op::Add if !flags => (Op::Sub, value.wrapping_neg()),
                Op::Sub if !flags => (Op::Add, value.wrapping_neg()),
                _ => return false,
            };
            return expandable(opposite.1).is_some()
                && self.op_constant(opposite.0, flags, target, left, opposite.1);
        };
        self.wide(
            0xf000_0000
                | (op as u32) << 21
                | u32::from(flags) << 20
                | l << 16
                | t << 8
                | split(bits),
        );
        true
    }

    /// Adds a constant below 4096, or subtracts it, and keeps the flags.
    pub fn offset(&mut self, target: Reg, base: Reg, distance: i32) {
        let base_word = if distance < 0 {
            0xf2a0_0000
        } else {
            0xf200_0000
        };
        if distance == 0 {
            return self.mov(target, base);
        }
        self.wide(
            base_word
                | u32::from(base) << 16
                | u32::from(target) << 8
                | split(distance.unsigned_abs()),
        );
    }

    pub fn compare(&mut self, left: Reg, right: Reg) {
        let (l, r) = (u32::from(left), u32::from(right));
        if left < 8 && right < 8 {
            return self.narrow(0x4280 | r << 3 | l);
        }
        self.narrow(0x4500 | (l & 8) << 4 | r << 3 | l & 7);
    }

    /// Compares with a constant when it can be encoded.
    pub fn compare_constant(&mut self, left: Reg, value: u32) -> bool {
        if left < 8 && value < 256 {
            self.narrow(0x2800 | u32::from(left) << 8 | value);
            return true;
        }
        self.op_constant(Op::Sub, true, PC, left, value)
    }

    pub fn shift(&mut self, kind: Shift, target: Reg, source: Reg, amount: u32) {
        if amount == 0 {
            return self.mov(target, source);
        }
        let (t, s) = (u32::from(target), u32::from(source));
        if target < 8 && source < 8 {
            return self.narrow((kind as u32) << 11 | amount << 6 | s << 3 | t);
        }
        self.wide(
            0xea4f_0000
                | (amount >> 2 & 7) << 12
                | t << 8
                | (amount & 3) << 6
                | (kind as u32) << 4
                | s,
        );
    }

    /// Shifts by the low byte of a register; 32 and more give zero or signs.
    pub fn shift_by(&mut self, kind: Shift, target: Reg, source: Reg, amount: Reg) {
        self.wide(
            0xfa00_f000
                | (kind as u32) << 21
                | u32::from(source) << 16
                | u32::from(target) << 8
                | u32::from(amount),
        );
    }

    pub fn multiply(&mut self, target: Reg, left: Reg, right: Reg) {
        self.multiply_add(target, left, right, PC);
    }

    /// Computes `left * right + addend`.
    pub fn multiply_add(&mut self, target: Reg, left: Reg, right: Reg, addend: Reg) {
        self.wide(
            0xfb00_0000
                | u32::from(left) << 16
                | u32::from(addend) << 12
                | u32::from(target) << 8
                | u32::from(right),
        );
    }

    pub fn multiply_long(&mut self, low: Reg, high: Reg, left: Reg, right: Reg) {
        self.wide(
            0xfba0_0000
                | u32::from(left) << 16
                | u32::from(low) << 12
                | u32::from(high) << 8
                | u32::from(right),
        );
    }

    pub fn divide(&mut self, target: Reg, left: Reg, right: Reg) {
        self.wide(0xfbb0_f0f0 | u32::from(left) << 16 | u32::from(target) << 8 | u32::from(right));
    }

    pub fn divide_signed(&mut self, target: Reg, left: Reg, right: Reg) {
        self.wide(0xfb90_f0f0 | u32::from(left) << 16 | u32::from(target) << 8 | u32::from(right));
    }

    /// Computes `from - left * right`.
    pub fn multiply_subtract(&mut self, target: Reg, left: Reg, right: Reg, from: Reg) {
        self.wide(
            0xfb00_0010
                | u32::from(left) << 16
                | u32::from(from) << 12
                | u32::from(target) << 8
                | u32::from(right),
        );
    }

    pub fn rotate_right(&mut self, target: Reg, source: Reg, amount: Reg) {
        self.wide(
            0xfa60_f000 | u32::from(source) << 16 | u32::from(target) << 8 | u32::from(amount),
        );
    }

    /// Extends the sign of the lowest byte, or of the lowest two.
    pub fn extend_sign(&mut self, target: Reg, source: Reg, is_byte: bool) {
        let kind = if is_byte { 0xfa4f_f080 } else { 0xfa0f_f080 };
        self.wide(kind | u32::from(target) << 8 | u32::from(source));
    }

    pub fn leading_zeros(&mut self, target: Reg, source: Reg) {
        let source = u32::from(source);
        self.wide(0xfab0_f080 | source << 16 | u32::from(target) << 8 | source);
    }

    pub fn reverse_bytes(&mut self, target: Reg, source: Reg) {
        let source = u32::from(source);
        self.wide(0xfa90_f080 | source << 16 | u32::from(target) << 8 | source);
    }

    pub fn reverse_bits(&mut self, target: Reg, source: Reg) {
        let source = u32::from(source);
        self.wide(0xfa90_f0a0 | source << 16 | u32::from(target) << 8 | source);
    }

    /// Loads a word and watches its address for the next exclusive store.
    pub fn load_exclusive(&mut self, target: Reg, base: Reg) {
        self.wide(0xe850_0f00 | u32::from(base) << 16 | u32::from(target) << 12);
    }

    /// Stores a word if its address was not written since the exclusive load,
    /// and sets `failed` to 1 otherwise.
    pub fn store_exclusive(&mut self, failed: Reg, source: Reg, base: Reg) {
        let (failed, source) = (u32::from(failed), u32::from(source));
        self.wide(0xe840_0000 | u32::from(base) << 16 | source << 12 | failed << 8);
    }

    /// Completes the memory accesses before it first.
    pub fn barrier(&mut self) {
        self.wide(0xf3bf_8f5f);
    }

    /// Loads from an address with an offset below 4096.
    pub fn load(&mut self, access: Access, target: Reg, base: Reg, offset: u32) {
        let (narrow, scale, wide) = match access {
            Access::Word => (Some(0x6800), 4, 0xf8d0_0000),
            Access::Half => (Some(0x8800), 2, 0xf8b0_0000),
            Access::Byte => (Some(0x7800), 1, 0xf890_0000),
            Access::SignedHalf => (None, 2, 0xf9b0_0000),
            Access::SignedByte => (None, 1, 0xf990_0000),
        };
        self.memory(narrow, scale, wide, target, base, offset);
    }

    /// Stores to an address with an offset below 4096.
    pub fn store(&mut self, access: Access, source: Reg, base: Reg, offset: u32) {
        let (narrow, scale, wide) = match access {
            Access::Word => (0x6000, 4, 0xf8c0_0000),
            Access::Half | Access::SignedHalf => (0x8000, 2, 0xf8a0_0000),
            Access::Byte | Access::SignedByte => (0x7000, 1, 0xf880_0000),
        };
        self.memory(Some(narrow), scale, wide, source, base, offset);
    }

    fn memory(
        &mut self,
        narrow: Option<u32>,
        scale: u32,
        wide: u32,
        value: Reg,
        base: Reg,
        offset: u32,
    ) {
        let (v, b) = (u32::from(value), u32::from(base));
        let steps = offset / scale;
        if let Some(narrow) = narrow {
            if value < 8 && base < 8 && offset % scale == 0 && steps < 32 {
                return self.narrow(narrow | steps << 6 | b << 3 | v);
            }
            if value < 8 && base == SP && scale == 4 && offset % 4 == 0 && steps < 256 {
                let word = 0x9000 | (narrow & 0x0800) | v << 8 | steps;
                return self.narrow(word);
            }
        }
        debug_assert!(offset < 4096);
        self.wide(wide | b << 16 | v << 12 | offset);
    }

    pub fn push(&mut self, registers: &[Reg]) {
        let list: u32 = registers.iter().map(|&reg| 1 << reg).sum();
        if list & !0x40ff == 0 {
            self.narrow(0xb400 | list & 0xff | (list >> 14 & 1) << 8);
        } else {
            self.wide(0xe92d_0000 | list);
        }
    }

    /// Loads the word at `base + index * 4`.
    pub fn load_indexed(&mut self, target: Reg, base: Reg, index: Reg) {
        self.wide(0xf850_0020 | u32::from(base) << 16 | u32::from(target) << 12 | u32::from(index));
    }

    /// Moves the stack pointer by a multiple of four bytes, using r12 for
    /// distances that do not fit in an instruction.
    pub fn move_stack(&mut self, distance: i32) {
        let size = distance.unsigned_abs();
        if size == 0 {
        } else if size <= 508 {
            self.narrow(0xb000 | u32::from(distance < 0) << 7 | (size / 4));
        } else if size < 4096 {
            self.offset(SP, SP, distance);
        } else {
            self.constant(R12, size);
            if distance < 0 {
                self.register_op(Op::Sub, false, SP, SP, R12);
            } else {
                self.narrow(0x4485 | u32::from(R12) << 3);
            }
        }
    }

    pub fn pop(&mut self, registers: &[Reg]) {
        let list: u32 = registers.iter().map(|&reg| 1 << reg).sum();
        if list & !0x80ff == 0 {
            self.narrow(0xbc00 | list & 0xff | (list >> 15 & 1) << 8);
        } else {
            self.wide(0xe8bd_0000 | list);
        }
    }

    /// Makes the next instruction depend on `cond`.
    pub fn when(&mut self, cond: Cond) {
        self.narrow(0xbf08 | (cond as u32) << 4);
    }

    /// Sets a register to one when `cond` holds and to zero otherwise.
    pub fn truth(&mut self, target: Reg, cond: Cond) {
        let bits = cond as u32;
        self.narrow(0xbf04 | bits << 4 | (!bits & 1) << 3);
        for value in [1, 0] {
            if target < 8 {
                self.narrow(0x2000 | u32::from(target) << 8 | value);
            } else {
                self.wide(0xf04f_0000 | u32::from(target) << 8 | value);
            }
        }
    }

    /// Lays the function out, giving each branch the shortest form that
    /// reaches and dropping branches to the next instruction.
    pub fn assemble(self, name: impl Into<String>) -> Result<Assembled, String> {
        let name = name.into();
        let mut sizes: Vec<u32> = self
            .items
            .iter()
            .map(|item| match item {
                Item::Code(_, false) => 2,
                Item::Code(_, true) | Item::Call(_) | Item::Word(_) => 4,
                Item::Address(..) => 8,
                Item::Label(_) | Item::Branch(..) | Item::Align => 0,
            })
            .collect();
        let mut targets = vec![None; self.labels as usize + 1];
        let mut offsets = vec![0u32; sizes.len()];
        loop {
            let mut at = 0;
            for (index, item) in self.items.iter().enumerate() {
                if *item == Item::Align {
                    sizes[index] = at % 4;
                }
                offsets[index] = at;
                if let Item::Label(label) = item {
                    targets[label.0 as usize] = Some(at);
                }
                at += sizes[index];
            }
            let mut grown = false;
            for (index, item) in self.items.iter().enumerate() {
                let Item::Branch(cond, label) = item else {
                    continue;
                };
                let target = targets[label.0 as usize]
                    .ok_or_else(|| format!("a branch in '{name}' has no target"))?;
                let after = offsets[index] + sizes[index];
                let distance = i64::from(target) - i64::from(offsets[index]) - 4;
                let reach = if cond.is_some() { 254 } else { 2046 };
                let needed = if target == after && sizes[index] == 0 {
                    0
                } else if (-reach - 2..=reach).contains(&distance) {
                    2
                } else {
                    4
                };
                if needed > sizes[index] {
                    sizes[index] = needed;
                    grown = true;
                }
            }
            if !grown {
                break;
            }
        }

        let mut bytes = Vec::new();
        let mut relocations = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            let offset = offsets[index];
            let relocate = |kind, symbol: &String| Relocation {
                offset,
                kind,
                symbol: symbol.clone(),
            };
            match item {
                Item::Code(half, false) => put_half(&mut bytes, *half),
                Item::Code(word, true) => put_word(&mut bytes, *word),
                Item::Label(_) => {}
                Item::Align => {
                    if sizes[index] == 2 {
                        put_half(&mut bytes, 0xbf00);
                    }
                }
                Item::Call(symbol) => {
                    relocations.push(relocate(RelocationKind::Call, symbol));
                    put_word(&mut bytes, 0xf7ff_fffe);
                }
                Item::Address(target, symbol) => {
                    relocations.push(relocate(RelocationKind::MoveLow, symbol));
                    relocations.push(Relocation {
                        offset: offset + 4,
                        ..relocate(RelocationKind::MoveHigh, symbol)
                    });
                    put_word(&mut bytes, half_move(*target, 0, false));
                    put_word(&mut bytes, half_move(*target, 0, true));
                }
                Item::Word(symbol) => {
                    relocations.push(relocate(RelocationKind::Word, symbol));
                    bytes.extend_from_slice(&[0; 4]);
                }
                Item::Branch(cond, label) => {
                    let target = targets[label.0 as usize].unwrap_or(offset);
                    let distance = target.wrapping_sub(offset).wrapping_sub(4) as i32;
                    match (sizes[index], cond) {
                        (0, _) => {}
                        (2, Some(cond)) => put_half(
                            &mut bytes,
                            0xd000 | (*cond as u32) << 8 | (distance >> 1) as u32 & 0xff,
                        ),
                        (2, None) => put_half(&mut bytes, 0xe000 | (distance >> 1) as u32 & 0x7ff),
                        (_, Some(cond)) => {
                            if !(-(1 << 20)..1 << 20).contains(&distance) {
                                return Err(format!("'{name}' is too large"));
                            }
                            put_word(&mut bytes, far_condition(*cond, distance));
                        }
                        (_, None) => {
                            put_word(&mut bytes, 0xf000_9000 | far_bits(distance));
                        }
                    }
                }
            }
        }
        Ok(Assembled {
            name,
            bytes,
            relocations,
        })
    }
}

fn put_half(bytes: &mut Vec<u8>, half: u32) {
    bytes.extend_from_slice(&(half as u16).to_le_bytes());
}

pub(super) fn put_word(bytes: &mut Vec<u8>, word: u32) {
    put_half(bytes, word >> 16);
    put_half(bytes, word);
}

/// The `movw` or `movt` that puts sixteen bits into half of a register.
pub(super) fn half_move(target: Reg, value: u32, high: bool) -> u32 {
    let word = if high { 0xf2c0_0000 } else { 0xf240_0000 };
    word | u32::from(target) << 8 | (value >> 12 & 15) << 16 | split(value & 0xfff)
}

/// The distance bits that unconditional branches and calls share.
pub(super) fn far_bits(distance: i32) -> u32 {
    let bits = distance as u32;
    let sign = bits >> 31;
    let first = !(bits >> 23 ^ sign) & 1;
    let second = !(bits >> 22 ^ sign) & 1;
    sign << 26 | (bits >> 12 & 0x3ff) << 16 | first << 13 | second << 11 | bits >> 1 & 0x7ff
}

fn far_condition(cond: Cond, distance: i32) -> u32 {
    let bits = distance as u32;
    0xf000_8000
        | (bits >> 31) << 26
        | (cond as u32) << 22
        | (bits >> 12 & 0x3f) << 16
        | (bits >> 18 & 1) << 13
        | (bits >> 19 & 1) << 11
        | bits >> 1 & 0x7ff
}

impl Assembled {
    /// Fills in the addresses of this function's symbols, with the function
    /// itself at `address`.
    pub fn relocate(
        &mut self,
        address: u32,
        resolve: impl Fn(&str) -> Option<u32>,
    ) -> Result<(), String> {
        for relocation in &self.relocations {
            let target = resolve(&relocation.symbol)
                .ok_or_else(|| format!("'{}' is not defined", relocation.symbol))?;
            let at = relocation.offset as usize;
            let field = &mut self.bytes[at..at + 4];
            if relocation.kind == RelocationKind::Word {
                field.copy_from_slice(&target.to_le_bytes());
                continue;
            }
            let half = |low: u8, high: u8| u32::from(u16::from_le_bytes([low, high]));
            let word = half(field[0], field[1]) << 16 | half(field[2], field[3]);
            let register = (word >> 8 & 15) as Reg;
            let filled = match relocation.kind {
                RelocationKind::MoveLow => half_move(register, target & 0xffff, false),
                RelocationKind::MoveHigh => half_move(register, target >> 16, true),
                _ => {
                    let distance = (target & !1).wrapping_sub(address + relocation.offset + 4);
                    0xf000_d000 | far_bits(distance as i32)
                }
            };
            let mut bytes = Vec::new();
            put_word(&mut bytes, filled);
            field.copy_from_slice(&bytes);
        }
        Ok(())
    }
}
