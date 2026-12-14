//! Chapter cache page-entry census over a directory walker. MIT.
//! Directory/Native keep the existing host UTF-8 pathname contract. The SDK's
//! FatFs metadata walk is a later native boundary; no SDK cost is claimed here.
#![forbid(unsafe_code)]
use crate::{Authority, Error, Kind, MissingProbe, Native};
use crate::page_entries::{PageEntries, PageEntry as Entry};
use newt_core::{cache_names::{namespace::{self as names, Form, Kind as NameKind, PageCacheNeed, PageName}, short_name::{ShortKind, ShortName}}, reader_scheduler::YieldCadence};

/// Idle index trimming sets the newly published index aside entirely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinnedAccounting { Count, Exclude }

/// One quota folder, evicted oldest-written first (FAT does not refresh
/// times on reads). Other known cache names rank as legacy and go first.
/// Rebuilt backups (`.FBK` / `.BAK`) age out like ordinary entries so an
/// orphan backup never wedges a quota slot forever.
#[derive(Clone, Copy, Debug)]
pub struct Policy {
    pub folder: &'static str,
    pub kind: NameKind,
    pub quota: u64,
    /// Hard file cap; `entry_grant` leaves a reserve below it.
    pub entry_cap: u32,
    pub entry_grant: u8,
    /// Free credit units a writer needs for one largest file.
    pub required_units: u8,
    pub pinned_accounting: PinnedAccounting,
}
pub const PAGES: Policy = Policy {
    folder: "/Pages", kind: NameKind::Page, quota: names::PAGE_QUOTA,
    entry_cap: names::PAGE_ENTRY_CAP, entry_grant: names::PAGE_ENTRY_GRANT,
    required_units: names::PAGE_REQUIRED_UNITS, pinned_accounting: PinnedAccounting::Count,
};
pub const INDEXES: Policy = Policy {
    folder: "/Index", kind: NameKind::Index, quota: names::INDEX_QUOTA,
    entry_cap: names::INDEX_ENTRY_CAP, entry_grant: names::INDEX_ENTRY_GRANT,
    required_units: names::INDEX_REQUIRED_UNITS, pinned_accounting: PinnedAccounting::Count,
};

/// The open path frees only what the hard cap needs. A spilled build holds its
/// `.WRK` and the index `.TMP` at once, so it reserves two slots under the cap.
pub const INDEX_WRITE: Policy = Policy { entry_grant: (names::INDEX_ENTRY_CAP - 1) as u8, ..INDEXES };
/// Reproduce the pre-write kept set with the newly published index set aside.
pub const INDEX_TRIM: Policy = Policy { pinned_accounting: PinnedAccounting::Exclude, ..INDEXES };

pub struct Request<'a> {
    pub policy: &'a Policy,
    pub root: Option<&'a str>,
    pub cancel: &'a dyn Authority,
    pub clock: Option<fn() -> u32>,
    pub wait: Option<fn()>,
    pub pinned: Option<&'a [u8]>,
    pub need: Option<&'a PageCacheNeed>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grant {
    pub units: u8,
    pub entries: u8,
    pub outcome: MissingProbe,
    #[cfg(feature = "page-turn-trace")]
    pub files: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SweepFolder { Meta, Imported }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SweepOutcome { Clean, More, Stopped, Failed }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SweepStage {
    Pending,
    Meta,
    Imported { failed: bool },
    Done,
}

