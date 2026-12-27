// SPDX-License-Identifier: MIT
use newt_core::hub_completeness::{Carried, Completeness, Covered, Error, Streams};
use newt_core::hub_observations::{Error as SortError, MERGE_BYTES, Observation, SORT_BYTES, Sort};

fn row(book: u32, revision: u32) -> Observation {
    let mut key = [0; 16];
    key[..4].copy_from_slice(&book.to_be_bytes());
    Observation { book: key, revision, digest: [revision as u8; 32] }
}

fn sorted(input: impl IntoIterator<Item = Observation>) -> Result<Vec<Observation>, SortError> {
    let mut scratch = [0; SORT_BYTES];
    let mut sort = Sort::new(&mut scratch);
    let mut disk = Vec::new();
    let mut append = |bytes: &[u8]| {
        disk.extend_from_slice(bytes);
        Ok(())
    };
    for row in input {
        sort.push(row, &mut append)?;
    }
    let runs = sort.finish(append)?;
    assert_eq!(runs.bytes() as usize, disk.len());
    let read = |at: u32, out: &mut [u8; 52]| {
        out.copy_from_slice(&disk[at as usize..][..52]);
        Ok(())
    };
    let mut heads = [0; MERGE_BYTES];
    let mut merge = runs.merge(&mut heads, read)?;
    let mut output = Vec::new();
    while let Some(row) = merge.next(read)? {
        output.push(row);
    }
    Ok(output)
}

#[test]
fn runs_sort_deterministically_across_boundaries() {
    for len in [0, 1, 599, 600, 601, 2_000, 4_096, 8_192, 9_600] {
        let expected: Vec<_> = (0..len).map(|i| row(i, 1)).collect();
        assert_eq!(sorted(expected.iter().copied().rev()).unwrap(), expected);
        let mut rotated = expected.clone();
        rotated.rotate_left(len as usize / 3);
        assert_eq!(sorted(rotated).unwrap(), expected);
    }
    assert_eq!(sorted((0..9_601).map(|i| row(i, 1))), Err(SortError::Capacity));
    assert_eq!(sorted([row(1, 9), row(0, 1), row(1, 2)]).unwrap(), [row(0, 1), row(1, 2), row(1, 9)]);
}

#[test]
fn runs_refuse_duplicate_and_conflicting_revisions() {
    let item = row(5, 1);
    assert_eq!(sorted([item, item]), Err(SortError::Invalid));
    let conflict = Observation { digest: [7; 32], ..item };
    let separated = (0..600).map(|i| row(i, 1)).chain([conflict]);
    assert_eq!(sorted(separated), Err(SortError::Invalid), "duplicates across runs");
    assert_eq!(sorted([row(3, 0)]), Err(SortError::Invalid));
    let mut scratch = [0; SORT_BYTES];
    let mut sort = Sort::new(&mut scratch);
    for book in 0..599 {
        sort.push(row(book, 1), |_| unreachable!()).unwrap();
    }
    assert_eq!(sort.push(row(599, 1), |_| Err(SortError::Io)), Err(SortError::Io));
    assert_eq!(sort.push(row(600, 1), |_| unreachable!()), Err(SortError::Invalid));
    assert!(matches!(sort.finish(|_| unreachable!()), Err(SortError::Invalid)));
}

#[test]
fn a_short_run_read_cannot_end_the_stream() {
    let mut scratch = [0; SORT_BYTES];
    let mut sort = Sort::new(&mut scratch);
    for book in [2, 1] {
        sort.push(row(book, 1), |_| unreachable!()).unwrap();
    }
    let mut first = [0; 52];
    let runs = sort.finish(|bytes| {
        first.copy_from_slice(&bytes[..52]);
        Ok(())
    }).unwrap();
    let mut heads = [0; MERGE_BYTES];
    let mut merge = runs.merge(&mut heads, |_, out| {
        *out = first;
        Ok(())
    }).unwrap();
    assert_eq!(merge.next(|_, _| Err(SortError::Io)), Err(SortError::Io));
    assert_eq!(merge.next(|_, _| unreachable!()), Err(SortError::Invalid));
}

struct Inputs<I, C, L>(I, C, L);

impl<I, C, L> Streams for Inputs<I, C, L>
where I: Iterator<Item = Observation>, C: Iterator<Item = Carried>, L: Iterator<Item = Observation>,
{
    type Error = ();
    fn inventory(&mut self) -> Result<Option<Observation>, ()> { Ok(self.0.next()) }
    fn carried(&mut self) -> Result<Option<Carried>, ()> { Ok(self.1.next()) }
    fn local(&mut self) -> Result<Option<Observation>, ()> { Ok(self.2.next()) }
}

