//! Runs the receiver against a real PipeWire daemon, with a producer that behaves like a
//! compositor: padded rows, a crop, the pointer in metadata, buffers without a picture, and a size
//! that changes. No portal and no dialog.
//!
//! `cargo test -p deck-capture -- --ignored pipewire`

use super::cursor::{BITMAP_LEN, CURSOR_LEN};
use super::pipewire_stream::{Remote, Target, choice, run, serialize};
use crate::source::{CaptureOptions, FrameRate, Size};
use crate::stream::{Backend, Stage, spawn};
use pipewire as pw;
use pw::loop_::Timeout;
use pw::properties::properties;
use pw::spa::param::ParamType;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::pod::{ChoiceValue, Pod, Property, Value};
use pw::spa::sys as spa_sys;
use pw::spa::utils::{ChoiceEnum, Direction, Fraction, Id, Rectangle};
use pw::stream::{Stream, StreamBox, StreamFlags, StreamState};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const PADDING: usize = 64;
/// The picture inside the buffer.
const CROP: (i32, i32, u32, u32) = (4, 2, 20, 10);

/// What the producer should do next, from the test.
enum Order {
    /// A picture of this gray value.
    Picture(u8),
    /// Only a new pointer position.
    Pointer(i32, i32),
    Resize(Size),
    Quit,
}

fn format(size: Size) -> Vec<u8> {
    let property = |key: FormatProperties, value| Property::new(key.as_raw(), value);
    let max = |num| Fraction { num, denom: 1 };
    let properties = vec![
        property(
            FormatProperties::MediaType,
            Value::Id(Id(MediaType::Video.as_raw())),
        ),
        property(
            FormatProperties::MediaSubtype,
            Value::Id(Id(MediaSubtype::Raw.as_raw())),
        ),
        property(
            FormatProperties::VideoFormat,
            Value::Id(Id(VideoFormat::RGBA.as_raw())),
        ),
        property(
            FormatProperties::VideoSize,
            Value::Rectangle(Rectangle {
                width: size.width,
                height: size.height,
            }),
        ),
        property(FormatProperties::VideoFramerate, Value::Fraction(max(0))),
        property(
            FormatProperties::VideoMaxFramerate,
            Value::Choice(ChoiceValue::Fraction(choice(ChoiceEnum::Range {
                default: max(144),
                min: max(1),
                max: max(144),
            }))),
        ),
    ];
    serialize(
        spa_sys::SPA_TYPE_OBJECT_Format,
        ParamType::EnumFormat,
        properties,
    )
    .unwrap()
}

fn buffers(size: Size) -> Vec<Vec<u8>> {
    let stride = size.width as usize * 4 + PADDING;
    let int = |key, value: usize| Property::new(key, Value::Int(value as i32));
    let mut all = vec![
        serialize(
            spa_sys::SPA_TYPE_OBJECT_ParamBuffers,
            ParamType::Buffers,
            vec![
                int(spa_sys::SPA_PARAM_BUFFERS_buffers, 4),
                int(spa_sys::SPA_PARAM_BUFFERS_blocks, 1),
                int(
                    spa_sys::SPA_PARAM_BUFFERS_size,
                    stride * size.height as usize,
                ),
                int(spa_sys::SPA_PARAM_BUFFERS_stride, stride),
                int(
                    spa_sys::SPA_PARAM_BUFFERS_dataType,
                    1 << spa_sys::SPA_DATA_MemFd,
                ),
            ],
        )
        .unwrap(),
    ];
    for (kind, len) in [
        (spa_sys::SPA_META_Header, 32),
        (spa_sys::SPA_META_VideoCrop, 16),
        (spa_sys::SPA_META_Cursor, CURSOR_LEN + BITMAP_LEN + 4),
    ] {
        all.push(
            serialize(
                spa_sys::SPA_TYPE_OBJECT_ParamMeta,
                ParamType::Meta,
                vec![
                    Property::new(spa_sys::SPA_PARAM_META_type, Value::Id(Id(kind))),
                    int(spa_sys::SPA_PARAM_META_size, len),
                ],
            )
            .unwrap(),
        );
    }
    all
}

