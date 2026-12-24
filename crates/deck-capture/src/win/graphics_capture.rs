//! Displays and windows through Windows.Graphics.Capture, from Windows 10 version 1903 on.
//!
//! The compositor renders into Direct3D textures. Each one we take is copied to a staging texture
//! and mapped. The yellow border around a captured window goes away on Windows 11, which has a
//! switch for it; on Windows 10 it stays.

use super::desktop::{find_monitor, find_window};
use super::{Com, explain, from_ticks, performance_now};
use crate::convert::{Crop, Layout, RawImage};
use crate::error::CaptureError;
use crate::source::{CaptureOptions, Size};
use crate::stream::{Backend, CaptureStream, Sink, StopSignal, pts_from, spawn};
use std::time::Instant;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{Interface, factory};

/// Frames the compositor may prepare ahead.
const POOL: i32 = 2;
const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;

fn failed(context: &'static str) -> impl Fn(windows::core::Error) -> CaptureError {
    move |error| explain(context, "Screenshots and screen recording", error)
}

pub(super) fn open_display(
    id: &str,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    let id = id.to_owned();
    open(options, Layout::Bgrx, move |interop| {
        let monitor = find_monitor(&id)?;
        // SAFETY: a stale handle gives an error, nothing worse.
        unsafe { interop.CreateForMonitor(monitor.handle) }.map_err(failed("the display"))
    })
}

pub(super) fn open_window(
    id: &str,
    app: &str,
    title: &str,
    options: &CaptureOptions,
) -> Result<CaptureStream, CaptureError> {
    let window = find_window(id, app, title)?;
    // Windows have round, transparent corners.
    open(options, Layout::Bgra, move |interop| {
        // SAFETY: a stale handle gives an error, nothing worse.
        unsafe { interop.CreateForWindow(HWND(window as *mut _)) }.map_err(failed("the window"))
    })
}

fn open(
    options: &CaptureOptions,
    layout: Layout,
    item: impl FnOnce(&IGraphicsCaptureItemInterop) -> Result<GraphicsCaptureItem, CaptureError>
    + Send
    + 'static,
) -> Result<CaptureStream, CaptureError> {
    let cursor = options.cursor;
    spawn(
        Backend::WindowsGraphicsCapture,
        options,
        move |sink, stop| {
            let _com = Com::new();
            if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
                return Err(deck_core::platform::PlatformError::unsupported(
                    "Windows.Graphics.Capture",
                    "update to Windows 10 version 1903 or newer",
                )
                .into());
            }
            let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                .map_err(failed("Windows.Graphics.Capture"))?;
            let item = item(&interop)?;
            capture(&item, layout, cursor, sink, stop)
        },
    )
}

/// Why the capture thread wakes up.
enum Event {
    Frame,
    Closed,
    Stop,
}

fn capture(
    item: &GraphicsCaptureItem,
    layout: Layout,
    cursor: bool,
    sink: &mut Sink,
    stop: &StopSignal,
) -> Result<(), CaptureError> {
    let device = Device::new()?;
    let mut size = item.Size().map_err(failed("its size"))?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device.winrt, FORMAT, POOL, size)
        .map_err(failed("a frame pool"))?;
    let session = pool
        .CreateCaptureSession(item)
        .map_err(failed("a capture session"))?;

    // The handlers run on threads of the OS and only leave a note. A full channel has one already.
    let (frame_tx, frames) = flume::bounded(1);
    pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
        let _ = frame_tx.try_send(());
        Ok(())
    }))
    .map_err(failed("frame events"))?;
    let (closed_tx, closed) = flume::bounded(1);
    item.Closed(&TypedEventHandler::new(move |_, _| {
        let _ = closed_tx.try_send(());
        Ok(())
    }))
    .map_err(failed("close events"))?;

    // These need newer versions of Windows, and it works without them.
    if let Err(error) = session.SetIsCursorCaptureEnabled(cursor) {
        log::warn!("this version of Windows always shows the mouse pointer: {error}");
    }
    if let Err(error) = session.SetIsBorderRequired(false) {
        log::debug!("this version of Windows shows a border around the source: {error}");
    }
    let interval = TimeSpan {
        Duration: i64::try_from(sink.interval().as_nanos() / 100).unwrap_or(0),
    };
    if let Err(error) = session.SetMinUpdateInterval(interval) {
        log::debug!("this version of Windows does not limit the frame rate: {error}");
    }
    session.StartCapture().map_err(failed("starting"))?;
    sink.ready();

    let mut reader = Reader::default();
    let mut due = Instant::now();
    let result = loop {
        let event = if stop.is_set() {
            Event::Stop
        } else {
            flume::Selector::new()
                .recv(&closed, |_| Event::Closed)
                .recv(stop.receiver(), |_| Event::Stop)
                .recv(&frames, |_| Event::Frame)
                .wait()
        };
        match event {
            Event::Frame => {}
            Event::Closed => break Err(CaptureError::Ended("the source was closed".into())),
            Event::Stop => break Ok(()),
        }
        // Waiting before taking the frame, not after, makes sure that the last one of a burst is
        // the one that gets shown.
        if stop.wait_until(due) {
            break Ok(());
        }
        let mut newest: Option<Direct3D11CaptureFrame> = None;
        while let Ok(frame) = pool.TryGetNextFrame() {
            if let Some(old) = newest.replace(frame) {
                let _ = old.Close();
            }
        }
        let Some(frame) = newest else {
            continue;
        };
        due = (due + sink.interval()).max(Instant::now());
        let shown = reader.read(&device, &frame, layout, sink);
        let content = frame.ContentSize();
        let _ = frame.Close();
        if let Err(error) = shown {
            log::debug!("unreadable frame: {error}");
            sink.damaged();
            if device.is_lost() {
                break Err(error);
            }
        }
        // A resized window is drawn into textures of the old size until the pool is made anew.
        if let Ok(content) = content
            && content != size
            && content.Width > 0
            && content.Height > 0
        {
            size = content;
            if let Err(error) = pool.Recreate(&device.winrt, FORMAT, POOL, size) {
                break Err(failed("a frame pool")(error));
            }
        }
    };
    let _ = session.Close();
    let _ = pool.Close();
    result
}

