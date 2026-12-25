//! The Windows shell API: opening things, listing `shell:AppsFolder`, and icons of files. Not run on
//! this OS yet.
//!
//! What is opened is started by Explorer and not by this process where possible, as if the user had
//! started it. The deck records the sound of the desktop without itself and all that it started, so
//! a player started here would be missing otherwise; and it would have administrator rights if the
//! deck has.
#![allow(unsafe_code)]

use crate::open::OpenError;
use std::ffi::OsStr;
use std::path::Path;
use windows::Win32::Foundation::{E_FAIL, SIZE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP,
};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IDispatch, IServiceProvider,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, CSIDL_DESKTOP, FOLDERID_AppsFolder, IEnumShellItems, IShellBrowser,
    IShellDispatch2, IShellFolderViewDual, IShellItem, IShellItemImageFactory, IShellWindows,
    KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderItem, SID_STopLevelBrowser,
    SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
    SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellExecuteW, ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL};
use windows::core::{BSTR, HSTRING, Interface, PCWSTR, Result, w};

/// Runs `job` on a thread of its own in a single-threaded COM apartment, as shell extensions need,
/// whatever the calling thread uses.
fn in_apartment<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let thread = std::thread::Builder::new().name("palette-shell".into());
    let thread = thread.spawn(move || {
        // SAFETY: the reserved pointer is null, and a successful call is balanced below on the same
        // thread, after `job` has dropped its COM objects.
        let initialized =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        let result = job();
        if initialized.is_ok() {
            // SAFETY: balances the successful `CoInitializeEx` above.
            unsafe { CoUninitialize() };
        }
        result
    });
    thread.ok()?.join().ok()
}

/// The automation object of the Explorer that has the desktop. An error if there is none, as with
/// another shell.
fn explorer() -> Result<IShellDispatch2> {
    let location = VARIANT::from(CSIDL_DESKTOP as i32);
    let mut window = 0;
    // SAFETY: COM is initialized on this thread by `in_apartment`; the arguments live through the
    // calls, and the interfaces are released when dropped.
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let desktop: IServiceProvider = windows
            .FindWindowSW(
                &location,
                &VARIANT::default(),
                SWC_DESKTOP,
                &mut window,
                SWFO_NEEDDISPATCH,
            )?
            .cast()?;
        let browser: IShellBrowser = desktop.QueryService(&SID_STopLevelBrowser)?;
        let view = browser.QueryActiveShellView()?;
        let background: IDispatch = view.GetItemObject(SVGIO_BACKGROUND)?;
        let folder: IShellFolderViewDual = background.cast()?;
        folder.Application()?.cast()
    }
}

/// Has Explorer open `file`. It takes the request without telling how it went, and shows what goes
/// wrong itself.
fn open_through_explorer(file: &HSTRING, arguments: &str, directory: &str) -> Result<()> {
    let explorer = explorer()?;
    let text = |text: &str| match text {
        "" => VARIANT::default(),
        text => VARIANT::from(text),
    };
    // SAFETY: the arguments live through the calls.
    unsafe {
        // Explorer has no window in front, so that of the program would open behind the others.
        if let Err(error) = AllowSetForegroundWindow(ASFW_ANY) {
            log::debug!("a program may open behind other windows: {error}");
        }
        explorer.ShellExecute(
            &BSTR::from_wide(file),
            &text(arguments),
            &text(directory),
            &VARIANT::default(),
            &VARIANT::from(SW_SHOWNORMAL.0),
        )
    }
}

/// Starts the program in this file as Explorer would. `false` if there is no Explorer to do it.
pub fn start(program: &Path, args: &[String], directory: Option<&Path>) -> bool {
    let file = HSTRING::from(program);
    let arguments = deck_core::executables::join_arguments(args);
    let directory = directory.map_or(String::new(), |dir| dir.to_string_lossy().into_owned());
    let started = in_apartment(move || open_through_explorer(&file, &arguments, &directory));
    match started {
        Some(Ok(())) => true,
        Some(Err(error)) => {
            log::debug!("Explorer did not start {}: {error}", program.display());
            false
        }
        None => false,
    }
}

/// Opens a file, an address or a `shell:` path as Explorer would.
pub fn execute(target: &OsStr) -> std::result::Result<(), OpenError> {
    let refused = |reason: String| OpenError::Refused {
        target: target.to_string_lossy().into_owned(),
        reason,
    };
    let file = HSTRING::from(target);
    let code = in_apartment(move || {
        match open_through_explorer(&file, "", "") {
            // More than any error.
            Ok(()) => return 33,
            Err(error) => log::debug!("Explorer did not open something: {error}"),
        }
        // SAFETY: the strings are null-terminated and live through the call; the others may be null.
        let instance = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(file.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        instance.0 as isize
    });
    match code {
        // Documented as success; the lower values are errors.
        Some(code) if code > 32 => Ok(()),
        Some(2 | 3) => Err(refused("it does not exist".into())),
        Some(5) => Err(refused("access is denied".into())),
        Some(31) => Err(refused("no application is associated with it".into())),
        Some(code) => Err(refused(format!("the shell reported error {code}"))),
        None => Err(refused("the shell thread could not run".into())),
    }
}

/// An entry of `shell:AppsFolder`: what the Start Menu can launch, packaged apps included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellApp {
    /// The name shown.
    pub name: String,
    /// The application user model id. That of a packaged app contains "!".
    pub aumid: String,
}