/// Bounded idle migration state for sweeping pre-P2b long-named files in
/// `Cache/Meta/` and `Cache/Imported/`. Bound to the SD mount generation so a
/// partial sweep on one card can never carry over to a swapped card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegacySweep {
    stage: SweepStage,
    mount: Option<u16>,
}
impl LegacySweep {
    pub const fn new() -> Self { Self { stage: SweepStage::Pending, mount: None } }
    /// Reset any in-progress or completed sweep when the SD mount changes or
    /// card authority is lost.
    pub fn observe_mount(&mut self, mount: u16, card_missing: bool) {
        if card_missing || self.mount != Some(mount) {
            self.stage = SweepStage::Pending;
            self.mount = (!card_missing).then_some(mount);
        }
    }
    pub fn reset(&mut self) {
        *self = Self::new();
    }
}
impl Default for LegacySweep {
    fn default() -> Self { Self::new() }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
/// `Page` is a canonical or backup file of the policy's own kind (a page or an index).
enum Rank { #[default] None, Page, Legacy, Temporary }
#[derive(Clone, Copy, Default)]
struct Victim { name: u64, bytes: u64, time: i64, rank: Rank }
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass { Names, Sizes }
const VICTIMS: usize = 8;
struct Census<'a, 'folder> {
    request: Request<'a>,
    cadence: YieldCadence,
    folder: Option<&'folder core::ffi::CStr>,
    victim: [Victim; VICTIMS],
    total: u64, count: u32, deleted: u32,
    victims: usize, met: usize, entries: u8,
    pass: Pass, valid: bool, outcome: MissingProbe,
}
impl<'a, 'folder> Census<'a, 'folder> {
    fn new(request: Request<'a>, folder: Option<&'folder core::ffi::CStr>) -> Self {
        Self { request, cadence: YieldCadence::new(), folder,
            victim: [Victim::default();VICTIMS], total:0, count:0, deleted:0,
            victims:0, met:0, entries:0, pass:Pass::Names, valid:folder.is_some(), outcome:MissingProbe::Ready }
    }
    fn result(&mut self, good: bool) -> bool {
        if !good && self.outcome == MissingProbe::Ready { self.outcome = MissingProbe::Denied; }
        good
    }
    fn poll(&mut self) -> bool {
        if self.outcome != MissingProbe::Ready { return false; }
        if self.request.cancel.cancelled() { self.outcome = MissingProbe::Stopped; return false; }
        if let (Some(clock),Some(wait)) = (self.request.clock,self.request.wait) {
            self.cadence.service(clock(),wait,clock);
        }
        let good = !self.request.cancel.cancelled();
        if !good { self.outcome = MissingProbe::Stopped; }
        good
    }
    fn grant<N: PageEntries>(&mut self, native: &mut N) -> u8 {
        if !self.valid || !self.poll() { return 0; }
        loop {
            if !self.scan(native) { return 0; }
            if self.victims != 0 { continue; }
            let policy = self.request.policy;
            let free = policy.quota.saturating_sub(self.total);
            let units = free/u64::from(names::PAGE_CREDIT_UNIT);
            self.entries = if self.count < u32::from(policy.entry_grant) {
                policy.entry_grant-self.count as u8
            } else { 0 };
            if units < u64::from(policy.required_units) { self.entries = 0; }
            return if self.entries != 0 { units.min(127) as u8 } else { 0 };
        }
    }
    fn scan<N: PageEntries>(&mut self, native: &mut N) -> bool {
        self.total=0;self.count=0;self.met=0;
        if !self.poll() { return false; }
        let Some(folder) = self.folder else { return self.result(false); };
        let Ok(folder_text)=folder.to_str() else { return self.result(false); };
        let found=native.stat(folder_text,true);
        let good=matches!(found,Ok(stat) if stat.kind==Kind::Directory) || matches!(found,Err(Error::Missing));
        if !self.result(good) || !self.poll() { return false; }
        if found.is_err() { return self.result(self.victims==0); }
        self.pass=Pass::Names;
        let named=self.read_entries(native,self.victims!=0);
        if !self.result(named) || !self.poll() { return false; }
        self.pass=Pass::Sizes;
        let sized=self.read_entries(native,true);
        self.result(sized) && self.poll()
    }
    fn make_path<'p>(folder: Option<&core::ffi::CStr>, name: &[u8], buf: &'p mut [u8; 400]) -> Option<&'p str> {
        let folder = folder?.to_bytes();
        let folder_bytes = folder.len();
        let bytes = folder_bytes.checked_add(1)?.checked_add(name.len())?;
        if bytes >= buf.len() { return None; }
        buf[..folder_bytes].copy_from_slice(folder);
        buf[folder_bytes] = b'/';
        buf[folder_bytes + 1..bytes].copy_from_slice(name);
        core::str::from_utf8(&buf[..bytes]).ok()
    }
    fn read_entries<N: PageEntries>(&mut self,native:&mut N,sized:bool)->bool {
        let Some(folder)=self.folder else { return false; };
        native.walk_entries(folder,sized,&mut |operation,entry| self.visit(operation,entry))
    }
    fn visit<N: Native>(&mut self,native:&mut N,entry:Entry<'_>)->bool {
        if !self.poll() { return false; }
        let Some(name)=entry.name else {
            if self.pass==Pass::Sizes { return self.sizes_done(); }
            if !self.result(self.met==self.victims) { return false; }
            self.victims=0;return true;
        };
        let raw=PageName::parse(Some(name));
        let obsolete_index=self.request.policy.kind==NameKind::Index
            && ShortName::parse(name).is_none_or(|s|s.kind()!=ShortKind::Index);
        let obsolete_page=self.request.policy.kind==NameKind::Page
            && raw.legacy && raw.kind!=NameKind::Unknown;
        let obsolete=obsolete_index || obsolete_page;
        // Pre-P2b long-named files in Index/ or Pages/ are never read; sweep
        // them at most one victim bank per census when uncrowded to bound
        // migration work and cancellation latency, while still counting them
        // against quota and entry caps.
        let parsed=if obsolete {PageName {kind:self.request.policy.kind,form:Form::Temporary,legacy:true}}
            else {raw};
        if parsed.kind==NameKind::Unknown { return false; }
        if self.pass==Pass::Names {
            if let Some(index)=self.pending(name) { return self.remove(native,&entry,index); }
            return true;
        }
        if self.request.policy.pinned_accounting == PinnedAccounting::Exclude && self.pinned(name) {
            return self.result(entry.regular);
        }
        let good=entry.regular && names::add(&mut self.total,entry.bytes);
        if !self.result(good) { return false; }
        self.count=self.count.wrapping_add(1);
        if !obsolete || self.deleted<VICTIMS as u32 {self.consider(&entry,parsed);}
        true
    }
    fn sizes_done(&mut self)->bool {
        let (mut count,mut total,mut keep)=(self.count,self.total,0);
        let need=self.request.need.map_or(1,|n|n.files);
        let policy=self.request.policy;
        while keep<self.victims {
            let rank=self.victim[keep].rank;
            if rank!=self.victim[0].rank { break; }
            let crowded=count.wrapping_add(u32::from(need))>u32::from(policy.entry_grant)
                || total>policy.quota || u64::from(policy.required_units)*u64::from(names::PAGE_CREDIT_UNIT)>policy.quota-total;
            if (rank!=Rank::Temporary && !crowded) || (rank==Rank::Page && count>policy.entry_cap && policy.kind!=NameKind::Index) { break; }
            count=count.wrapping_sub(1);total=total.wrapping_sub(self.victim[keep].bytes);keep+=1;
        }
        self.victims=keep;true
    }
    fn pending(&self,name:&[u8])->Option<usize> {
        let hash=name_hash(name);
        (0..self.victims).find(|&i|self.victim[i].rank!=Rank::None && self.victim[i].name==hash)
    }
    #[inline(never)]
    fn remove<N: Native>(&mut self,native:&mut N,entry:&Entry<'_>,index:usize)->bool {
        let Some(name)=entry.name else { return self.result(false); };
        let victim=self.victim[index];
        let mut buf=[0u8;400];
        let path=Self::make_path(self.folder,name,&mut buf);
        let good=entry.regular && entry.bytes==victim.bytes && entry.time==victim.time
            && path.is_some() && self.deleted<self.request.policy.entry_cap;
        if !self.result(good) || !self.poll() { return false; }
        let Some(path) = path else { return false; };
        let removed=native.unlink(path).is_ok();
        if !self.result(removed) { return false; }
        self.victim[index].rank=Rank::None;self.met+=1;self.deleted=self.deleted.wrapping_add(1);
        self.poll()
    }
    fn pinned(&self, name: &[u8]) -> bool {
        self.request.pinned == Some(name)
    }
    fn consider(&mut self,entry:&Entry<'_>,parsed:PageName) {
        let Some(name)=entry.name else { return; };
        let pinned=self.pinned(name);
        let page=parsed.kind==self.request.policy.kind;
        let rank=if page && parsed.form==Form::Temporary { Rank::Temporary }
            else if !page { Rank::Legacy }
            else if parsed.form==Form::Canonical || parsed.form==Form::Backup { Rank::Page }
            else { Rank::None };
        let kept=rank==Rank::Page
            && ShortName::parse(name).is_some_and(|s|self.request.need
                .is_some_and(|n|n.keep.may_contain(s.with_form(Form::Canonical).as_bytes())));
        if rank==Rank::None || (rank==Rank::Page && pinned) || kept { return; }
        let candidate=Victim{name:name_hash(name),bytes:entry.bytes,time:entry.time,rank};
        let mut at=self.victims;
        while at!=0 && before(&candidate,&self.victim[at-1]) { at-=1; }
        if at==VICTIMS { return; }
        if self.victims<VICTIMS { self.victims+=1; }
        for i in (at+1..self.victims).rev() { self.victim[i]=self.victim[i-1]; }
        self.victim[at]=candidate;
    }
}
fn name_hash(name:&[u8])->u64 {
    name.iter().fold(14695981039346656037,|v,b|(v^u64::from(*b)).wrapping_mul(1099511628211))
}
fn before(a:&Victim,b:&Victim)->bool {
    if a.rank!=b.rank { a.rank>b.rank }
    else if a.rank!=Rank::Temporary && a.time!=b.time { a.time<b.time }
    else { a.name<b.name }
}
fn folder_cstr<'b>(root: Option<&str>, leaf: &[u8], buf: &'b mut [u8; 192]) -> Option<&'b core::ffi::CStr> {
    let root = root?;
    let bytes = root.len().checked_add(leaf.len())?;
    if bytes >= buf.len() { return None; }
    buf[..root.len()].copy_from_slice(root.as_bytes());
    buf[root.len()..bytes].copy_from_slice(leaf);
    buf[bytes] = 0;
    core::ffi::CStr::from_bytes_with_nul(&buf[..=bytes]).ok()
}
/// A complete scan with no selected victims is the only grant authority.
pub fn entry_census<N: PageEntries>(native:&mut N,request:Request<'_>)->Grant {
    // The same frozen 192-byte folder backing, outside the mutably visited state.
    let mut folder=[0;192];
    let folder=folder_cstr(request.root,request.policy.folder.as_bytes(),&mut folder);
    let mut census=Census::new(request,folder);
    let units=census.grant(native);
    let outcome=if units>=census.request.policy.required_units { MissingProbe::Ready }
        else if census.outcome==MissingProbe::Stopped { MissingProbe::Stopped } else { MissingProbe::Denied };
    Grant {
        units,
        entries: if units != 0 { census.entries } else { 0 },
        outcome,
        #[cfg(feature = "page-turn-trace")]
        files: census.count,
    }
}

