//! Reads the bodies of the WebAssembly functions the emitter writes.

use super::encode::Access;
use crate::direct::wasm32::encode::{ValType, ADDRESS, FUNCTION, RESERVE};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Operation {
    Unreachable,
    Block(Option<ValType>),
    Loop,
    If(Option<ValType>),
    Else,
    End,
    Branch(u32),
    BranchIf(u32),
    BranchTable(Vec<u32>),
    Return,
    Call(u32),
    CallIndirect(u32),
    Drop,
    Select,
    Get(u32),
    Set(u32),
    Tee(u32),
    GlobalGet(u32),
    GlobalSet(u32),
    Load {
        access: Access,
        wide: bool,
        whole: bool,
        offset: u32,
    },
    Store {
        access: Access,
        wide: bool,
        offset: u32,
    },
    Narrow(u32),
    Wide(u64),
    Numeric(u8),
    /// Makes the routine's frame of this many zero bytes and gives its address.
    Reserve(u32),
    /// The address of a byte in the static data.
    Address(u32),
    /// The address of a function.
    Function(u32),
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Result<u8, String> {
        let byte = self.bytes.get(self.at).copied();
        self.at += 1;
        byte.ok_or_else(|| "a function body ends early".to_string())
    }

    /// Reads a LEB128 number and extends its sign when asked.
    fn number(&mut self, signed: bool) -> Result<u64, String> {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let byte = self.byte()?;
            if shift < 64 {
                value |= u64::from(byte & 0x7f) << shift;
            }
            shift += 7;
            if byte & 0x80 == 0 {
                if signed && byte & 0x40 != 0 && shift < 64 {
                    value |= u64::MAX << shift;
                }
                return Ok(value);
            }
        }
    }

    fn index(&mut self) -> Result<u32, String> {
        Ok(self.number(false)? as u32)
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let mut bytes = [0; N];
        for byte in &mut bytes {
            *byte = self.byte()?;
        }
        Ok(bytes)
    }

    fn offset(&mut self) -> Result<u32, String> {
        self.index()?;
        self.index()
    }
}

fn value_type(byte: u8) -> Result<ValType, String> {
    [ValType::I32, ValType::I64, ValType::F32, ValType::F64]
        .into_iter()
        .find(|kind| *kind as u8 == byte)
        .ok_or_else(|| format!("unknown value type {byte:#x}"))
}

/// Gives the declared locals and the operations of a function body.
pub(super) fn decode(body: &[u8]) -> Result<(Vec<ValType>, Vec<Operation>), String> {
    use Access::{Byte, Half, SignedByte, SignedHalf, Word};
    use Operation as O;
    let mut reader = Reader { bytes: body, at: 0 };
    let mut locals = Vec::new();
    for _ in 0..reader.index()? {
        let count = reader.index()?;
        let kind = value_type(reader.byte()?)?;
        locals.extend((0..count).map(|_| kind));
    }

    let mut operations = Vec::new();
    while reader.at < body.len() {
        let code = reader.byte()?;
        let load = |reader: &mut Reader<'_>, access, wide, whole| -> Result<O, String> {
            Ok(O::Load {
                access,
                wide,
                whole,
                offset: reader.offset()?,
            })
        };
        let store = |reader: &mut Reader<'_>, access, wide| -> Result<O, String> {
            Ok(O::Store {
                access,
                wide,
                offset: reader.offset()?,
            })
        };
        let block = |reader: &mut Reader<'_>| match reader.byte()? {
            0x40 => Ok(None),
            kind => value_type(kind).map(Some),
        };
        let operation = match code {
            0x00 => O::Unreachable,
            0x02 => O::Block(block(&mut reader)?),
            0x03 => {
                block(&mut reader)?;
                O::Loop
            }
            0x04 => O::If(block(&mut reader)?),
            0x05 => O::Else,
            0x0b => O::End,
            0x0c => O::Branch(reader.index()?),
            0x0d => O::BranchIf(reader.index()?),
            0x0e => {
                let count = reader.index()?;
                let targets = (0..=count)
                    .map(|_| reader.index())
                    .collect::<Result<_, _>>()?;
                O::BranchTable(targets)
            }
            0x0f => O::Return,
            0x10 => O::Call(reader.index()?),
            0x11 => {
                let kind = reader.index()?;
                reader.byte()?;
                O::CallIndirect(kind)
            }
            0x1a => O::Drop,
            0x1b => O::Select,
            0x20 => O::Get(reader.index()?),
            0x21 => O::Set(reader.index()?),
            0x22 => O::Tee(reader.index()?),
            0x23 => O::GlobalGet(reader.index()?),
            0x24 => O::GlobalSet(reader.index()?),
            0x28 | 0x2a => load(&mut reader, Word, false, true)?,
            0x29 | 0x2b => load(&mut reader, Word, true, true)?,
            0x2c => load(&mut reader, SignedByte, false, false)?,
            0x2d => load(&mut reader, Byte, false, false)?,
            0x2e => load(&mut reader, SignedHalf, false, false)?,
            0x2f => load(&mut reader, Half, false, false)?,
            0x30 => load(&mut reader, SignedByte, true, false)?,
            0x31 => load(&mut reader, Byte, true, false)?,
            0x32 => load(&mut reader, SignedHalf, true, false)?,
            0x33 => load(&mut reader, Half, true, false)?,
            0x34 | 0x35 => {
                let offset = reader.offset()?;
                operations.push(O::Load {
                    access: Word,
                    wide: false,
                    whole: true,
                    offset,
                });
                O::Numeric(if code == 0x34 { 0xac } else { 0xad })
            }
            0x36 | 0x38 => store(&mut reader, Word, false)?,
            0x37 | 0x39 => store(&mut reader, Word, true)?,
            0x3a => store(&mut reader, Byte, false)?,
            0x3b => store(&mut reader, Half, false)?,
            0x3c => {
                let offset = reader.offset()?;
                operations.push(O::Numeric(0xa7));
                O::Store {
                    access: Byte,
                    wide: false,
                    offset,
                }
            }
            0x3d => {
                let offset = reader.offset()?;
                operations.push(O::Numeric(0xa7));
                O::Store {
                    access: Half,
                    wide: false,
                    offset,
                }
            }
            0x3e => {
                let offset = reader.offset()?;
                operations.push(O::Numeric(0xa7));
                O::Store {
                    access: Word,
                    wide: false,
                    offset,
                }
            }
            0x41 => O::Narrow(reader.number(true)? as u32),
            0x42 => O::Wide(reader.number(true)?),
            0x43 => O::Narrow(u32::from_le_bytes(reader.fixed()?)),
            0x44 => O::Wide(u64::from_le_bytes(reader.fixed()?)),
            0x45..=0xbf => O::Numeric(code),
            RESERVE => O::Reserve(reader.index()?),
            ADDRESS => O::Address(reader.index()?),
            FUNCTION => O::Function(reader.index()?),
            other => return Err(format!("unknown operation {other:#x}")),
        };
        operations.push(operation);
    }
    Ok((locals, operations))
}