/// Lists `shell:AppsFolder`.
pub fn apps_folder() -> Vec<ShellApp> {
    in_apartment(|| {
        list_apps_folder().unwrap_or_else(|error| {
            log::warn!("cannot list the packaged apps: {error}");
            Vec::new()
        })
    })
    .unwrap_or_default()
}

fn list_apps_folder() -> Result<Vec<ShellApp>> {
    // SAFETY: COM is initialized on this thread by `in_apartment`; the ids are valid for the calls,
    // and the interfaces are released when dropped.
    let items: IEnumShellItems = unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        folder.BindToHandler(None, &BHID_EnumItems)?
    };
    let mut apps = Vec::new();
    loop {
        let mut next = [None];
        // SAFETY: `next` is a valid array of one; the count is optional for one item.
        unsafe { items.Next(&mut next, None)? };
        let [Some(item)] = next else { break };
        if let (Ok(name), Ok(aumid)) = (
            display_name(&item, SIGDN_NORMALDISPLAY),
            display_name(&item, SIGDN_PARENTRELATIVEPARSING),
        ) {
            apps.push(ShellApp { name, aumid });
        }
    }
    Ok(apps)
}

fn display_name(item: &IShellItem, form: SIGDN) -> Result<String> {
    // SAFETY: on success the shell returns a null-terminated string that the caller frees with
    // `CoTaskMemFree`; it is copied before that.
    unsafe {
        let name = item.GetDisplayName(form)?;
        let text = String::from_utf16_lossy(name.as_wide());
        CoTaskMemFree(Some(name.0 as *const _));
        Ok(text)
    }
}

/// A picture with 4 bytes per pixel, blue first, colors multiplied with the opacity.
pub struct Bitmap {
    /// Pixels in a row.
    pub width: u32,
    /// Rows, the top one first.
    pub height: u32,
    /// The pixels without gaps.
    pub pixels: Vec<u8>,
}

/// The icon Explorer shows for a file or an entry of `shell:AppsFolder`, `side` pixels or larger.
/// Takes a while for a program that was not seen before.
pub fn icon(target: &Path, side: u16) -> std::result::Result<Bitmap, OpenError> {
    let refused = |reason: String| OpenError::Refused {
        target: target.to_string_lossy().into_owned(),
        reason,
    };
    let file = HSTRING::from(target);
    in_apartment(move || load_icon(&file, i32::from(side)))
        .ok_or_else(|| refused("the shell thread could not run".into()))?
        .map_err(|error| refused(error.to_string()))
}

fn load_icon(file: &HSTRING, side: i32) -> Result<Bitmap> {
    // SAFETY: COM is initialized on this thread by `in_apartment`; the name lives through the call,
    // and the bitmap is ours to delete.
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(file, None)?;
        let size = SIZE { cx: side, cy: side };
        let bitmap = item.GetImage(size, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)?;
        let pixels = read_bitmap(bitmap);
        let _ = DeleteObject(bitmap.into());
        pixels
    }
}

/// # Safety
///
/// `bitmap` is valid.
unsafe fn read_bitmap(bitmap: HBITMAP) -> Result<Bitmap> {
    let mut about = BITMAP::default();
    // SAFETY: the bitmap is valid as the caller promised, `about` has the size given, `pixels` has
    // room for all rows of 32 bits each, and the device context is deleted.
    unsafe {
        let size = size_of::<BITMAP>() as i32;
        let about_place = (&raw mut about).cast();
        if GetObjectW(bitmap.into(), size, Some(about_place)) == 0
            || !(1..=1024).contains(&about.bmWidth)
            || !(1..=1024).contains(&about.bmHeight)
        {
            return Err(E_FAIL.into());
        }
        let (width, height) = (about.bmWidth as u32, about.bmHeight as u32);
        let mut pixels = vec![0; width as usize * height as usize * 4];
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: about.bmWidth,
                // Negative is the top row first.
                biHeight: -about.bmHeight,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let context = CreateCompatibleDC(None);
        let rows = GetDIBits(
            context,
            bitmap,
            0,
            height,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(context);
        if rows != about.bmHeight {
            return Err(E_FAIL.into());
        }
        Ok(Bitmap {
            width,
            height,
            pixels,
        })
    }
}