struct Device {
    d3d: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
}

impl Device {
    fn new() -> Result<Self, CaptureError> {
        let create = |kind| {
            let (mut device, mut context) = (None, None);
            // SAFETY: the pointers are to local variables, and no software module is given, as
            // the driver types require.
            unsafe {
                D3D11CreateDevice(
                    None,
                    kind,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
            }
            .map(|()| device.zip(context))
        };
        // Without a graphics driver, as in some virtual machines, the CPU does it.
        let (d3d, context) = create(D3D_DRIVER_TYPE_HARDWARE)
            .or_else(|_| create(D3D_DRIVER_TYPE_WARP))
            .map_err(failed("Direct3D 11"))?
            .ok_or_else(|| CaptureError::backend("Direct3D 11", "no device"))?;
        let dxgi: IDXGIDevice = d3d.cast().map_err(failed("Direct3D 11"))?;
        // SAFETY: a valid device goes in.
        let winrt = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|device| device.cast())
            .map_err(failed("Direct3D 11"))?;
        Ok(Self {
            d3d,
            context,
            winrt,
        })
    }

    /// After a driver update or crash nothing works until everything is made anew.
    fn is_lost(&self) -> bool {
        // SAFETY: a plain query.
        unsafe { self.d3d.GetDeviceRemovedReason() }.is_err()
    }
}

/// Copies textures to memory, through one staging texture as long as the size stays the same.
#[derive(Default)]
struct Reader {
    staging: Option<(ID3D11Texture2D, Size)>,
}

impl Reader {
    fn read(
        &mut self,
        device: &Device,
        frame: &Direct3D11CaptureFrame,
        layout: Layout,
        sink: &mut Sink,
    ) -> Result<(), CaptureError> {
        let step = failed("reading a frame");
        let content = frame.ContentSize().map_err(&step)?;
        let captured = from_ticks(frame.SystemRelativeTime().map_err(&step)?.Duration);
        let pts = pts_from(performance_now(), captured);
        let surface = frame.Surface().map_err(&step)?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(&step)?;
        // SAFETY: the surface of a capture frame is a 2D texture; another type gives an error.
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(&step)?;
        let mut description = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: writes the struct.
        unsafe { texture.GetDesc(&mut description) };
        let size = Size::new(description.Width, description.Height);
        let staging = match &self.staging {
            Some((staging, known)) if *known == size => staging.clone(),
            _ => {
                description.Usage = D3D11_USAGE_STAGING;
                description.BindFlags = 0;
                description.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                description.MiscFlags = 0;
                let mut staging = None;
                // SAFETY: the description is that of an existing texture, made readable.
                unsafe {
                    device
                        .d3d
                        .CreateTexture2D(&description, None, Some(&mut staging))
                }
                .map_err(&step)?;
                let staging = staging
                    .ok_or_else(|| CaptureError::backend("reading a frame", "no texture"))?;
                self.staging = Some((staging.clone(), size));
                staging
            }
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: both textures have the same size and format, and the staging texture is made
        // for reading.
        unsafe {
            device.context.CopyResource(&staging, &texture);
            device
                .context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(&step)?;
        let stride = mapped.RowPitch as usize;
        // The last row may end before its padding does.
        let len = stride * (size.height as usize - 1) + size.width as usize * 4;
        // SAFETY: a mapped texture has `RowPitch` bytes from each of its rows to the next, and
        // stays mapped until `Unmap` below.
        let data = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), len) };
        let crop = Crop {
            x: 0,
            y: 0,
            size: Size::new(
                u32::try_from(content.Width).unwrap_or(0),
                u32::try_from(content.Height).unwrap_or(0),
            ),
        };
        sink.describe("Windows.Graphics.Capture BGRA", crop.size);
        let image = RawImage::with_stride(data, size, stride, layout);
        let result = sink.send(&image, Some(crop), pts);
        // SAFETY: mapped above, and `data` is not used any more.
        unsafe { device.context.Unmap(&staging, 0) };
        result
    }
}