fn legacy_or_temp_for(folder: SweepFolder, name: &[u8], bytes: u64) -> bool {
    let parsed = PageName::parse(Some(name));
    // Keep possible v0.14.1 records and backups for Home and rollback. Even
    // the smallest (an 80-byte estimate) must have an NTCC footer.
    if folder == SweepFolder::Meta && parsed.form != Form::Temporary
        && bytes >= 80 + u64::from(crate::chapter_cache::FOOTER_BYTES) {
        return false;
    }
    let belongs = match folder {
        SweepFolder::Meta => matches!(parsed.kind, NameKind::Progress | NameKind::Semantic | NameKind::Identity),
        SweepFolder::Imported => matches!(parsed.kind, NameKind::Receipt | NameKind::SourceHints),
    };
    belongs && (parsed.legacy || parsed.form == Form::Temporary)
}

/// Bounded one-time migration sweep for `Cache/Meta/` and `Cache/Imported/`:
/// removes up to `VICTIMS` obsolete long-named files or orphan temporaries
/// in one `sized=true` pass (verifying regular files before unlink). Live 8.3
/// canonical/backup records and unknown files are never touched.
/// Caller invariant: no `Meta/` or `Imported/` temporary outlives its
/// synchronous save or `open_physical`, so no live temp exists during idle.
#[inline(never)]
pub fn sweep_legacy_folder<N: PageEntries>(
    native: &mut N,
    root: Option<&str>,
    target: SweepFolder,
    cancel: &dyn Authority,
    clock: Option<fn() -> u32>,
    wait: Option<fn()>,
) -> SweepOutcome {
    if cancel.cancelled() { return SweepOutcome::Stopped; }
    let leaf = match target {
        SweepFolder::Meta => b"/Meta".as_slice(),
        SweepFolder::Imported => b"/Imported".as_slice(),
    };
    let mut folder_buf = [0u8; 192];
    let Some(folder) = folder_cstr(root, leaf, &mut folder_buf) else { return SweepOutcome::Failed; };
    let Ok(folder_text) = folder.to_str() else { return SweepOutcome::Failed; };
    match native.stat(folder_text, true) {
        Ok(stat) if stat.kind == Kind::Directory => {}
        Err(Error::Missing) => return SweepOutcome::Clean,
        _ => return SweepOutcome::Failed,
    }
    let cadence = YieldCadence::new();
    let mut deleted: u32 = 0;
    let mut more = false;
    let mut failed = false;
    let mut stopped = false;
    let mut path_buf = [0u8; 400];
    let walked = native.walk_entries(folder, true, &mut |native, entry| {
        if cancel.cancelled() { stopped = true; return false; }
        if let (Some(clock), Some(wait)) = (clock, wait) {
            cadence.service(clock(), wait, clock);
        }
        if cancel.cancelled() { stopped = true; return false; }
        let Some(name) = entry.name else { return true; };
        if !legacy_or_temp_for(target, name, entry.bytes) { return true; }
        if deleted >= VICTIMS as u32 {
            more = true;
            return false;
        }
        if !entry.regular {
            failed = true;
            return false;
        }
        let Some(path) = Census::make_path(Some(folder), name, &mut path_buf) else {
            failed = true;
            return false;
        };
        if cancel.cancelled() { stopped = true; return false; }
        if !matches!(native.unlink(path), Ok(()) | Err(Error::Missing)) {
            failed = true;
            return false;
        }
        deleted += 1;
        true
    });
    if stopped || cancel.cancelled() { SweepOutcome::Stopped }
    else if failed || (!walked && !more) { SweepOutcome::Failed }
    else if more { SweepOutcome::More }
    else { SweepOutcome::Clean }
}

