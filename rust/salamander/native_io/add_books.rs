// SPDX-License-Identifier: MIT
//! Synchronous FatFs port for the dedicated Add books boot.
use core::{
    ffi::{CStr, c_char, c_void},
    marker::PhantomData,
    num::NonZeroU32,
    ptr::{self, NonNull},
    slice,
};
use newt_core::add_books::{Admission, Card, CardError, Entry, Opened, Sha256, Space};

const OK: i32 = 0;
const MISSING: i32 = 1;
const TAKEN: i32 = 2;
const DIRECTORY: i32 = 3;
const FILE: i32 = 4;

// SAFETY: these declarations match the synchronous native FatFs adapter ABI.
unsafe extern "C" {
    fn newt_sd_disk_retries(reads: *mut u32, writes: *mut u32);
    fn newt_add_space(free_clusters: *mut u32, cluster_bytes: *mut u32) -> i32;
    fn newt_add_stat(path: *const c_char, bytes: *mut u64) -> i32;
    fn newt_add_check_dir(path: *const c_char) -> i32;
    fn newt_add_list(
        path: *const c_char,
        // SAFETY: the adapter supplies a live name, directory flag, and the caller's context.
        visit_entry: unsafe extern "C" fn(*const u8, usize, bool, *mut c_void) -> bool,
        context: *mut c_void,
    ) -> i32;
    fn newt_add_mkdir(path: *const c_char) -> i32;
    fn newt_add_unlink(path: *const c_char) -> i32;
    fn newt_add_rename(from: *const c_char, to: *const c_char) -> i32;
    fn newt_add_open(path: *const c_char, create: bool, out: *mut *mut c_void, bytes: *mut u64, first_cluster: *mut u32) -> i32;
    fn newt_add_read(file: *mut c_void, data: *mut u8, length: u32) -> i32;
    fn newt_add_write(file: *mut c_void, data: *const u8, length: u32) -> i32;
    fn newt_add_seek(file: *mut c_void, at: u32) -> i32;
    fn newt_add_sync(file: *mut c_void) -> i32;
    fn newt_add_close(file: *mut c_void) -> i32;
}

/// Cumulative SD sector retry counts (`(read_retries, write_and_sync_retries)`).
pub fn disk_retries() -> (u32, u32) {
    let (mut reads, mut writes) = (0, 0);
    // SAFETY: both output slots are live and aligned.
    unsafe { newt_sd_disk_retries(&mut reads, &mut writes) };
    (reads, writes)
}

fn status(result: i32) -> Result<(), CardError> {
    if result == OK { Ok(()) } else { Err(CardError) }
}

pub struct File(NonNull<c_void>);

/// The constructor's sole-writer guarantee applies across W2, W5 and read-back.
pub struct FatCard<H, V> {
    validate: V,
    task: PhantomData<(*mut (), H)>,
}

impl<H, V> FatCard<H, V> {
    /// # Safety
    /// The native port has a mounted FAT volume at drive zero and every call
    /// runs on its owning task with exclusive write access for the visit.
    pub unsafe fn new(validate: V) -> Self {
        Self { validate, task: PhantomData }
    }

    fn open(&mut self, path: &CStr, create: bool) -> Result<Option<Opened<File>>, CardError> {
        let mut handle = ptr::null_mut();
        let mut bytes = 0;
        let mut first_cluster = 0;
        // SAFETY: path is a C string and the output slots are live and aligned.
        let result = unsafe { newt_add_open(path.as_ptr(), create, &mut handle, &mut bytes, &mut first_cluster) };
        match result {
            OK => Ok(Some(Opened {
                file: File(NonNull::new(handle).ok_or(CardError)?),
                bytes,
                first_cluster: NonZeroU32::new(first_cluster),
            })),
            TAKEN if create => Ok(None),
            _ => Err(CardError),
        }
    }
}

impl<H: Sha256, V: FnMut(&CStr, u32) -> Result<Admission, CardError>> Card for FatCard<H, V> {
    type File = File;
    type Hash = H;

    fn space(&mut self) -> Result<Space, CardError> {
        let mut free_clusters = 0;
        let mut cluster_bytes = 0;
        // SAFETY: the card is mounted and both output slots are live and aligned.
        status(unsafe { newt_add_space(&mut free_clusters, &mut cluster_bytes) })?;
        Ok(Space { free_clusters, cluster_bytes })
    }

    fn check_dir(&mut self, path: &CStr) -> Result<(), CardError> {
        // SAFETY: the card is mounted and path is a live C string.
        status(unsafe { newt_add_check_dir(path.as_ptr()) })
    }

    fn visit_dir(
        &mut self,
        path: &CStr,
        visit: &mut dyn FnMut(&[u8], bool) -> bool,
    ) -> Result<bool, CardError> {
        // SAFETY: called only from newt_add_list with a live name and visit pointer.
        unsafe extern "C" fn on_entry(name: *const u8, length: usize, is_dir: bool, context: *mut c_void) -> bool {
            // SAFETY: the port supplies one live FatFs name and the fat-pointer slot below.
            unsafe {
                (*context.cast::<&mut dyn FnMut(&[u8], bool) -> bool>())(
                    slice::from_raw_parts(name, length),
                    is_dir,
                )
            }
        }
        let mut slot: &mut dyn FnMut(&[u8], bool) -> bool = visit;
        // SAFETY: path is NUL-terminated, and the native callback borrows slot
        // synchronously while slot is live.
        match unsafe { newt_add_list(path.as_ptr(), on_entry, (&raw mut slot).cast()) } {
            OK => Ok(true),
            MISSING => Ok(false),
            _ => Err(CardError),
        }
    }