fn update(stream: &Stream, parameters: &[Vec<u8>]) {
    let mut pods: Vec<&Pod> = parameters
        .iter()
        .map(|bytes| Pod::from_bytes(bytes).unwrap())
        .collect();
    stream.update_params(&mut pods).unwrap();
}

/// Fills one buffer. `gray` is `None` for a buffer that only moves the pointer.
fn fill(stream: &Stream, size: Size, gray: Option<u8>, pointer: (i32, i32), with_image: bool) {
    // SAFETY: the buffer is ours until it is queued, all pointers in it are valid, and the sizes
    // are those requested in `buffers`.
    unsafe {
        let raw = stream.dequeue_raw_buffer();
        assert!(!raw.is_null(), "no free buffer");
        let buffer = &*(*raw).buffer;
        for meta in std::slice::from_raw_parts(buffer.metas, buffer.n_metas as usize) {
            match meta.type_ {
                spa_sys::SPA_META_Header => {
                    let header = &mut *meta.data.cast::<spa_sys::spa_meta_header>();
                    header.pts = super::monotonic_now().as_nanos() as i64;
                    header.flags = 0;
                }
                spa_sys::SPA_META_VideoCrop => {
                    let words = std::slice::from_raw_parts_mut(meta.data.cast::<i32>(), 4);
                    words.copy_from_slice(&[CROP.0, CROP.1, CROP.2 as i32, CROP.3 as i32]);
                }
                spa_sys::SPA_META_Cursor => {
                    let words = std::slice::from_raw_parts_mut(meta.data.cast::<i32>(), 13);
                    let image = if with_image { CURSOR_LEN as i32 } else { 0 };
                    words[..7].copy_from_slice(&[1, 0, pointer.0, pointer.1, 0, 0, image]);
                    // One opaque white pixel.
                    let rgba = VideoFormat::RGBA.as_raw() as i32;
                    words[7..].copy_from_slice(&[rgba, 1, 1, 4, BITMAP_LEN as i32, -1]);
                }
                _ => {}
            }
        }
        let data = &mut *buffer.datas;
        let chunk = &mut *data.chunk;
        chunk.offset = 0;
        chunk.stride = (size.width as usize * 4 + PADDING) as i32;
        chunk.size = 0;
        chunk.flags = 0;
        if let Some(gray) = gray {
            let pixels =
                std::slice::from_raw_parts_mut(data.data.cast::<u8>(), data.maxsize as usize);
            pixels.fill(0xEE);
            let stride = chunk.stride as usize;
            for y in 0..CROP.3 as usize {
                let start = (y + CROP.1 as usize) * stride + CROP.0 as usize * 4;
                for pixel in pixels[start..start + CROP.2 as usize * 4].chunks_mut(4) {
                    pixel.copy_from_slice(&[gray, 0, 0, 255]);
                }
            }
            chunk.size = data.maxsize;
        } else {
            chunk.flags = spa_sys::SPA_CHUNK_FLAG_CORRUPTED as i32;
        }
        stream.queue_raw_buffer(raw);
    }
}

