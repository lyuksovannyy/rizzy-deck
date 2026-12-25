//! A camera that comes back: the system replaces it while it is in use, when an update of the
//! application brings a new one.

use crate::backend::{Negotiated, Output};
use crate::{BackendKind, CameraDevice, VcamError};
use std::time::{Duration, Instant};

/// How long a replacement may take.
const LIMIT: Duration = Duration::from_secs(15);
const INTERVAL: Duration = Duration::from_millis(500);

/// Opens the camera again. `None` while it is not there.
type Open = Box<dyn FnMut() -> Option<Box<dyn Output>>>;

/// The camera is not there now.
struct Lost {
    since: Instant,
    looked: Instant,
    /// What it said, for the case that it does not come back.
    error: VcamError,
}

/// An [`Output`] that is opened again when it reports to be gone. Frames in between are dropped.
pub(crate) struct Reopening {
    /// The last one that worked.
    output: Box<dyn Output>,
    open: Open,
    lost: Option<Lost>,
    limit: Duration,
    interval: Duration,
}

impl Reopening {
    pub fn new(
        output: Box<dyn Output>,
        open: impl FnMut() -> Option<Box<dyn Output>> + 'static,
    ) -> Self {
        Self {
            output,
            open: Box::new(open),
            lost: None,
            limit: LIMIT,
            interval: INTERVAL,
        }
    }
}

impl Output for Reopening {
    fn kind(&self) -> BackendKind {
        self.output.kind()
    }

    fn device(&self) -> CameraDevice {
        self.output.device()
    }

    fn negotiated(&self) -> Negotiated {
        self.output.negotiated()
    }

    /// Asked before every frame, so this is where the camera is looked after.
    fn consumers(&mut self) -> Result<Option<u32>, VcamError> {
        let now = Instant::now();
        let Some(mut lost) = self.lost.take() else {
            return self.output.consumers().or_else(|error| {
                log::info!("waiting for the virtual camera to come back: {error}");
                self.lost = Some(Lost {
                    since: now,
                    looked: now,
                    error,
                });
                Ok(None)
            });
        };
        if now - lost.looked >= self.interval {
            lost.looked = now;
            if let Some(output) = (self.open)() {
                log::info!("the virtual camera is back");
                self.output = output;
                return Ok(None);
            }
            if now - lost.since >= self.limit {
                return Err(lost.error);
            }
        }
        self.lost = Some(lost);
        Ok(None)
    }

    fn write(&mut self, data: &[u8], made_for: Negotiated) -> Result<(), VcamError> {
        if self.lost.is_some() {
            return Ok(());
        }
        self.output.write(data, made_for)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OutputFormat;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    #[derive(Default)]
    struct World {
        /// The number of the camera that is there now.
        present: Option<u32>,
        /// Which camera got each frame.
        frames: Vec<u32>,
        opened: u32,
    }

    struct Camera(Rc<RefCell<World>>, u32);

    impl Output for Camera {
        fn kind(&self) -> BackendKind {
            BackendKind::MacCamera
        }
        fn device(&self) -> CameraDevice {
            CameraDevice {
                name: format!("camera {}", self.1),
                path: PathBuf::new(),
                free: None,
                exclusive_caps: None,
            }
        }
        fn negotiated(&self) -> Negotiated {
            Negotiated {
                format: OutputFormat::Nv12,
                width: 16,
                height: 16,
                fps: 30,
            }
        }
        fn consumers(&mut self) -> Result<Option<u32>, VcamError> {
            match self.0.borrow().present == Some(self.1) {
                true => Ok(None),
                false => Err(VcamError::backend("the camera is gone", "replaced")),
            }
        }
        fn write(&mut self, _: &[u8], _: Negotiated) -> Result<(), VcamError> {
            self.0.borrow_mut().frames.push(self.1);
            Ok(())
        }
    }

    fn rig(limit: Duration) -> (Rc<RefCell<World>>, Reopening) {
        let world = Rc::new(RefCell::new(World {
            present: Some(1),
            ..World::default()
        }));
        let there = world.clone();
        let camera = Reopening {
            limit,
            interval: Duration::ZERO,
            ..Reopening::new(Box::new(Camera(world.clone(), 1)), move || {
                there.borrow_mut().opened += 1;
                let number = there.borrow().present?;
                Some(Box::new(Camera(there.clone(), number)))
            })
        };
        (world, camera)
    }

    fn frame(camera: &mut Reopening) -> Result<(), VcamError> {
        camera.consumers()?;
        camera.write(&[], camera.negotiated())
    }

    #[test]
    fn a_replaced_camera_is_opened_again() {
        let (world, mut camera) = rig(Duration::from_secs(60));
        frame(&mut camera).unwrap();
        world.borrow_mut().present = None;
        for _ in 0..3 {
            frame(&mut camera).unwrap();
        }
        assert_eq!(world.borrow().frames, [1], "nothing is sent to nobody");
        world.borrow_mut().present = Some(2);
        frame(&mut camera).unwrap();
        frame(&mut camera).unwrap();
        assert_eq!(world.borrow().frames, [1, 2, 2]);
        assert_eq!(world.borrow().opened, 3);
        assert_eq!(camera.device().name, "camera 2");
    }

    #[test]
    fn a_camera_that_stays_away_is_an_error() {
        let (world, mut camera) = rig(Duration::ZERO);
        world.borrow_mut().present = None;
        frame(&mut camera).unwrap();
        let error = frame(&mut camera).unwrap_err();
        assert!(error.to_string().contains("the camera is gone"), "{error}");
    }
}
