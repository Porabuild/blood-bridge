//! Deterministic little-endian typed binary arena codec matching
//! `bindings/blood/packages/bridge/codec.blood` byte-for-byte.

/// Append-only little-endian binary writer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BinWriter {
    bytes: Vec<u8>,
}

impl BinWriter {
    #[must_use]
    pub fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    #[must_use]
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(cap),
        }
    }

    pub fn clear(&mut self) {
        self.bytes.clear();
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub fn write_u8(&mut self, v: u8) {
        self.bytes.push(v);
    }

    pub fn write_bool(&mut self, v: bool) {
        self.bytes.push(u8::from(v));
    }

    pub fn write_u16(&mut self, v: u16) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u32(&mut self, v: u32) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_i32(&mut self, v: i32) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u64(&mut self, v: u64) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_i64(&mut self, v: i64) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_f32(&mut self, v: f32) {
        self.write_u32(v.to_bits());
    }

    pub fn write_f64(&mut self, v: f64) {
        self.write_u64(v.to_bits());
    }

    pub fn write_bytes(&mut self, data: &[u8]) {
        let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
        self.write_u32(len);
        self.bytes.extend_from_slice(&data[..len as usize]);
    }

    pub fn write_raw(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
    }

    pub fn write_str(&mut self, s: &str) {
        self.write_bytes(s.as_bytes());
    }

    /// Write a framed `[tag: u32, payload_len: u32, payload...]` envelope.
    pub fn write_frame(&mut self, tag: u32, payload: &[u8]) {
        self.write_u32(tag);
        self.write_bytes(payload);
    }

    pub fn write_opt<T>(&mut self, opt: Option<&T>, f: impl FnOnce(&mut Self, &T)) {
        match opt {
            Some(v) => {
                self.write_bool(true);
                f(self, v);
            }
            None => self.write_bool(false),
        }
    }

    pub fn write_slice<T>(&mut self, items: &[T], mut f: impl FnMut(&mut Self, &T)) {
        let len = u32::try_from(items.len()).unwrap_or(u32::MAX);
        self.write_u32(len);
        for item in &items[..len as usize] {
            f(self, item);
        }
    }
}

/// Bounds-checked little-endian binary reader over an immutable byte slice.
#[derive(Clone, Copy, Debug)]
pub struct BinReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    #[must_use]
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    #[must_use]
    pub const fn pos(&self) -> usize {
        self.pos
    }

    #[must_use]
    pub const fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    #[must_use]
    pub const fn is_eof(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn read_u8(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    pub fn read_bool(&mut self) -> Option<bool> {
        Some(self.read_u8()? != 0)
    }

    pub fn read_u16(&mut self) -> Option<u16> {
        let slice = self.data.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(u16::from_le_bytes([slice[0], slice[1]]))
    }

    pub fn read_u32(&mut self) -> Option<u32> {
        let slice = self.data.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    pub fn read_i32(&mut self) -> Option<i32> {
        Some(self.read_u32()? as i32)
    }

    pub fn read_u64(&mut self) -> Option<u64> {
        let lo = u64::from(self.read_u32()?);
        let hi = u64::from(self.read_u32()?);
        Some(lo | (hi << 32))
    }

    pub fn read_i64(&mut self) -> Option<i64> {
        Some(self.read_u64()? as i64)
    }

    pub fn read_f32(&mut self) -> Option<f32> {
        Some(f32::from_bits(self.read_u32()?))
    }

    pub fn read_f64(&mut self) -> Option<f64> {
        Some(f64::from_bits(self.read_u64()?))
    }

    pub fn read_bytes(&mut self) -> Option<&'a [u8]> {
        let len = self.read_u32()? as usize;
        let end = self.pos.checked_add(len)?;
        let slice = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    pub fn read_str(&mut self) -> Option<&'a str> {
        let bytes = self.read_bytes()?;
        std::str::from_utf8(bytes).ok()
    }

    pub fn read_string(&mut self) -> Option<String> {
        self.read_str().map(str::to_owned)
    }

    pub fn read_opt<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<Option<T>> {
        if self.read_bool()? {
            Some(Some(f(self)?))
        } else {
            Some(None)
        }
    }

    pub fn read_vec<T>(&mut self, mut f: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let len = self.read_u32()? as usize;
        // Guard against adversarial allocation claims exceeding remaining bytes.
        if len > self.remaining() {
            return None;
        }
        // `len` counts items, not bytes: large items must not reserve far more than was sent.
        let mut out = Vec::with_capacity(len.min(1024));
        for _ in 0..len {
            out.push(f(self)?);
        }
        Some(out)
    }

    pub fn skip(&mut self, len: usize) -> bool {
        match self.pos.checked_add(len) {
            Some(end) if end <= self.data.len() => {
                self.pos = end;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_matches_blood_wire_layout() {
        let mut w = BinWriter::new();
        w.write_u8(0xAB);
        w.write_bool(true);
        w.write_bool(false);
        w.write_u16(0x1234);
        w.write_u32(0xDEAD_BEEF);
        w.write_i32(-424_242);
        w.write_u64(0x0123_4567_89AB_CDEF);
        w.write_i64(-9_876_543_210_123);
        w.write_f32(3.5);
        w.write_f64(-12345.625);
        w.write_bytes(&[65, 0, 9, 10, 90]);
        w.write_str("Hello\tWorld\nПривіт 🌸");

        let mut r = BinReader::new(w.as_slice());
        assert_eq!(r.read_u8(), Some(0xAB));
        assert_eq!(r.read_bool(), Some(true));
        assert_eq!(r.read_bool(), Some(false));
        assert_eq!(r.read_u16(), Some(0x1234));
        assert_eq!(r.read_u32(), Some(0xDEAD_BEEF));
        assert_eq!(r.read_i32(), Some(-424_242));
        assert_eq!(r.read_u64(), Some(0x0123_4567_89AB_CDEF));
        assert_eq!(r.read_i64(), Some(-9_876_543_210_123));
        assert_eq!(r.read_f32(), Some(3.5));
        assert_eq!(r.read_f64(), Some(-12345.625));
        assert_eq!(r.read_bytes(), Some(&[65, 0, 9, 10, 90][..]));
        assert_eq!(r.read_str(), Some("Hello\tWorld\nПривіт 🌸"));
        assert!(r.is_eof());
        assert_eq!(r.read_u32(), None);
    }

    #[test]
    fn truncated_and_invalid_utf8_never_panic() {
        let mut r = BinReader::new(&[4, 0, 0, 0, 0xFF, 0xFE, 0xFD, 0xFC]);
        assert_eq!(r.read_str(), None);

        let mut r2 = BinReader::new(&[0xFF, 0xFF, 0xFF, 0x7F]);
        assert_eq!(r2.read_vec(|rd| rd.read_u8()), None);
    }
}
