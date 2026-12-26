//! Frames as GPUI draws them, and an element that knows its size before it draws.

use deck_core::media::{PixelFormat, VideoFrame};
use gpui_kit::*;
use std::sync::Arc;

/// A frame as GPUI draws it.
pub fn to_picture(frame: &VideoFrame) -> Option<Arc<RenderImage>> {
    let converted;
    let frame = if frame.format() == PixelFormat::Bgra8 {
        frame
    } else {
        converted = frame.convert_to(PixelFormat::Bgra8).ok()?;
        &converted
    };
    let (width, height) = (frame.width(), frame.height());
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for row in frame.rows(0) {
        pixels.extend_from_slice(row);
    }
    let picture = image::RgbaImage::from_raw(width, height, pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

/// Fills the space it gets with what `build` makes for exactly that space, so that it is right in the
/// first frame of every size.
pub fn filled<F>(build: F) -> Filled<F>
where
    F: FnOnce(Bounds<Pixels>, &mut Window, &mut App) -> AnyElement + 'static,
{
    Filled {
        build: Some(build),
        inside: None,
    }
}

/// See [`filled`].
pub struct Filled<F> {
    build: Option<F>,
    inside: Option<AnyElement>,
}

impl<F> Element for Filled<F>
where
    F: FnOnce(Bounds<Pixels>, &mut Window, &mut App) -> AnyElement + 'static,
{
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(build) = self.build.take() else {
            return;
        };
        let mut inside = build(bounds, window, cx);
        let room = size(
            AvailableSpace::Definite(bounds.size.width),
            AvailableSpace::Definite(bounds.size.height),
        );
        inside.layout_as_root(room, window, cx);
        inside.prepaint_at(bounds.origin, window, cx);
        self.inside = Some(inside);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(inside) = &mut self.inside {
            inside.paint(window, cx);
        }
    }
}