fn carried(book: u32) -> Carried {
    Carried { source: row(book, 1), replacement: [2; 32] }
}

#[test]
fn merges_over_two_thousand_books_with_carried_sources() {
    let mut input = Inputs(
        (0..2_049).map(|i| row(i, 3)),
        (0..2_049).step_by(2).map(carried),
        (0..2_049).flat_map(|i| [row(i, 1), row(i, 2)]),
    );
    let mut merge = Completeness::new(2_049, 1_025, None);
    for i in 0..2_049 {
        assert_eq!(merge.next(&mut input), Ok(Some(Covered { source: row(i, 3), predecessor: Some([2; 32]) })));
    }
    assert_eq!(merge.next(&mut input), Ok(None));

    let mut input = Inputs([row(8, 3), row(9, 4)].into_iter(), [carried(8)].into_iter(), [].into_iter());
    let mut merge = Completeness::new(2, 1, Some(row(7, 1).book));
    assert_eq!(merge.next(&mut input).unwrap().unwrap().predecessor, Some([2; 32]));
    assert_eq!(merge.next(&mut input).unwrap().unwrap().predecessor, None);
    assert_eq!(merge.next(&mut input), Ok(None));
}

fn error(
    inventory: &[Observation], carried: impl IntoIterator<Item = Carried>, local: &[Observation],
    inventory_left: u32, carried_left: u32,
) -> Error<()> {
    let mut input = Inputs(inventory.iter().copied(), carried.into_iter(), local.iter().copied());
    let mut merge = Completeness::new(inventory_left, carried_left, None);
    loop {
        match merge.next(&mut input) {
            Ok(Some(_)) => {}
            Err(error) => {
                assert_eq!(merge.next(&mut input), Err(Error::Failed));
                return error;
            }
            Ok(None) => panic!("an incomplete inventory reached EOF"),
        }
    }
}

#[test]
fn rejects_unordered_or_duplicate_inventory() {
    for second in [row(2, 3), row(1, 3)] {
        assert_eq!(error(&[row(2, 3), second], [], &[], 2, 0), Error::Order, "inventory order");
    }
}

#[test]
fn rejects_omitted_observations_and_short_pages() {
    assert_eq!(error(&[row(2, 3)], [], &[row(1, 1)], 1, 0), Error::Omitted, "local omission");
    assert_eq!(error(&[row(2, 3)], [carried(1)], &[], 1, 1), Error::Omitted, "carried omission");
    assert_eq!(error(&[], [], &[row(1, 1)], 0, 0), Error::Omitted, "trailing observation");
    assert_eq!(error(&[row(1, 1)], [], &[], 2, 0), Error::Count);
    assert_eq!(error(&[row(1, 1)], [], &[], 1, 1), Error::Count);

    let mut input = Inputs([row(1, 1)].into_iter(), [].into_iter(), [row(2, 1)].into_iter());
    assert_eq!(Completeness::new(1, 0, None).next(&mut input), Err(Error::Omitted),
        "the last source must not authorize a checkpoint with a trailing omission");
}

#[test]
fn rejects_regressions_conflicts_and_unordered_evidence() {
    let source = [row(4, 3)];
    let conflict = Observation { digest: [7; 32], ..row(4, 1) };
    assert_eq!(error(&source, [carried(4)], &[conflict], 1, 1), Error::Conflict);
    let same_revision = Observation { digest: [7; 32], ..source[0] };
    assert_eq!(error(&source, [], &[same_revision], 1, 0), Error::Conflict);
    assert_eq!(error(&source, [], &[row(4, 4)], 1, 0), Error::Regression);
    assert_eq!(error(&[row(4, 1)], [carried(4)], &[], 1, 1), Error::Regression);
    assert_eq!(error(&source, [], &[row(4, 2), row(4, 1)], 1, 0), Error::Order);
    assert_eq!(error(&source, [], &[row(4, 1), row(4, 1)], 1, 0), Error::Order);
    assert_eq!(error(&[row(3, 3), row(4, 3)], [carried(4), carried(3)], &[], 2, 2), Error::Count);
    assert_eq!(error(&[row(4, 3), row(5, 3)], [carried(4), carried(4)], &[], 2, 2), Error::Omitted);
}