/// Advance the one-time pre-P2b legacy LFN migration sweep for `Cache/Meta/`
/// and `Cache/Imported/`. After both folders sweep cleanly, persists
/// `Cache/SHORT83.OK` so subsequent boots stay O(1) (`0` directory walks).
/// Post-migration deterministic 8.3 temporaries self-reclaim on next save.
pub fn legacy_sweep_step<N: PageEntries>(
    native: &mut N,
    root: Option<&str>,
    state: &mut LegacySweep,
    cancel: &dyn Authority,
    clock: Option<fn() -> u32>,
    wait: Option<fn()>,
) {
    if state.stage == SweepStage::Done || cancel.cancelled() { return; }
    if state.stage == SweepStage::Pending {
        let mut buf = [0u8; 192];
        if let Some(path) = folder_cstr(root, b"/SHORT83.OK", &mut buf).and_then(|c| c.to_str().ok()) {
            if matches!(native.stat(path, true), Ok(crate::Stat { kind: Kind::Regular, .. })) {
                state.stage = SweepStage::Done;
                return;
            }
        }
        state.stage = SweepStage::Meta;
    }
    if state.stage == SweepStage::Meta {
        match sweep_legacy_folder(native, root, SweepFolder::Meta, cancel, clock, wait) {
            SweepOutcome::Clean => state.stage = SweepStage::Imported { failed: false },
            SweepOutcome::Failed => state.stage = SweepStage::Imported { failed: true },
            SweepOutcome::More | SweepOutcome::Stopped => return,
        }
    }
    if let SweepStage::Imported { failed } = state.stage {
        if cancel.cancelled() { return; }
        match sweep_legacy_folder(native, root, SweepFolder::Imported, cancel, clock, wait) {
            SweepOutcome::Clean => {
                if !failed {
                    let mut buf = [0u8; 192];
                    if let Some(path) = folder_cstr(root, b"/SHORT83.OK", &mut buf).and_then(|c| c.to_str().ok()) {
                        if let Ok(fd) = native.open(path, crate::Open::CreateExclusive) {
                            let _ = native.close(fd);
                        }
                    }
                }
                state.stage = SweepStage::Done;
            }
            SweepOutcome::Failed => state.stage = SweepStage::Done,
            SweepOutcome::More | SweepOutcome::Stopped => {}
        }
    }
}
