// Newt MIT; scoped callback at frozen FilePort::producerDestinationSafe.
impl<'op, 'a, S: Native> Operation<'op, 'a, S> {
    fn copy_canonical(&self, out: &mut [u8; 256]) -> bool {
        let len = usize::from(self.port.state.final_bytes);
        if len >= 256 {
            return false;
        }
        out[..len].copy_from_slice(&self.port.state.path.as_bytes()[..len]);
        if self.port.state.owns
            && len >= 3
            && newt_core::book_index::FileName::parse(self.suffix().as_bytes()).is_some()
        {
            out[len - 3..len].copy_from_slice(b"IDX");
        }
        out[len] = 0;
        true
    }
    fn copy_backup(&self, canonical: &str, out: &mut [u8; 256]) -> bool {
        let clen = canonical.len();
        if newt_core::book_index::FileName::parse(self.suffix().as_bytes()).is_some() {
            if clen < 3 || clen >= 256 {
                return false;
            }
            out[..clen].copy_from_slice(canonical.as_bytes());
            out[clen - 3..clen].copy_from_slice(b"BAK");
            out[clen] = 0;
        } else {
            if clen + 5 > 256 {
                return false;
            }
            out[..clen].copy_from_slice(canonical.as_bytes());
            out[clen..clen + 4].copy_from_slice(b".bak");
            out[clen + 4] = 0;
        }
        true
    }
    #[inline(never)]
    fn canonical(&self) -> Path {
        let mut path = Path::empty();
        let _ = self.copy_canonical(path.bytes_mut());
        path
    }
    #[inline(never)]
    fn backup_name(&self) -> Option<Path> {
        let canonical = self.canonical();
        let mut path = Path::empty();
        self.copy_backup(&canonical, path.bytes_mut()).then_some(path)
    }
    /// Reborrow the same port and policy; this view never detaches either.
    fn with_receipt_check<'short, R>(
        &'short mut self,
        receipt_live: &'short mut dyn FnMut() -> bool,
        operation: impl FnOnce(Operation<'short, 'a, S>) -> R,
    ) -> R {
        operation(Operation {
            port: &mut *self.port,
            producer: self.producer,
            receipt_live: Some(receipt_live),
        })
    }
    fn receipt_invalid(&mut self) -> bool {
        self.receipt_live.as_deref_mut().is_some_and(|check| !check())
    }
    fn producer_invalid(&mut self) -> bool {
        self.receipt_invalid() || self.producer.is_some_and(|policy| policy.authority.invalid())
    }
}