    fn stat(&mut self, path: &CStr) -> Result<Entry, CardError> {
        let mut bytes = 0;
        // SAFETY: path is NUL-terminated and bytes is a live, aligned output.
        match unsafe { newt_add_stat(path.as_ptr(), &mut bytes) } {
            MISSING => Ok(Entry::Missing),
            DIRECTORY => Ok(Entry::Directory),
            FILE => Ok(Entry::File(bytes)),
            _ => Err(CardError),
        }
    }

    fn mkdir(&mut self, path: &CStr) -> Result<(), CardError> {
        // SAFETY: the mounted adapter borrows the NUL-terminated path for this call.
        status(unsafe { newt_add_mkdir(path.as_ptr()) })
    }

    fn remove_stage(&mut self, path: &CStr) -> Result<(), CardError> {
        // SAFETY: the card is mounted and the stage path is NUL-terminated.
        status(unsafe { newt_add_unlink(path.as_ptr()) })
    }

    fn rename_new(&mut self, from: &CStr, to: &CStr) -> Result<(), CardError> {
        // SAFETY: both paths are live C strings on the mounted volume.
        status(unsafe { newt_add_rename(from.as_ptr(), to.as_ptr()) })
    }

    fn create_new(&mut self, path: &CStr) -> Result<Option<File>, CardError> {
        Ok(self.open(path, true)?.map(|opened| opened.file))
    }

    fn open_read(&mut self, path: &CStr) -> Result<Opened<File>, CardError> {
        self.open(path, false)?.ok_or(CardError)
    }

    fn read(&mut self, file: &mut File, out: &mut [u8]) -> Result<usize, CardError> {
        let length = u32::try_from(out.len()).map_err(|_| CardError)?;
        // SAFETY: file owns a live native handle and the buffer is writable for length.
        usize::try_from(unsafe { newt_add_read(file.0.as_ptr(), out.as_mut_ptr(), length) })
            .map_err(|_| CardError)
    }

    fn write(&mut self, file: &mut File, bytes: &[u8]) -> Result<usize, CardError> {
        let length = u32::try_from(bytes.len()).map_err(|_| CardError)?;
        // SAFETY: file owns a live handle and length covers the readable input slice.
        usize::try_from(unsafe { newt_add_write(file.0.as_ptr(), bytes.as_ptr(), length) })
            .map_err(|_| CardError)
    }

    fn sync(&mut self, file: &mut File) -> Result<(), CardError> {
        // SAFETY: file owns a live handle and the mutable borrow excludes concurrent use.
        status(unsafe { newt_add_sync(file.0.as_ptr()) })
    }

    fn close(&mut self, file: File) -> Result<(), CardError> {
        // SAFETY: consuming file passes its unique live handle back for release once.
        status(unsafe { newt_add_close(file.0.as_ptr()) })
    }

    fn validate_epub(&mut self, path: &CStr, bytes: u32) -> Result<Admission, CardError> {
        (self.validate)(path, bytes)
    }
}

/// A positioned source records I/O failures separately from rejected EPUBs.
pub struct Source<'a, Clock> {
    handle: &'a File,
    size: u64,
    fault: bool,
    cancelled: &'a Clock,
}
impl<Clock: Fn() -> bool> newt_core::zip_window::source::BookSource for Source<'_, Clock> {
    fn size(&self) -> u64 { self.size }
    fn read_at(&mut self, at: u64, out: &mut [u8]) -> i32 {
        if self.fault || (self.cancelled)() { return -1; }
        if out.is_empty() || at >= self.size { return 0; }
        // ZIP readers can ask for a full window overlapping EOF. Only a
        // short count within the file's known extent is a card fault.
        let want = out.len().min((self.size - at) as usize);
        let handle = self.handle.0.as_ptr();
        // SAFETY: the source borrows a live file exclusively during the check, and
        // want is bounded by the writable output slice.
        let count = unsafe {
            if newt_add_seek(handle, at as u32) == OK {
                newt_add_read(handle, out.as_mut_ptr(), want as u32)
            } else { -1 }
        };
        self.fault = count != want as i32;
        if self.fault { -1 } else { count }
    }
}

impl<H, V> FatCard<H, V> {
    pub fn check_epub<Clock: Fn() -> bool>(
        &mut self,
        path: &CStr,
        cancelled: &Clock,
        check: impl FnOnce(&mut Source<'_, Clock>) -> bool,
    ) -> Result<Admission, CardError> {
        let Opened { file, bytes: size, .. } = self.open(path, false)?.ok_or(CardError)?;
        let mut source = Source { handle: &file, size, fault: false, cancelled };
        let accepted = check(&mut source);
        let timed_out = cancelled();
        let fault = source.fault;
        // SAFETY: the source borrow has ended and file still owns the handle.
        status(unsafe { newt_add_close(file.0.as_ptr()) })?;
        if fault { return Err(CardError); }
        Ok(if timed_out { Admission::TimedOut }
            else if accepted { Admission::Accepted }
            else { Admission::Rejected })
    }
}
