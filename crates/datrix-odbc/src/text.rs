//! The buffer rows are fetched into. It replaces odbc-api's `TextRowSet`, which panics on a negative length and
//! has no way to read the lengths of a driver that writes 32 bits where 64-bit ODBC has `SQLLEN` (IBM's `libdb2.so`).

use crate::MAX_CELL;
use datrix_core::{Error, Result};
use odbc_api::buffers::{ColumnBuffer, ColumnarBuffer, Indicator, Slice};
use odbc_api::handles::{CData, CDataMut};
use odbc_api::sys::{CDataType, NO_TOTAL, NULL_DATA};
use std::cell::OnceCell;
use std::ffi::c_void;

/// What a length slot holds until the driver writes it. No value is that long.
const UNSET: i32 = 0x7777_7777;
const UNSET_SLOT: isize = isize::from_ne_bytes([UNSET as u8; size_of::<isize>()]);

/// One column of text, `rows` cells of at most `width` bytes.
pub struct Text {
    width: usize,
    values: Vec<u8>,
    lengths: Vec<isize>,
    /// The driver writes its lengths as consecutive 32-bit integers. Known from the first batch on.
    packed: OnceCell<bool>,
}

/// A buffer for the given (column number, width) pairs.
pub fn buffer(rows: usize, columns: impl IntoIterator<Item = (u16, usize)>) -> ColumnarBuffer<Text> {
    ColumnarBuffer::new(columns.into_iter().map(|(n, width)| (n, Text::new(rows, width))).collect())
}

impl Text {
    fn new(rows: usize, width: usize) -> Self {
        // One byte more per cell: drivers end text with a zero.
        Text { width, values: vec![0; rows * (width + 1)], lengths: vec![UNSET_SLOT; rows], packed: OnceCell::new() }
    }

    /// The `i`th 32-bit integer of the memory of `lengths`.
    fn half(&self, i: usize) -> i32 {
        let b = self.lengths[i / 2].to_ne_bytes();
        i32::from_ne_bytes(std::array::from_fn(|k| b[i % 2 * 4 + k]))
    }

    /// The cell's bytes, `None` for NULL. A length that cannot be right is an error.
    pub fn get(&self, row: usize) -> Result<Option<&[u8]>> {
        let (n, unset) = if self.packed.get() == Some(&true) { (self.half(row) as isize, UNSET as isize) } else { (self.lengths[row], UNSET_SLOT) };
        match n {
            NULL_DATA => Ok(None),
            n if n == unset || (n < 0 && n != NO_TOTAL) => Err(Error::Query(format!("the ODBC driver returned an impossible length ({n}) for a value"))),
            // Fail on a value that does not fit instead of silently handing back its first bytes.
            n if n == NO_TOTAL || n > self.width as isize => {
                Err(Error::Query(format!("a value is longer than {MAX_CELL} bytes and would be cut off; select SUBSTRING(<column>, 1, n) of it instead")))
            }
            n => {
                let start = row * (self.width + 1);
                Ok(Some(&self.values[start..start + n as usize]))
            }
        }
    }

    /// The cell as text.
    pub fn str(&self, row: usize) -> Result<Option<String>> {
        Ok(self.get(row)?.map(|v| String::from_utf8_lossy(v).into_owned()))
    }
}

// SAFETY: the pointers are to memory this type owns, `rows` cells of `buffer_length` bytes and `rows` lengths.
unsafe impl CData for Text {
    fn cdata_type(&self) -> CDataType {
        CDataType::Char
    }
    fn indicator_ptr(&self) -> *const isize {
        self.lengths.as_ptr()
    }
    fn value_ptr(&self) -> *const c_void {
        self.values.as_ptr().cast()
    }
    fn buffer_length(&self) -> isize {
        self.width as isize + 1
    }
}

// SAFETY: as above; any bytes and any lengths are valid contents.
unsafe impl CDataMut for Text {
    fn mut_indicator_ptr(&mut self) -> *mut isize {
        self.lengths.as_mut_ptr()
    }
    fn mut_value_ptr(&mut self) -> *mut c_void {
        self.values.as_mut_ptr().cast()
    }
}

