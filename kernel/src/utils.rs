#![allow(dead_code)]
use core::fmt::Write;

pub struct BufWriter<'a> {
    buf: &'a mut [u8],
    offset: usize,
}

impl<'a> BufWriter<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, offset: 0 }
    }

    #[allow(dead_code)]
    pub fn as_str(&self) -> &str {
        // safe because only utf8 written
        unsafe { str::from_utf8_unchecked(&self.buf[..self.offset]) }
    }

    pub fn offset(&self) -> usize {
        self.offset
    }
}

impl Write for BufWriter<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        if self.offset + s.len() >= self.buf.len() {
            return Err(core::fmt::Error);
        }

        self.buf[self.offset..self.offset + s.len()].copy_from_slice(s.as_bytes());
        self.offset += s.len();

        Ok(())
    }
}
