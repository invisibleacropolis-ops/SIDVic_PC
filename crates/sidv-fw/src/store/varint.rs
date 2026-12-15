//! Small numbers in few bytes: LEB128 varints (zig-zag for signed values), and a
//! bounded writer / reader over byte slices.

use crate::drive::DriveError;

pub(crate) struct Writer<'a> {
    pub(crate) buf: &'a mut [u8],
    pub(crate) at: usize,
}

impl Writer<'_> {
    pub(crate) fn u8(&mut self, v: u8) -> Result<(), DriveError> {
        *self.buf.get_mut(self.at).ok_or(DriveError::TooLarge)? = v;
        self.at += 1;
        Ok(())
    }

    pub(crate) fn bytes(&mut self, v: &[u8]) -> Result<(), DriveError> {
        let end = self.at + v.len();
        self.buf.get_mut(self.at..end).ok_or(DriveError::TooLarge)?.copy_from_slice(v);
        self.at = end;
        Ok(())
    }

    pub(crate) fn var(&mut self, mut v: u32) -> Result<(), DriveError> {
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                return self.u8(b);
            }
            self.u8(b | 0x80)?;
        }
    }

    pub(crate) fn signed(&mut self, v: i32) -> Result<(), DriveError> {
        self.var(((v << 1) ^ (v >> 31)) as u32)
    }

    /// A chunk: its tag, then `body`'s bytes behind their length.
    pub(crate) fn chunk(&mut self, tag: u8, body: impl FnOnce(&mut Self) -> Result<(), DriveError>) -> Result<(), DriveError> {
        self.u8(tag)?;
        // The body goes 3 bytes on (the longest length), then moves back to its
        // length's real size.
        let start = self.at + 3;
        if start > self.buf.len() {
            return Err(DriveError::TooLarge);
        }
        self.at = start;
        body(self)?;
        let len = (self.at - start) as u32;
        let mut tmp = [0u8; 5];
        let mut t = Writer { buf: &mut tmp, at: 0 };
        t.var(len)?;
        let n = t.at;
        if n > 3 {
            return Err(DriveError::TooLarge);
        }
        self.buf.copy_within(start..self.at, start - 3 + n);
        self.buf[start - 3..start - 3 + n].copy_from_slice(&tmp[..n]);
        self.at = start - 3 + n + len as usize;
        Ok(())
    }
}

pub(crate) struct Reader<'a> {
    pub(crate) buf: &'a [u8],
    pub(crate) at: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn done(&self) -> bool {
        self.at >= self.buf.len()
    }

    pub(crate) fn u8(&mut self) -> Result<u8, DriveError> {
        let v = *self.buf.get(self.at).ok_or(DriveError::Corrupt)?;
        self.at += 1;
        Ok(v)
    }

    pub(crate) fn bytes(&mut self, n: usize) -> Result<&'a [u8], DriveError> {
        let v = self.buf.get(self.at..self.at + n).ok_or(DriveError::Corrupt)?;
        self.at += n;
        Ok(v)
    }

    pub(crate) fn var(&mut self) -> Result<u32, DriveError> {
        let mut v = 0u32;
        for shift in (0..35).step_by(7) {
            let b = self.u8()?;
            v |= u32::from(b & 0x7F).checked_shl(shift).ok_or(DriveError::Corrupt)?;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(DriveError::Corrupt)
    }

    pub(crate) fn signed(&mut self) -> Result<i32, DriveError> {
        let v = self.var()?;
        Ok(((v >> 1) as i32) ^ -((v & 1) as i32))
    }
}