fn produce(orders: flume::Receiver<Order>, node: flume::Sender<u32>) {
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None).unwrap();
    let context = pw::context::ContextRc::new(&main_loop, None).unwrap();
    let core = context.connect_rc(None).unwrap();
    let stream = StreamBox::new(
        &core,
        "deck-capture test",
        properties! {
            *pw::keys::MEDIA_CLASS => "Video/Source",
            *pw::keys::NODE_NAME => "deck-capture-test",
        },
    )
    .unwrap();
    let size = Rc::new(Cell::new(Size::new(64, 48)));
    let agreed = Rc::new(Cell::new(Size::default()));
    let streaming = Rc::new(Cell::new(false));
    let next = Rc::new(RefCell::new(None));
    let _listener = stream
        .add_local_listener::<()>()
        .state_changed({
            let streaming = streaming.clone();
            move |stream, (), _, new| {
                streaming.set(new == StreamState::Streaming);
                if new == StreamState::Paused {
                    let _ = node.try_send(stream.node_id());
                }
            }
        })
        .param_changed({
            let agreed = agreed.clone();
            move |stream, (), id, param| {
                if let Some(param) = param.filter(|_| id == ParamType::Format.as_raw()) {
                    let mut info = VideoInfoRaw::new();
                    info.parse(param).unwrap();
                    let size = Size::new(info.size().width, info.size().height);
                    agreed.set(size);
                    update(stream, &buffers(size));
                }
            }
        })
        .process({
            let (next, agreed) = (next.clone(), agreed.clone());
            move |stream, ()| {
                if let Some((gray, pointer, image)) = next.borrow_mut().take() {
                    fill(stream, agreed.get(), gray, pointer, image);
                }
            }
        })
        .register()
        .unwrap();
    let offer = format(size.get());
    stream
        .connect(
            Direction::Output,
            None,
            StreamFlags::DRIVER | StreamFlags::MAP_BUFFERS,
            &mut [Pod::from_bytes(&offer).unwrap()],
        )
        .unwrap();
    let mut first = true;
    loop {
        main_loop
            .loop_()
            .iterate(Timeout::Finite(Duration::from_millis(10)));
        // One order at a time, and only when there is somebody to see it.
        if !streaming.get() || agreed.get() != size.get() || next.borrow().is_some() {
            continue;
        }
        let picture = match orders.try_recv() {
            Ok(Order::Picture(gray)) => (Some(gray), (3, 4), std::mem::take(&mut first)),
            Ok(Order::Pointer(x, y)) => (None, (x, y), false),
            Ok(Order::Resize(new)) => {
                size.set(new);
                update(&stream, &[format(new)]);
                continue;
            }
            Ok(Order::Quit) | Err(flume::TryRecvError::Disconnected) => return,
            Err(flume::TryRecvError::Empty) => continue,
        };
        *next.borrow_mut() = Some(picture);
        stream.trigger_process().unwrap();
    }
}

#[test]
#[ignore = "needs a running PipeWire daemon with a session manager"]
fn pipewire_stream_with_crop_pointer_and_resize() {
    let (order, orders) = flume::unbounded();
    let (node_tx, node_rx) = flume::bounded(1);
    let producer = std::thread::spawn(move || produce(orders, node_tx));
    let node = node_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let options = CaptureOptions {
        frame_rate: FrameRate::new(1000, 1),
        timeout: Duration::from_secs(5),
        ..CaptureOptions::default()
    };
    let own_options = options.clone();
    let stream = spawn(Backend::Portal, &options, move |sink, stop| {
        let target = Target::Screen {
            node,
            opaque: true,
            draw_cursor: true,
        };
        let remote = Remote { fd: None, target };
        run(remote, &own_options, sink, stop, |_| {})
    })
    .unwrap();
    assert!(stream.info().stage >= Stage::Negotiated);

    // Checks a frame: one color, except for the white pointer.
    let check = |gray: u8, pointer: (usize, usize)| {
        let frame = stream.next_frame(Duration::from_secs(5)).unwrap();
        assert_eq!((frame.width(), frame.height()), (CROP.2, CROP.3));
        for (index, pixel) in frame.data().chunks(4).enumerate() {
            let at = (index % CROP.2 as usize, index / CROP.2 as usize);
            let expected = if at == pointer {
                [255; 4]
            } else {
                [0, 0, gray, 255]
            };
            assert_eq!(pixel, expected, "at {at:?}");
        }
    };
    order.send(Order::Picture(10)).unwrap();
    check(10, (3, 4));
    order.send(Order::Picture(20)).unwrap();
    check(20, (3, 4));
    // The picture stays, the pointer moves.
    order.send(Order::Pointer(7, 8)).unwrap();
    check(20, (7, 8));
    assert_eq!(stream.info().source_size, Some(Size::new(64, 48)));

    order.send(Order::Resize(Size::new(100, 30))).unwrap();
    order.send(Order::Picture(30)).unwrap();
    check(30, (3, 4));
    assert_eq!(stream.info().source_size, Some(Size::new(100, 30)));
    assert_eq!(stream.info().damaged, 0);

    order.send(Order::Quit).unwrap();
    producer.join().unwrap();
    let ended = stream.next_frame(Duration::from_secs(5));
    assert!(ended.is_err() && stream.error().is_some(), "{stream:?}");
}
