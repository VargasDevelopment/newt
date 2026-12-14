// SPDX-License-Identifier: MIT
//! Plan the fallback before reading any unhinted EPUB. Keep the smallest
//! files that fit, regardless of which folder the card lists first.

const BUDGET: u32 = 8 * 1024 * 1024;
pub const TITLE_SEARCH_BYTES: usize = 512 * 4;

pub struct TitleSearch<'a> {
    sizes: &'a mut [[u8; 4]],
    count: usize,
    bytes: u32,
}

impl<'a> TitleSearch<'a> {
    pub fn new(storage: &'a mut [u8; TITLE_SEARCH_BYTES]) -> Self {
        Self { sizes: storage.as_chunks_mut().0, count: 0, bytes: 0 }
    }

    pub fn offer(&mut self, bytes: u32) {
        if bytes == 0 || bytes > BUDGET { return; }
        // Big-endian keys sort by size in a byte-aligned frame loan.
        let key = bytes.to_be_bytes();
        let i = self.sizes[..self.count].partition_point(|s| *s <= key);
        if i == self.sizes.len() { return; }
        if self.count == self.sizes.len() {
            self.drop_largest();
        }
        self.sizes.copy_within(i..self.count, i + 1);
        self.sizes[i] = key;
        self.count += 1;
        self.bytes += bytes;
        while self.bytes > BUDGET { self.drop_largest(); }
    }

    fn drop_largest(&mut self) {
        self.count -= 1;
        self.bytes -= u32::from_be_bytes(self.sizes[self.count]);
    }

    // The shortlist is a sorted prefix. Its last size and tie count let us
    // repeat the split on a later walk without retaining any paths.
    pub fn priority(&self) -> TitlePriority {
        let sizes = &self.sizes[..self.count];
        let largest = sizes.last().copied().unwrap_or_default();
        let ties = sizes.len() - sizes.partition_point(|s| *s < largest);
        TitlePriority { largest: u32::from_be_bytes(largest), ties, remaining: self.count }
    }
}

#[derive(Clone, Copy)]
pub struct TitlePriority {
    largest: u32,
    ties: usize,
    remaining: usize,
}

impl TitlePriority {
    pub fn is_empty(&self) -> bool { self.remaining == 0 }

    pub fn claim(&mut self, bytes: u32) -> bool {
        if self.is_empty() || bytes == 0 || bytes > self.largest { return false; }
        if bytes == self.largest {
            if self.ties == 0 { return false; }
            self.ties -= 1;
        }
        self.remaining -= 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_books_keep_their_budget_in_both_directory_orders() {
        let mut storage = [0; TITLE_SEARCH_BYTES];
        for reversed in [false, true] {
            // Sizes in KiB, with the expected number of larger files admitted.
            for (small, copies, large, others, admitted) in [
                (4608, 1, 7680, 1, 0), (300, 1, 500, 50, 15),
                (1126, 1, 1536, 8, 4), (3072, 2, 7680, 1, 0),
            ] {
                let mut search = TitleSearch::new(&mut storage);
                let mut groups = [(small * 1024, copies), (large * 1024, others)];
                if reversed { groups.reverse(); }
                for (size, count) in groups {
                    for _ in 0..count { search.offer(size); }
                }
                let mut search = search.priority();
                let mut total = 0;
                for (size, count) in groups {
                    for _ in 0..count {
                        let found = search.claim(size);
                        if size == small * 1024 { assert!(found); }
                        if found { total += size; }
                    }
                }
                assert_eq!(total, (small * copies + large * admitted) * 1024);
                assert!(search.is_empty());
            }
        }
    }

    #[test]
    fn a_full_shortlist_replaces_the_largest_and_charges_each_tie_once() {
        let mut storage = [0; TITLE_SEARCH_BYTES];
        let mut search = TitleSearch::new(&mut storage);
        for _ in 0..513 { search.offer(8192); }
        search.offer(4096);
        search.offer(BUDGET + 1);
        let mut search = search.priority();
        for _ in 0..511 { assert!(search.claim(8192)); }
        assert!(!search.claim(8192));
        assert!(search.claim(4096));
        assert!(search.is_empty());
    }
}
