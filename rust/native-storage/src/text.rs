use core::{fmt, ops::Deref};

/// Fixed NUL-terminated UTF-8 storage, including the terminator allowance.
#[derive(Clone, Copy)]
pub(crate) struct Text<const N: usize> {
    bytes: [u8; N],
}
impl<const N: usize> Text<N> {
    pub(crate) fn as_c_str(&self) -> Option<&core::ffi::CStr> {
        core::ffi::CStr::from_bytes_until_nul(&self.bytes).ok()
    }
    pub(crate) const fn empty() -> Self {
        Self { bytes: [0; N] }
    }
    pub(crate) fn from_str(value: &str) -> Option<Self> {
        let mut out = Self::empty();
        fmt::Write::write_str(&mut out, value).ok()?;
        Some(out)
    }
    pub(crate) fn truncate(&mut self, len: usize) {
        assert!(len <= self.len() && self.is_char_boundary(len));
        self.bytes[len] = 0;
    }
    pub(crate) fn bytes_mut(&mut self) -> &mut [u8; N] { &mut self.bytes }
}
#[inline(never)]
fn text_as_str(bytes: &[u8]) -> &str {
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..len]).expect("UTF-8 copied from str")
}

#[inline(never)]
fn text_write_str(bytes: &mut [u8], value: &str) -> fmt::Result {
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let end = len.checked_add(value.len()).ok_or(fmt::Error)?;
    if end >= bytes.len() || value.contains('\0') {
        return Err(fmt::Error);
    }
    bytes[len..end].copy_from_slice(value.as_bytes());
    bytes[end] = 0;
    Ok(())
}

impl<const N: usize> Deref for Text<N> {
    type Target = str;
    fn deref(&self) -> &str {
        text_as_str(&self.bytes)
    }
}
impl<const N: usize> fmt::Write for Text<N> {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        text_write_str(&mut self.bytes, value)
    }
}
/// Maximum cache path bytes: root (<= 160) + "/Imported/" (10) + 8.3 leaf (12) + NUL (1) = 183 <= 224.
/// Home also reads the v0.14.1 semantic backup (root + /Meta/ + 187 + .bak + NUL).
pub(crate) const PATH_BYTES: usize = 224;
pub(crate) type Path = Text<PATH_BYTES>;