// SAFETY: the capacity is the number of cells allocated.
unsafe impl ColumnBuffer for Text {
    fn capacity(&self) -> usize {
        self.lengths.len()
    }
    /// Never asked: `get` checks each value.
    fn has_truncated_values(&self, _rows: usize) -> Option<Indicator> {
        None
    }
}

// SAFETY: all of the memory is initialized, so no row is invalid to read.
unsafe impl Slice for Text {
    type Slice<'a> = &'a Text;

    /// `rows` is what the driver just fetched. `rows` lengths of 32 bits end before the second half of the last
    /// row's 64-bit slot (always, `rows` <= 2 * `rows` - 1), while a 64-bit length fills it.
    fn slice(&self, rows: usize) -> &Text {
        if rows > 0 {
            self.packed.get_or_init(|| size_of::<isize>() == 8 && self.half(2 * rows - 1) == UNSET);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A column after a driver fetched `cells` into it, with its lengths written as given.
    fn fetched(cells: &[&str], lengths: &[u8]) -> Text {
        let mut t = Text::new(8, 9);
        for (i, c) in cells.iter().enumerate() {
            t.values[i * 10..][..c.len()].copy_from_slice(c.as_bytes());
        }
        // SAFETY: a driver writes through the same pointer; the lengths fit in the 8 slots.
        unsafe { std::ptr::copy_nonoverlapping(lengths.as_ptr(), t.mut_indicator_ptr().cast(), lengths.len()) };
        t.slice(cells.len());
        t
    }
    fn wide(l: &[i64]) -> Vec<u8> {
        l.iter().flat_map(|n| n.to_ne_bytes()).collect()
    }
    fn narrow(l: &[i32]) -> Vec<u8> {
        l.iter().flat_map(|n| n.to_ne_bytes()).collect()
    }

    #[test]
    fn reads_64_and_32_bit_lengths() {
        // Any number of rows, with NULL and empty text (length 0) in every place.
        let (cells, l) = (["a", "abcde", "", "", "abc", "", "z", ""], [1, 5, -1, 0, 3, 0, 1, -1]);
        for from in 0..8 {
            for to in from + 1..=8 {
                let want: Vec<Option<&[u8]>> = (from..to).map(|i| (l[i] >= 0).then_some(cells[i].as_bytes())).collect();
                for bytes in [wide(&l[from..to].iter().map(|n| *n as i64).collect::<Vec<_>>()), narrow(&l[from..to])] {
                    let t = fetched(&cells[from..to], &bytes);
                    assert_eq!((0..to - from).map(|r| t.get(r).unwrap()).collect::<Vec<_>>(), want, "{bytes:?}");
                }
            }
        }
    }

    #[test]
    fn a_32_bit_driver_stays_one_in_a_shorter_last_batch() {
        let mut t = fetched(&["a", "b", "c", "d"], &narrow(&[1; 4]));
        // One row more: the second half of its slot still holds a length of the batch before.
        unsafe { t.mut_indicator_ptr().cast::<i32>().write(0) };
        assert_eq!(t.slice(1).get(0).unwrap(), Some(&b""[..]));
    }

    #[test]
    fn a_bad_length_is_an_error_not_a_panic() {
        for n in [-2, -3, -5, i64::MIN, !0xFFFF_FFFF, UNSET_SLOT as i64] {
            let e = fetched(&["a"], &wide(&[n])).get(0).unwrap_err().to_string();
            assert!(e.contains("impossible length"), "{n}: {e}");
        }
        for n in [-2, i32::MIN, UNSET] {
            let e = fetched(&["a", "b"], &narrow(&[1, n])).get(1).unwrap_err().to_string();
            assert!(e.contains("impossible length"), "{n}: {e}");
        }
        assert!(fetched(&["a"], &[]).get(0).unwrap_err().to_string().contains("impossible length"), "no length written");
        // Longer than the buffer: possible, but only its first bytes are there.
        for l in [wide(&[10]), narrow(&[10]), wide(&[-4]), narrow(&[-4]), wide(&[i64::MAX]), wide(&[3 << 30]), narrow(&[i32::MAX])] {
            assert!(fetched(&["abcdefghi"], &l).get(0).unwrap_err().to_string().contains("cut off"));
        }
    }
}
