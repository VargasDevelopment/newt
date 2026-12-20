// SPDX-License-Identifier: MIT
//! A strict, allocation-free JSON reader over bytes: each call consumes one
//! token and returns `None` on anything malformed. Callers interpret fields.

pub struct Json<'a>(&'a [u8]);

impl<'a> Json<'a> {
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub fn space(&mut self) -> &'a [u8] {
        while matches!(self.0.first(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.0 = &self.0[1..];
        }
        self.0
    }

    pub fn take(&mut self, byte: u8) -> Option<()> {
        self.0 = self.space().strip_prefix(&[byte])?;
        Some(())
    }

    pub fn string(&mut self) -> Option<&'a [u8]> {
        self.take(b'"')?;
        let text = self.0;
        let mut index = 0;
        while let Some(&byte) = text.get(index) {
            match byte {
                b'"' => {
                    self.0 = &text[index + 1..];
                    return Some(&text[..index]);
                }
                0..=31 => return None,
                b'\\' => {
                    index += 1;
                    match *text.get(index)? {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                        b'u' => {
                            if !text.get(index + 1..index + 5)?.iter().all(u8::is_ascii_hexdigit) {
                                return None;
                            }
                            index += 4;
                        }
                        _ => return None,
                    }
                }
                _ => {}
            }
            index += 1;
        }
        None
    }

    pub fn object(&mut self, mut member: impl FnMut(&mut Self, &'a [u8]) -> Option<()>) -> Option<()> {
        self.list(b'{', b'}', |json| {
            let key = json.string()?;
            json.take(b':')?;
            member(json, key)
        })
    }

    pub fn list(&mut self, open: u8, end: u8, mut item: impl FnMut(&mut Self) -> Option<()>) -> Option<()> {
        self.take(open)?;
        if self.take(end).is_some() { return Some(()); }
        loop {
            item(self)?;
            if self.take(end).is_some() { return Some(()); }
            self.take(b',')?;
        }
    }

    /// One value's exact bytes, nesting at most `depth` deep, for callers
    /// that read numbers or match strings byte for byte.
    pub fn raw(&mut self, depth: u8) -> Option<&'a [u8]> {
        let from = self.space();
        self.skip(depth)?;
        Some(&from[..from.len() - self.0.len()])
    }

    // Unknown fields are ignored only when their values are well-formed.
    pub fn skip(&mut self, depth: u8) -> Option<()> {
        match *self.space().first()? {
            b'"' => { self.string()?; }
            b'{' if depth != 0 => self.object(|json, _| json.skip(depth - 1))?,
            b'[' if depth != 0 => self.list(b'[', b']', |json| json.skip(depth - 1))?,
            b't' => self.0 = self.0.strip_prefix(b"true")?,
            b'f' => self.0 = self.0.strip_prefix(b"false")?,
            b'n' => self.0 = self.0.strip_prefix(b"null")?,
            b'-' | b'0'..=b'9' => self.number()?,
            _ => return None,
        }
        Some(())
    }

    fn number(&mut self) -> Option<()> {
        self.0 = self.0.strip_prefix(b"-").unwrap_or(self.0);
        if let Some(rest) = self.0.strip_prefix(b"0") { self.0 = rest; }
        else { self.digits()?; }
        if let Some(rest) = self.0.strip_prefix(b".") {
            self.0 = rest;
            self.digits()?;
        }
        if matches!(self.0.first(), Some(b'e' | b'E')) {
            self.0 = &self.0[1..];
            if matches!(self.0.first(), Some(b'+' | b'-')) { self.0 = &self.0[1..]; }
            self.digits()?;
        }
        Some(())
    }

    fn digits(&mut self) -> Option<()> {
        let end = self.0.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if end == 0 { return None; }
        self.0 = &self.0[end..];
        Some(())
    }
}
