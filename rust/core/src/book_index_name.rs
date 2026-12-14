//! One FAT directory entry for every kind of index file. The lossy filename
//! never grants identity; the envelope and index header bind the full digest.
use super::Digest;
use crate::cache_names::{
    namespace::Form,
    short_name::{ShortKind, ShortName},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileKind { Index, Temporary, Work, Backup }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileName(ShortName);
impl FileName {
    pub fn new(digest:&Digest,kind:FileKind)->Self {
        let short = match kind {
            FileKind::Index => ShortName::for_index(digest, Form::Canonical),
            FileKind::Backup => ShortName::for_index(digest, Form::Backup),
            FileKind::Temporary => ShortName::for_index(digest, Form::Temporary),
            FileKind::Work => ShortName::for_index_work(digest),
        };
        Self(short)
    }
    pub fn parse(bytes:&[u8])->Option<Self> {
        let short=ShortName::parse(bytes)?;
        if short.kind()!=ShortKind::Index {return None;}
        Some(Self(short))
    }
    pub fn kind(&self)->FileKind {
        match &self.0.as_bytes()[9..] {b"IDX"=>FileKind::Index,b"TMP"=>FileKind::Temporary,b"WRK"=>FileKind::Work,_=>FileKind::Backup}
    }
    pub fn with_kind(self,kind:FileKind)->Self {
        let short = match kind {
            FileKind::Index => self.0.with_form(Form::Canonical),
            FileKind::Backup => self.0.with_form(Form::Backup),
            FileKind::Temporary => self.0.with_form(Form::Temporary),
            FileKind::Work => self.0.with_index_work(),
        };
        Self(short)
    }
    pub fn as_short(self) -> ShortName { self.0 }
    pub fn as_bytes(&self)->&[u8;12] { self.0.as_bytes() }
    pub fn as_str(&self)->&str { self.0.as_str() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base32_uses_exactly_the_first_forty_digest_bits() {
        assert_eq!(FileName::new(&[0;32],FileKind::Index).as_bytes(),b"AAAAAAAA.IDX");
        assert_eq!(FileName::new(&[255;32],FileKind::Index).as_bytes(),b"77777777.IDX");
        let mut digest=[0;32];digest[..5].copy_from_slice(&[0,1,2,3,4]);
        assert_eq!(FileName::new(&digest,FileKind::Index).as_bytes(),b"AAAQEAYE.IDX");
        let original=FileName::new(&digest,FileKind::Index);
        digest[31]^=1;
        assert_eq!(FileName::new(&digest,FileKind::Index),original,"filename collisions are intentional, identity is not the filename");
    }
    #[test]
    fn every_file_kind_is_one_uppercase_eight_dot_three_name() {
        let canonical=FileName::new(&[37;32],FileKind::Index);
        for kind in [FileKind::Index,FileKind::Temporary,FileKind::Work,FileKind::Backup] {
            let name=canonical.with_kind(kind);
            assert_eq!(name.kind(),kind);
            assert_eq!(FileName::parse(name.as_bytes()),Some(name));
            assert_eq!(name.as_str().len(),12);
            assert_eq!(&name.as_bytes()[..8],&canonical.as_bytes()[..8]);
        }
    }
    #[test]
    fn malformed_and_long_names_are_not_short_index_files() {
        for bytes in [b"AAAAAAAA.idx".as_slice(),b"aaaaAAAA.IDX",b"AAAAAAA1.IDX",b"AAAAAAA8.IDX",b"AAAAAAA/.IDX",b"AAAAAAA.IDX",b"AAAAAAAA.IDX.bak",b"AAAAAAAA.00000000.tmp",b"AAAAAAAA.TXT"] {
            assert_eq!(FileName::parse(bytes),None);
        }
    }
}
