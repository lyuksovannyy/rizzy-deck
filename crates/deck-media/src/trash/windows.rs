//! The Recycle Bin. Not run on this OS yet.
//!
//! `IFileOperation` tells a listener what it is about to do with each file. Where it would delete one for good, as on a
//! drive without a Recycle Bin, the listener refuses, and the file stays.

#![allow(unsafe_code)]

use super::{Trash, TrashError, Trashed};
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use windows::Win32::Foundation::E_ABORT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FOF_NO_UI, FOF_NOCONFIRMATION, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation,
    IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
    SHCreateItemFromParsingName, SIGDN_FILESYSPATH, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, Ref, Result as WinResult, implement};

pub struct RecycleBin;

impl Trash for RecycleBin {
    fn put(&self, file: &Path) -> Result<Trashed, TrashError> {
        let original = std::path::absolute(file)?;
        original
            .symlink_metadata()
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => TrashError::Gone,
                _ => TrashError::Io(error),
            })?;
        let own = original.clone();
        // Extensions of the shell need a thread with an apartment, whatever that of the caller has.
        let thread = std::thread::Builder::new().name("recycle-bin".into());
        let done = thread.spawn(move || in_apartment(&own))?.join();
        let file = done.map_err(|_| io::Error::other("the Recycle Bin failed"))??;
        let note = note_of(&file);
        Ok(Trashed {
            original,
            file,
            note,
        })
    }
}

/// "$RABC.jpg" is a file, and "$IABC.jpg" beside it says where it was.
fn note_of(file: &Path) -> Option<PathBuf> {
    let name = file.file_name()?.to_str()?;
    let note = file.with_file_name(format!("$I{}", name.strip_prefix("$R")?));
    note.exists().then_some(note)
}

fn in_apartment(file: &Path) -> Result<PathBuf, TrashError> {
    // SAFETY: the reserved pointer is null, and a successful call is balanced below on the same thread, after
    // `recycle` has dropped its objects.
    let started =
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let done = recycle(file);
    if started.is_ok() {
        // SAFETY: balances the successful `CoInitializeEx` above.
        unsafe { CoUninitialize() };
    }
    done
}

fn recycle(file: &Path) -> Result<PathBuf, TrashError> {
    let found = Rc::new(Found::default());
    let done = run(file, &found);
    if found.has_no_bin.get() {
        return Err(TrashError::NoTrash);
    }
    if let Some(place) = found.place.take() {
        return Ok(place);
    }
    // The words of the system may name the file.
    let why = match done {
        Err(error) => format!("Windows refused it with {}", error.code()),
        Ok(()) => "Windows does not say where the file is".to_owned(),
    };
    Err(io::Error::other(why).into())
}

fn run(file: &Path, found: &Rc<Found>) -> WinResult<()> {
    let name = HSTRING::from(file.as_os_str());
    let sink: IFileOperationProgressSink = Listener(found.clone()).into();
    // SAFETY: COM is initialized on this thread by `in_apartment`; the arguments live through the calls, and the
    // interfaces are released when dropped.
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        operation.SetOperationFlags(
            FOF_NO_UI | FOF_NOCONFIRMATION | FOFX_EARLYFAILURE | FOFX_RECYCLEONDELETE,
        )?;
        let item: IShellItem = SHCreateItemFromParsingName(&name, None)?;
        operation.DeleteItem(&item, &sink)?;
        operation.PerformOperations()
    }
}

/// What the listener has heard.
#[derive(Default)]
struct Found {
    /// The file would have been deleted for good.
    has_no_bin: Cell<bool>,
    /// Where it is now.
    place: RefCell<Option<PathBuf>>,
}

#[implement(IFileOperationProgressSink)]
struct Listener(Rc<Found>);

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Listener_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<'_, IShellItem>) -> WinResult<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            self.0.has_no_bin.set(true);
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        done: HRESULT,
        now: Ref<'_, IShellItem>,
    ) -> WinResult<()> {
        if done.is_ok()
            && let Some(now) = now.as_ref()
        {
            // SAFETY: the item is valid for this call. The text it returns ends with a zero, and is freed once,
            // after it was copied.
            let place = unsafe {
                let name = now.GetDisplayName(SIGDN_FILESYSPATH)?;
                let place = OsString::from_wide(name.as_wide());
                CoTaskMemFree(Some(name.0.cast_const().cast()));
                place
            };
            self.0.place.replace(Some(place.into()));
        }
        Ok(())
    }

    fn StartOperations(&self) -> WinResult<()> {
        Ok(())
    }

    fn FinishOperations(&self, _: HRESULT) -> WinResult<()> {
        Ok(())
    }

    fn PreRenameItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }

    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PreNewItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }

    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn UpdateProgress(&self, _: u32, _: u32) -> WinResult<()> {
        Ok(())
    }

    fn ResetTimer(&self) -> WinResult<()> {
        Ok(())
    }

    fn PauseTimer(&self) -> WinResult<()> {
        Ok(())
    }

    fn ResumeTimer(&self) -> WinResult<()> {
        Ok(())
    }
}
