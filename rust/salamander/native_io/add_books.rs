// SPDX-License-Identifier: MIT
//! Synchronous FatFs port for the dedicated Add books boot.
use core::{
    ffi::{CStr, c_char, c_void},
    marker::PhantomData,
    ptr::{self, NonNull},
    slice,
};
use newt_core::add_books::{Card, CardError, Entry, Sha256, Space};

const OK: i32 = 0;
const MISSING: i32 = 1;
const TAKEN: i32 = 2;
const DIRECTORY: i32 = 3;
const FILE: i32 = 4;

type Count = fn(&[u8]) -> bool;
unsafe extern "C" {
    fn newt_add_space(free_clusters: *mut u32, cluster_bytes: *mut u32) -> i32;
    fn newt_add_stat(path: *const c_char, bytes: *mut u64) -> i32;
    fn newt_add_list(
        path: *const c_char,
        count_name: unsafe extern "C" fn(*const u8, usize, *const c_void) -> bool,
        context: *const c_void,
        count: *mut u32,
    ) -> i32;
    fn newt_add_mkdir(path: *const c_char) -> i32;
    fn newt_add_rename(from: *const c_char, to: *const c_char) -> i32;
    fn newt_add_open(path: *const c_char, create: bool, out: *mut *mut c_void, bytes: *mut u64) -> i32;
    fn newt_add_read(file: *mut c_void, data: *mut u8, length: u32) -> i32;
    fn newt_add_write(file: *mut c_void, data: *const u8, length: u32) -> i32;
    fn newt_add_sync(file: *mut c_void) -> i32;
    fn newt_add_close(file: *mut c_void) -> i32;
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

    fn open(&mut self, path: &CStr, create: bool) -> Result<Option<(File, u64)>, CardError> {
        let mut handle = ptr::null_mut();
        let mut size = 0;
        // The raw handle crosses the boundary only on success, and is closed once.
        let result = unsafe { newt_add_open(path.as_ptr(), create, &mut handle, &mut size) };
        match result {
            OK => Ok(Some((File(NonNull::new(handle).ok_or(CardError)?), size))),
            TAKEN if create => Ok(None),
            _ => Err(CardError),
        }
    }
}

impl<H: Sha256, V: FnMut(&CStr, u32) -> Result<bool, CardError>> Card for FatCard<H, V> {
    type File = File;
    type Hash = H;

    fn space(&mut self) -> Result<Space, CardError> {
        let mut free_clusters = 0;
        let mut cluster_bytes = 0;
        status(unsafe { newt_add_space(&mut free_clusters, &mut cluster_bytes) })?;
        Ok(Space { free_clusters, cluster_bytes })
    }

    fn list(&mut self, path: &CStr, count: Count) -> Result<Option<u32>, CardError> {
        unsafe extern "C" fn count_name(name: *const u8, length: usize, context: *const c_void) -> bool {
            // The port supplies one live FatFs entry and calls back synchronously.
            unsafe { (*context.cast::<Count>())(slice::from_raw_parts(name, length)) }
        }
        let mut total = 0;
        match unsafe { newt_add_list(path.as_ptr(), count_name, (&raw const count).cast(), &mut total) } {
            OK => Ok(Some(total)),
            MISSING => Ok(None),
            _ => Err(CardError),
        }
    }

    fn stat(&mut self, path: &CStr) -> Result<Entry, CardError> {
        let mut bytes = 0;
        match unsafe { newt_add_stat(path.as_ptr(), &mut bytes) } {
            MISSING => Ok(Entry::Missing),
            DIRECTORY => Ok(Entry::Directory),
            FILE => Ok(Entry::File(bytes)),
            _ => Err(CardError),
        }
    }

    fn mkdir(&mut self, path: &CStr) -> Result<(), CardError> {
        status(unsafe { newt_add_mkdir(path.as_ptr()) })
    }

    fn rename_new(&mut self, from: &CStr, to: &CStr) -> Result<(), CardError> {
        status(unsafe { newt_add_rename(from.as_ptr(), to.as_ptr()) })
    }

    fn create_new(&mut self, path: &CStr) -> Result<Option<File>, CardError> {
        Ok(self.open(path, true)?.map(|(file, _)| file))
    }

    fn open_read(&mut self, path: &CStr) -> Result<(File, u64), CardError> {
        self.open(path, false)?.ok_or(CardError)
    }

    fn read(&mut self, file: &mut File, out: &mut [u8]) -> Result<usize, CardError> {
        let length = u32::try_from(out.len()).map_err(|_| CardError)?;
        usize::try_from(unsafe { newt_add_read(file.0.as_ptr(), out.as_mut_ptr(), length) })
            .map_err(|_| CardError)
    }

    fn write(&mut self, file: &mut File, bytes: &[u8]) -> Result<usize, CardError> {
        let length = u32::try_from(bytes.len()).map_err(|_| CardError)?;
        usize::try_from(unsafe { newt_add_write(file.0.as_ptr(), bytes.as_ptr(), length) })
            .map_err(|_| CardError)
    }

    fn sync(&mut self, file: &mut File) -> Result<(), CardError> {
        status(unsafe { newt_add_sync(file.0.as_ptr()) })
    }

    fn close(&mut self, file: File) -> Result<(), CardError> {
        status(unsafe { newt_add_close(file.0.as_ptr()) })
    }

    fn validate_epub(&mut self, path: &CStr, bytes: u32) -> Result<bool, CardError> {
        (self.validate)(path, bytes)
    }
}
