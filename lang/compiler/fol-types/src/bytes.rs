//! Writes values into bytes and reads them again: numbers in groups of seven
//! bits, texts and lists behind their length.

#[derive(Debug, Default)]
pub struct Writer {
    pub bytes: Vec<u8>,
}

impl Writer {
    pub fn byte(&mut self, byte: u8) {
        self.bytes.push(byte);
    }

    pub fn flag(&mut self, flag: bool) {
        self.byte(u8::from(flag));
    }

    pub fn number(&mut self, mut number: u64) {
        while number > 0x7f {
            self.bytes.push(number as u8 | 0x80);
            number >>= 7;
        }
        self.bytes.push(number as u8);
    }

    pub fn size(&mut self, size: usize) {
        self.number(size as u64);
    }

    pub fn signed(&mut self, number: i64) {
        self.number((number << 1 ^ number >> 63) as u64);
    }

    pub fn data(&mut self, data: impl AsRef<[u8]>) {
        let data = data.as_ref();
        self.size(data.len());
        self.bytes.extend_from_slice(data);
    }

    pub fn list<T>(
        &mut self,
        list: impl IntoIterator<Item = T, IntoIter: ExactSizeIterator>,
        each: impl Fn(&mut Self, T),
    ) {
        let list = list.into_iter();
        self.size(list.len());
        list.for_each(|one| each(self, one));
    }
}

/// Reads what a `Writer` wrote. Other bytes give nothing or wrong values.
#[derive(Debug)]
pub struct Reader<'a> {
    pub rest: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn byte(&mut self) -> Option<u8> {
        let (first, rest) = self.rest.split_first()?;
        self.rest = rest;
        Some(*first)
    }

    pub fn flag(&mut self) -> Option<bool> {
        Some(self.byte()? != 0)
    }

    pub fn number(&mut self) -> Option<u64> {
        let mut number = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            number |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Some(number);
            }
        }
        None
    }

    pub fn size(&mut self) -> Option<usize> {
        self.number()?.try_into().ok()
    }

    pub fn signed(&mut self) -> Option<i64> {
        let number = self.number()?;
        Some((number >> 1) as i64 ^ -((number & 1) as i64))
    }

    pub fn data(&mut self) -> Option<&'a [u8]> {
        let size = self.size()?;
        let (data, rest) = self.rest.split_at_checked(size)?;
        self.rest = rest;
        Some(data)
    }

    pub fn text(&mut self) -> Option<String> {
        Some(std::str::from_utf8(self.data()?).ok()?.to_string())
    }

    pub fn list<T, L: FromIterator<T>>(
        &mut self,
        mut each: impl FnMut(&mut Self) -> Option<T>,
    ) -> Option<L> {
        let count = self.size()?;
        (0..count).map(|_| each(self)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{Reader, Writer};

    #[test]
    fn what_was_written_is_read_again() {
        let numbers = [0, 1, 127, 128, 300, u64::MAX];
        let signed = [0, 1, -1, 64, -65, i64::MAX, i64::MIN];
        let mut out = Writer::default();
        out.list(numbers, Writer::number);
        out.list(signed, Writer::signed);
        out.data("text");
        out.flag(true);
        let mut from = Reader { rest: &out.bytes };
        assert_eq!(from.list(Reader::number), Some(numbers.to_vec()));
        assert_eq!(from.list(Reader::signed), Some(signed.to_vec()));
        assert_eq!(from.text().as_deref(), Some("text"));
        assert_eq!(from.flag(), Some(true));
        assert!(from.rest.is_empty());
        assert_eq!(from.byte(), None);
    }

    #[test]
    fn broken_bytes_give_nothing() {
        for bytes in [&[5, 1, 2][..], &[0x80], &[0xff; 12]] {
            assert!(Reader { rest: bytes }.data().is_none());
            let list: Option<Vec<u64>> = Reader { rest: bytes }.list(Reader::number);
            assert!(list.is_none());
        }
    }
}
