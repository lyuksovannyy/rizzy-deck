//! The system's side of the link, one module per family with the same items in it:
//!
//! - `Listener` and `Stream`: the control channel, which also carries handles on Unix;
//! - `Waker`: ends a wait from another thread;
//! - `SharedMemory`: memory both processes map;
//! - `Doorbell` and `DoorbellWaiter`: tells the app about new media without ever blocking the
//!   plugin.

// The plugin is built without the app's half.
#![cfg_attr(not(feature = "receiver"), allow(dead_code))]

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

/// How a wait for data ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Received {
    /// Something was appended to the buffer.
    Data,
    /// The other side hung up.
    Closed,
    /// Woken, or the time is up.
    Nothing,
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::{endpoint::Endpoint, protocol::HandleRef};

    fn endpoint(dir: &tempfile::TempDir) -> Endpoint {
        if cfg!(windows) {
            let name = dir.path().file_name().unwrap().to_string_lossy();
            Endpoint::new(format!(r"\\.\pipe\rizzy-deck-test-{name}"))
        } else {
            Endpoint::new(dir.path().join("sock"))
        }
    }

    #[test]
    fn stream_carries_bytes_and_handles_in_both_directions() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = endpoint(&dir);
        let (listener, waker) = (
            Listener::bind(&endpoint).unwrap(),
            crate::Waker::new().unwrap(),
        );
        let mut client = Stream::connect(&endpoint).unwrap();
        let mut server = listener
            .accept(&waker, Some(Duration::from_secs(5)))
            .unwrap()
            .unwrap();

        let memory = SharedMemory::create(10_000).unwrap();
        let (name, handle) = memory.handle();
        let handles: Vec<_> = handle.into_iter().collect();
        server.send(b"hello", &handles).unwrap();
        let (mut buffer, mut received) = (Vec::new(), Handles::new());
        let wait = Some(Duration::from_secs(5));
        while buffer.len() < 5 {
            let got = client.receive(&mut buffer, &mut received, &waker, wait);
            assert_eq!(got.unwrap(), Received::Data);
        }
        assert_eq!(buffer, b"hello");
        let other = SharedMemory::open(&name, &mut received, 10_000).unwrap();
        assert_ne!(other.as_ptr(), memory.as_ptr());
        // SAFETY: both mappings are at least 10000 bytes long and nobody else uses them.
        unsafe {
            memory.as_ptr().add(9_999).write_volatile(77);
            assert_eq!(other.as_ptr().add(9_999).read_volatile(), 77);
        }

        // More than any socket buffer holds, so sending depends on the other side reading.
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        std::thread::scope(|scope| {
            scope.spawn(|| client.send(&big, &[]).unwrap());
            let (mut buffer, mut handles) = (Vec::new(), Handles::new());
            while buffer.len() < big.len() {
                let got = server.receive(&mut buffer, &mut handles, &waker, wait);
                assert_eq!(got.unwrap(), Received::Data);
            }
            assert!(buffer == big);
        });
        drop(client);
        let got = server.receive(&mut Vec::new(), &mut Handles::new(), &waker, wait);
        assert_eq!(got.unwrap(), Received::Closed);
        drop(server);
        let _again = Stream::connect(&endpoint).unwrap();
        assert!(listener.accept(&waker, wait).unwrap().is_some());
    }

    #[test]
    fn waits_end_when_woken_or_late() {
        let dir = tempfile::tempdir().unwrap();
        let listener = Listener::bind(&endpoint(&dir)).unwrap();
        let waker = crate::Waker::new().unwrap();
        let start = Instant::now();
        let short = Some(Duration::from_millis(20));
        assert!(listener.accept(&waker, short).unwrap().is_none());
        assert!(start.elapsed() >= Duration::from_millis(15));
        // A wake before the wait counts, once.
        waker.wake();
        waker.wake();
        assert!(listener.accept(&waker, None).unwrap().is_none());
        assert!(listener.accept(&waker, short).unwrap().is_none());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(30));
                waker.wake();
            });
            assert!(listener.accept(&waker, None).unwrap().is_none());
        });
    }

    #[test]
    fn an_address_has_one_listener() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = endpoint(&dir);
        assert!(Stream::connect(&endpoint).is_err());
        let first = Listener::bind(&endpoint).unwrap();
        assert!(Listener::bind(&endpoint).is_err());
        drop(first);
        Listener::bind(&endpoint).unwrap();
    }

    #[test]
    fn memory_of_the_wrong_size_is_refused() {
        let memory = SharedMemory::create(4_096).unwrap();
        let (name, handle) = memory.handle();
        let mut handles = Handles::new();
        #[cfg(unix)]
        handles.extend(handle.map(|h| h.try_clone_to_owned().unwrap()));
        #[cfg(windows)]
        let _ = handle;
        assert!(SharedMemory::open(&name, &mut handles, 1 << 20).is_err());
        assert!(SharedMemory::open(&HandleRef::Fd, &mut Handles::new(), 16).is_err());
        assert!(SharedMemory::create(0).is_err());
    }

    #[test]
    fn doorbell_never_blocks_and_never_gets_lost() {
        let doorbell = Doorbell::new().unwrap();
        for _ in 0..100_000 {
            doorbell.ring();
        }
        let (name, handle) = doorbell.handle();
        let mut handles = Handles::new();
        #[cfg(unix)]
        handles.extend(handle.map(|h| h.try_clone_to_owned().unwrap()));
        #[cfg(windows)]
        let _ = handle;
        let waiter = DoorbellWaiter::open(&name, &mut handles).unwrap();
        assert!(waiter.wait(Duration::ZERO));
        assert!(!waiter.wait(Duration::from_millis(5)));
        doorbell.ring();
        assert!(waiter.wait(Duration::from_secs(5)));
        drop((waiter, handles));
        doorbell.ring();
    }
}
