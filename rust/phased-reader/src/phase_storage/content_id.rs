// SPDX-License-Identifier: MIT
//! One complete Model 2 pass over a verified, already-open EPUB.
use super::{Parts, ReadScope, io};
use crate::{imported_revision::{Digest, RevisionHasher}, reader::query_book_index};
use newt_core::{
    admission::Yield, book_index::{Member, NONE}, book_semantic_index::Counter,
    canonical::{semantic_count_member, semantic_validate}, member_check::check_indexed,
    package_parsers::Workflow, phased_metadata::admissible_href, progress::COUNTING_MODEL,
    xml_input::c_bytes, xml_session::{ParserBackend, SourcePolicy},
    zip_record_rules::{EPUB_MAX_EXPANDED_BYTES, EPUB_MAX_MEMBER_BYTES},
    zip_container::{Directory, Status, locate}, zip_window::source::BookSource,
};

const _: () = assert!(COUNTING_MODEL == 2);

// Batch the parser's bytes into SHA blocks before crossing the SDK boundary.
struct Stream<'a> {
    hash: &'a mut dyn RevisionHasher,
    block: [u8; 64],
    used: usize,
}
impl Stream<'_> {
    fn push(&mut self, byte: u8) -> bool {
        self.block[self.used] = byte;
        self.used += 1;
        if self.used < self.block.len() { return true; }
        self.used = 0;
        self.hash.update(&self.block)
    }
    fn write(&mut self, bytes: &[u8]) -> Result<(), Status> {
        if bytes.iter().all(|&b| self.push(b)) { Ok(()) } else { Err(Status::IoError) }
    }
}

/// The caller owns the source verification scope and must confirm it is
/// still live before publishing the result. No partial identity is valid.
#[inline(never)]
pub fn content_id_v2(
    source: &mut dyn BookSource, digest: &Digest, store: &mut impl ReadScope,
    backend: &mut impl ParserBackend, policy: &dyn SourcePolicy, on_yield: Yield<'_>,
    scratch: &mut [u8], hash: &mut dyn RevisionHasher,
) -> Result<Digest, Status> {
    let bytes = source.size();
    let mut zip = Directory::default();
    let status = locate(source, Parts(scratch).fixed()?, &mut zip);
    if status != Status::Ok { return Err(status); }
    // The verified index window and inflater cannot fit together below
    // the retained stylesheet. Only a small batch survives the handoff.
    let mut parts = Parts(scratch);
    let batch = parts.array::<Member>(16)?;
    let name = parts.fixed::<512>()?;
    let mut stream = Stream { hash, block: [0; 64], used: 0 };
    if !stream.hash.begin() { return Err(Status::IoError); }
    stream.write(b"newt-content-id\0")?;
    stream.write(&COUNTING_MODEL.to_le_bytes())?;
    let mut spine = 0;
    let mut spines = 0;
    let mut remaining = EPUB_MAX_EXPANDED_BYTES;
    loop {
        if policy.cancelled() { return Err(Status::Stale); }
        let count = query_book_index(source, store, digest, parts.0, |book, store| {
            let total = book.header().spine;
            if spine == 0 {
                spines = total;
            } else if total != spines { return Err(Status::Stale); }
            let count = batch.len().min((total - spine) as usize);
            for (i, slot) in batch[..count].iter_mut().enumerate() {
                if policy.cancelled() { return Err(Status::Unsupported); }
                let item = book.spine(store, spine + i as u32).ok_or(Status::IoError)?;
                if item.member == NONE { return Err(Status::NotFound); }
                *slot = book.member(store, item.member).ok_or(Status::IoError)?;
            }
            Ok(count)
        })?;
        if spine == 0 { stream.write(&spines.to_le_bytes())?; }
        let r = io(&mut Parts(parts.0), backend)?;
        let mut xml = Workflow { source: &mut *source, backend: r.backend, decoder: r.decoder,
            buffer: r.xml_buffer, filter: r.filter, policy: Some(policy) };
        for member in &batch[..count] {
            if policy.cancelled() || !matches!(member.method, 0 | 8) || member.uncompressed > EPUB_MAX_MEMBER_BYTES {
                return Err(Status::Unsupported);
            }
            remaining = remaining.checked_sub(u64::from(member.uncompressed)).ok_or(Status::Unsupported)?;
            let entry = check_indexed(xml.source, member, None, name, zip.offset)?;
            if !admissible_href(c_bytes(name), name.len()) { return Err(Status::Unsupported); }
            stream.write(&[1])?;
            stream.write(&spine.to_le_bytes())?;
            let units = semantic_count_member(&mut xml, &entry, on_yield,
                Counter::streaming(&mut |byte| stream.push(byte)))?;
            let status = semantic_validate(xml.source, bytes);
            if status != Status::Ok { return Err(status); }
            stream.write(&[0, 3])?;
            stream.write(&units.to_le_bytes())?;
            spine += 1;
        }
        if spine == spines { break; }
    }
    let mut result = [0; 32];
    if policy.cancelled() || (stream.used != 0 && !stream.hash.update(&stream.block[..stream.used]))
        || !stream.hash.finish(&mut result) || result == [0; 32] { return Err(Status::IoError); }
    Ok(result)
}
