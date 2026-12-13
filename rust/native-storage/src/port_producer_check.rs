// Newt MIT; scoped callback at frozen FilePort::producerDestinationSafe.
impl<'op, 'a, S: Native> Operation<'op, 'a, S> {
    fn copy_canonical(&self, out: &mut [u8; crate::text::PATH_BYTES]) -> bool {
        let mut path = self.port.state.path;
        let len = usize::from(self.port.state.final_bytes);
        if len < 12 || len >= crate::text::PATH_BYTES {
            return false;
        }
        if self.port.state.owns && !set_short_form(&mut path, len, newt_core::cache_names::namespace::Form::Canonical) {
            return false;
        }
        out[..len].copy_from_slice(&path.as_bytes()[..len]);
        out[len] = 0;
        true
    }
    fn copy_backup(&self, canonical: &str, out: &mut [u8; crate::text::PATH_BYTES]) -> bool {
        let Some(mut path) = Path::from_str(canonical) else {
            return false;
        };
        let len = path.len();
        if !set_short_form(&mut path, len, newt_core::cache_names::namespace::Form::Backup) {
            return false;
        }
        out[..len].copy_from_slice(&path.as_bytes()[..len]);
        out[len] = 0;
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
