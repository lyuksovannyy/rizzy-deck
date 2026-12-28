use super::*;
use crate::takes::fake::{
    Asked, FakeFile, FakeMedia, FakeSound, LENGTH, picture_number, sample_at, take,
};
use crate::takes::{Player, TrackView};

const SECOND: Duration = Duration::from_secs(1);
const ROOM: CanvasSize = CanvasSize::new(320, 180);

/// The numbers of the pictures that were handed over, with the video and the time.
type Seen = Arc<Mutex<Vec<(usize, Duration, Option<u16>, CanvasSize)>>>;

struct Rig {
    media: FakeMedia,
    sound: FakeSound,
    take: Arc<Take>,
    seen: Seen,
    player: Player,
}

fn until(what: &str, mut is_so: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !is_so() {
        assert!(Instant::now() < end, "waited too long for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn view(tiles: usize) -> PlayView {
    PlayView {
        tiles: (0..tiles).map(|tile| (tile, ROOM)).collect(),
        ..PlayView::default()
    }
}

impl Rig {
    fn of(take: Take, media: FakeMedia) -> Self {
        let (take, sound) = (Arc::new(take), FakeSound::default());
        let seen = Seen::default();
        let handed = seen.clone();
        let on_pictures = move |shown: Shown| {
            let mut seen = handed.lock();
            for (tile, picture) in shown.pictures {
                let size = CanvasSize::new(picture.width(), picture.height());
                seen.push((tile, shown.at, picture_number(&picture), size));
            }
        };
        let player = Player::open(
            Arc::new(media.clone()),
            take.clone(),
            sound.maker(),
            Box::new(on_pictures),
        );
        Self {
            media,
            sound,
            take,
            seen,
            player: player.unwrap(),
        }
    }

    fn new(videos: usize, sounds: usize) -> Self {
        let take = take(&vec![(1280, 720); videos], sounds);
        let media = FakeMedia::of(&take);
        let rig = Self::of(take, media);
        rig.player.set_view(view(videos));
        rig
    }

    /// The last picture of a video.
    fn now(&self, tile: usize) -> Option<u16> {
        let seen = self.seen.lock();
        let last = seen.iter().rev().find(|(of, ..)| *of == tile)?;
        last.2
    }

    fn shows(&self, number: u16) {
        until(&format!("picture {number}"), || {
            (0..self.take.tiles.len()).all(|tile| self.now(tile) == Some(number))
        });
    }

    /// Lets it be heard for so long, as fast as there is sound.
    fn hear(&self, time: Duration) {
        let mut left = time;
        until("sound", || {
            left -= self.sound.advance(left);
            // What is left behind the last whole frame.
            left < SECOND / 48_000
        });
    }

    /// Lets it be heard for so long from the start of the take on, but never further than the videos have come.
    ///
    /// [`Self::hear`] takes sound as fast as it is there, which is much faster than a listener. A player whose
    /// threads get little time then finds a video half a second late in one step, takes the computer for too slow,
    /// and opens the file again for the graphics card. That is right for it, but not what a test wants that counts
    /// streams. It also mixes on meanwhile, so that an edit is heard later than from a device.
    fn watch(&self, time: Duration) {
        let mut left = time;
        while !left.is_zero() {
            let step = left.min(SECOND / 20);
            self.hear(step);
            left -= step;
            let heard = time_of((self.sound.heard().len() / 2) as u64);
            let due = FrameRate::FPS_60.index_at(heard) as u16;
            until(&format!("picture {due}"), || {
                (0..self.take.tiles.len()).all(|tile| self.now(tile) >= Some(due))
            });
        }
    }

    fn position(&self) -> Duration {
        self.player.state().position
    }

    /// The clock goes on for some milliseconds when nothing is heard any more.
    fn is_at(&self, time: Duration) {
        until(&format!("{time:?}"), || {
            let ahead = self.position().checked_sub(time);
            ahead.is_some_and(|ahead| ahead <= Duration::from_millis(11))
        });
    }

    fn asked(&self, which: impl Fn(&Asked) -> bool) -> usize {
        self.media
            .asked()
            .iter()
            .filter(|asked| which(asked))
            .count()
    }

    fn close(self) {
        self.player.close();
        assert_eq!(self.media.open_streams(), 0);
    }
}

fn is_pictures(asked: &Asked) -> bool {
    matches!(asked, Asked::Pictures(_))
}

fn is_sounds(asked: &Asked) -> bool {
    matches!(asked, Asked::Sounds(_))
}

/// The interface adds to where it is with every key, so it must not hear of a place that was left already.
#[test]
fn a_position_from_before_the_last_move_is_not_told() {
    let rig = Rig::new(1, 0);
    rig.shows(0);
    for second in 1..=200 {
        let at = SECOND * (second % 4 + 1);
        rig.player.seek(at, Seek::Exact);
        until("the answer", || {
            let settled = rig.player.settled_position();
            assert!(settled.is_none_or(|settled| settled == at), "{settled:?}");
            settled.is_some()
        });
    }
    // Every move is answered with an event, even one that leads nowhere.
    let events = rig.player.events();
    rig.player.seek(rig.position(), Seek::Exact);
    let answer = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(answer, PlayerEvent::Position(rig.position()));
    rig.player.step(1);
    until("the step", || rig.player.settled_position().is_some());
    assert!(rig.position() > SECOND);
    rig.close();
}

#[test]
fn it_opens_paused_with_its_first_picture() {
    let rig = Rig::new(3, 2);
    rig.shows(0);
    let state = rig.player.state();
    assert_eq!((state.position, state.is_playing), (Duration::ZERO, false));
    assert_eq!((rig.sound.opened(), rig.asked(is_sounds)), (0, 0));
    let size = rig.seen.lock()[0].3;
    assert_eq!(size, ROOM);
    rig.close();
}

#[test]
fn pictures_follow_what_is_heard() {
    let rig = Rig::new(2, 2);
    let events = rig.player.events();
    rig.shows(0);
    rig.player.play();
    rig.hear(SECOND / 2);
    rig.shows(30);
    rig.is_at(SECOND / 2);
    // Nothing goes on without the sound.
    std::thread::sleep(Duration::from_millis(100));
    rig.is_at(SECOND / 2);
    assert_eq!(rig.now(0), Some(30));

    // Both sounds are in the mix, once it has faded in.
    let heard = rig.sound.heard();
    for frame in [2000, 20_000] {
        let wanted = 2.0 * sample_at(frame);
        let found = [heard[2 * frame as usize], heard[2 * frame as usize + 1]];
        assert!((found[0] - wanted).abs() < 1e-4, "{found:?} {wanted}");
        assert!((found[1] + wanted).abs() < 1e-4, "{found:?} {wanted}");
    }

    rig.player.pause();
    until("the pause", || !rig.player.state().is_playing);
    assert_eq!(rig.sound.waiting(), 0);
    let positions = events.try_iter().filter_map(|event| match event {
        PlayerEvent::Position(at) => Some(at),
        _ => None,
    });
    assert!(positions.collect::<Vec<_>>().is_sorted());

    // It goes on where it was, without opening anything again.
    let streams = || rig.asked(is_pictures) + rig.asked(is_sounds);
    let asked = streams();
    let start = rig.position();
    let from = frame_at(start);
    rig.player.play();
    rig.hear(SECOND / 4);
    rig.is_at(start + SECOND / 4);
    rig.shows(FrameRate::FPS_60.index_at(start + SECOND / 4) as u16);
    assert_eq!(streams(), asked);
    let heard = rig.sound.heard();
    let wanted = 2.0 * sample_at(from + 5000);
    assert!((heard[10_000] - wanted).abs() < 1e-4);
    rig.close();
}

#[test]
fn it_ends_at_the_end_and_starts_over() {
    let rig = Rig::new(1, 1);
    rig.player.seek(LENGTH - SECOND / 2, Seek::Exact);
    rig.player.play();
    rig.hear(SECOND / 2);
    until("the end", || !rig.player.state().is_playing);
    assert_eq!(rig.position(), LENGTH);
    rig.shows(599);
    rig.player.play();
    rig.hear(SECOND / 10);
    rig.is_at(SECOND / 10);
    rig.shows(6);
    rig.close();
}

#[test]
fn only_the_last_of_several_seeks_counts() {
    let rig = Rig::new(1, 1);
    rig.shows(0);
    for second in 1..=8 {
        rig.player.seek(second * SECOND, Seek::Exact);
    }
    rig.shows(480);
    rig.is_at(8 * SECOND);
    // Nothing on the way was shown for longer than it took to ask for the next.
    let seen = rig.seen.lock().len();
    assert!(seen <= 9, "{seen}");
    // Beyond the end is the end.
    rig.player.seek(100 * SECOND, Seek::Exact);
    rig.shows(599);
    rig.is_at(LENGTH);
    rig.close();
}

#[test]
fn a_seek_while_playing_goes_on_playing() {
    let rig = Rig::new(1, 1);
    rig.player.play();
    rig.hear(SECOND / 5);
    rig.player.seek(5 * SECOND, Seek::Exact);
    rig.shows(300);
    rig.hear(SECOND / 5);
    rig.is_at(5 * SECOND + SECOND / 5);
    rig.shows(312);
    let wanted = sample_at(48_000 * 5 + 4000);
    assert!((rig.sound.heard()[8000] - wanted).abs() < 1e-4);
    assert!(rig.player.state().is_playing);
    rig.close();
}

#[test]
fn dragging_shows_key_pictures_and_then_the_real_one() {
    let rig = Rig::new(1, 1);
    until("key pictures", || rig.player.key_pictures(0).is_some());
    let keys = rig.player.key_pictures(0).unwrap();
    assert_eq!((keys.every, keys.pictures.len()), (KEYS_APART, 5));
    let pictures = rig.asked(is_pictures);
    // A time that moves faster than it rests.
    for n in 0..20 {
        let at = 7 * SECOND + n * SECOND / 100;
        rig.player.seek(at, Seek::Drag);
        std::thread::sleep(Duration::from_millis(5));
    }
    // The one at 6 s.
    until("the key picture", || rig.now(0) == Some(360));
    until("the real one", || rig.now(0) == Some(431));
    assert_eq!(rig.position(), 7 * SECOND + 19 * SECOND / 100);
    assert!(rig.asked(is_pictures) - pictures <= 2);
    rig.close();
}

#[test]
fn steps_go_back_further_than_pictures_are_kept() {
    let rig = Rig::new(2, 1);
    rig.player.seek(5 * SECOND, Seek::Exact);
    rig.shows(300);
    rig.player.step(1);
    rig.shows(301);
    rig.player.step(3);
    rig.shows(304);
    let asked = rig.asked(is_pictures);
    rig.player.step(-4);
    rig.shows(300);
    assert_eq!(rig.asked(is_pictures), asked, "it had them");
    for n in (260..300).rev() {
        rig.player.step(-1);
        rig.shows(n);
    }
    // Two videos, and every time as many as are kept.
    let opened = (rig.asked(is_pictures) - asked) / 2;
    assert!(opened <= 2, "opened {opened} times for 40 steps");
    // Nothing on the way was shown.
    let shown = rig
        .seen
        .lock()
        .iter()
        .rev()
        .take(80)
        .filter(|seen| seen.2 < Some(260))
        .count();
    assert_eq!(shown, 0);
    rig.player.step(-1000);
    rig.shows(0);
    rig.player.step(1000);
    rig.shows(599);
    rig.close();
}

#[test]
fn a_step_is_one_picture_whatever_the_rate() {
    for (num, den, shown) in [(24_000, 1001, 1), (24, 1, 1), (15, 1, 2), (10, 1, 4)] {
        let fps = FrameRate::new(num, den).unwrap();
        let mut take = take(&[(1280, 720)], 0);
        if let Some(picture) = &mut take.tiles[0].parts[0].picture {
            picture.fps = Some(fps);
        }
        let media = FakeMedia::of(&take);
        let rig = Rig::of(take, media);
        rig.player.set_view(view(1));
        rig.shows(0);
        for n in 1..5 {
            rig.player.step(1);
            rig.shows(n);
            // The picture is there a moment before the player says so.
            until("the time", || rig.position() == fps.time_of(n.into()));
        }
        rig.player.step(-2);
        rig.shows(2);
        // A film is not read twice as fast as it is, and slower videos are.
        for asked in rig.media.asked() {
            if let Asked::Pictures(ask) = asked {
                assert_eq!(ask.rate.num() * den, num * shown * ask.rate.den());
            }
        }
        rig.close();
    }
}

#[test]
fn steps_back_do_not_open_a_file_that_is_on_its_way() {
    let rig = Rig::new(1, 0);
    rig.shows(0);
    // It takes longer to get to a time than the key takes to come again.
    let file = &rig.take.tiles[0].parts[0].file;
    rig.media
        .change(file, |file| file.delay = Duration::from_millis(5));
    rig.player.seek(5 * SECOND, Seek::Exact);
    rig.shows(300);
    let asked = rig.asked(is_pictures);
    for _ in 0..10 {
        rig.player.step(-1);
        std::thread::sleep(Duration::from_millis(10));
    }
    rig.shows(290);
    assert_eq!(rig.asked(is_pictures) - asked, 1);
    rig.close();
}

#[test]
fn a_video_that_is_not_watched_is_not_decoded() {
    let rig = Rig::new(2, 0);
    rig.shows(0);
    rig.player.set_view(view(1));
    until("the other one to close", || rig.media.open_streams() <= 1);
    let is_second = |asked: &Asked| matches!(asked, Asked::Pictures(ask) if ask.file == rig.take.tiles[1].parts[0].file);
    let asked = rig.asked(is_second);
    rig.player.play();
    rig.hear(SECOND / 5);
    until("the first one", || rig.now(0) == Some(12));
    assert_eq!((rig.now(1), rig.asked(is_second)), (Some(0), asked));
    // It comes back in the middle of playing.
    rig.player.set_view(view(2));
    until("its stream", || rig.asked(is_second) > asked);
    rig.hear(SECOND);
    rig.shows(72);
    rig.close();
}

#[test]
fn a_larger_room_gets_larger_pictures() {
    let rig = Rig::new(1, 0);
    rig.shows(0);
    let size = || rig.seen.lock().last().unwrap().3;
    let mut large = view(1);
    large.tiles.insert(0, CanvasSize::new(330, 190));
    rig.player.set_view(large.clone());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        (size(), rig.asked(is_pictures)),
        (ROOM, 1),
        "nearly the same"
    );
    large.tiles.insert(0, CanvasSize::new(900, 500));
    rig.player.set_view(large.clone());
    until("the larger one", || size() == CanvasSize::new(960, 540));
    // Never larger than the video.
    large.tiles.insert(0, CanvasSize::new(4000, 3000));
    rig.player.set_view(large);
    until("the largest one", || size() == CanvasSize::new(1280, 720));
    rig.player.play();
    rig.hear(SECOND / 10);
    rig.shows(6);
    rig.close();
}

#[test]
fn volumes_change_nothing_but_the_volume() {
    let rig = Rig::new(1, 2);
    rig.player.play();
    rig.watch(SECOND / 5);
    let streams = || rig.asked(is_pictures) + rig.asked(is_sounds);
    let asked = streams();
    let mut quiet = view(1);
    let muted = TrackView {
        is_muted: true,
        ..TrackView::default()
    };
    quiet.tracks.insert("Sound 2".into(), muted);
    quiet.volume = 0.5;
    rig.player.set_view(quiet.clone());
    rig.watch(SECOND / 2);
    let last = |rig: &Rig| {
        let heard = rig.sound.heard();
        let frame = heard.len() / 2 - 1;
        (heard[2 * frame], sample_at(frame as u64))
    };
    let (found, whole) = last(&rig);
    assert!((found - whole / 2.0).abs() < 1e-3, "{found} {whole}");
    quiet.is_muted = true;
    rig.player.set_view(quiet);
    rig.watch(SECOND / 2);
    assert_eq!(last(&rig).0, 0.0);
    assert_eq!(streams(), asked);
    rig.close();
}

#[test]
fn effects_change_while_it_plays_and_open_nothing_again() {
    let taken = take(&[(1280, 720)], 2);
    let media = FakeMedia::of(&taken);
    // As with a real file, a picture takes a moment: here a fraction of the time that it is on.
    let file = &taken.tiles[0].parts[0].file;
    media.change(file, |file| file.delay = Duration::from_millis(1));
    let rig = Rig::of(taken, media);
    rig.player.set_view(view(1));
    rig.player.play();
    rig.watch(SECOND);
    let streams = || rig.asked(is_pictures) + rig.asked(is_sounds);
    let asked = streams();
    let last = |rig: &Rig| {
        let heard = rig.sound.heard();
        let frame = heard.len() / 2 - 1;
        (heard[2 * frame], sample_at(frame as u64))
    };
    let mut edit = Edit::default();
    edit.change_track("Sound", |track| track.sound.volume_db = -6.0);
    edit.change_track("Sound 2", |track| track.is_left_out = true);
    rig.player.set_edit(Arc::new(edit.clone()));
    // What was pushed before is heard first: 200 ms, and a step more if it was just mixing.
    rig.watch(SECOND / 2);
    let (found, whole) = last(&rig);
    assert!((found - whole * gain(-6.0)).abs() < 1e-3, "{found} {whole}");
    // Whatever is turned on and off, it goes from one to the other without a jump.
    for (reduce_noise, even_volume) in [(true, false), (true, true), (false, true), (false, false)]
    {
        edit.change_track("Sound", |track| {
            (track.sound.reduce_noise, track.sound.even_volume) = (reduce_noise, even_volume);
        });
        rig.player.set_edit(Arc::new(edit.clone()));
        rig.watch(SECOND / 2);
    }
    let (found, whole) = last(&rig);
    assert!((found - whole * gain(-6.0)).abs() < 1e-3, "{found} {whole}");
    let heard = rig.sound.heard();
    // The sound itself jumps once a second.
    let steps = heard.windows(3).enumerate().skip(2 * 48_000);
    let steps = steps.filter(|(n, _)| (500..47_500).contains(&(n / 2 % 48_000)));
    let jump = steps.fold(0.0_f32, |most, (_, s)| most.max((s[0] - s[2]).abs()));
    assert!(jump < 0.005, "{jump}");
    assert_eq!(streams(), asked);
    rig.close();
}

#[test]
fn a_sound_is_turned_on_while_it_plays() {
    let rig = Rig::new(0, 2);
    let mut one = PlayView::default();
    let off = TrackView {
        is_shown: Some(false),
        ..TrackView::default()
    };
    one.tracks.insert("Sound 2".into(), off);
    rig.player.set_view(one);
    rig.player.play();
    rig.hear(SECOND / 5);
    rig.player.set_view(PlayView::default());
    until("the second stream", || rig.asked(is_sounds) == 2);
    // How loud it is at the end, in terms of one sound.
    let ratio = |heard: &[f32]| {
        let frame = heard.len() / 2 - 1;
        heard[2 * frame] / sample_at(frame as u64)
    };
    let mut heard = rig.sound.heard();
    assert!((ratio(&heard) - 1.0).abs() < 1e-3);
    until("the second sound", || {
        rig.hear(SECOND / 20);
        heard = rig.sound.heard();
        (ratio(&heard) - 2.0).abs() < 1e-3
    });
    // Nothing is missing or twice where one took over from the other. Every second it starts from zero.
    let left: Vec<f32> = heard.chunks(2).skip(1000).map(|frame| frame[0]).collect();
    let jumps = left
        .windows(2)
        .filter(|two| (two[1] - two[0]).abs() > 0.002);
    assert!(jumps.count() <= heard.len() / 96_000);
    assert_eq!(rig.sound.restarts(), 1);
    rig.close();
}

#[test]
fn a_sound_that_takes_long_to_open_is_heard_in_the_end() {
    let rig = Rig::new(0, 2);
    let mut one = PlayView::default();
    let off = TrackView {
        is_shown: Some(false),
        ..TrackView::default()
    };
    one.tracks.insert("Sound 2".into(), off);
    rig.player.set_view(one);
    rig.player.play();
    rig.hear(SECOND / 5);
    let late = SECOND;
    let second = &rig.take.sounds[1].parts[0].file;
    rig.media.change(second, |file| file.look = late);
    rig.player.set_view(PlayView::default());
    until("the second stream", || rig.asked(is_sounds) == 2);
    // Much more than it is opened ahead was heard before its first block comes.
    rig.hear(2 * SECOND);
    std::thread::sleep(late);
    let ratio = || {
        let heard = rig.sound.heard();
        let frame = heard.len() / 2 - 1;
        heard[2 * frame] / sample_at(frame as u64)
    };
    until("both sounds", || {
        rig.hear(SECOND / 100);
        (ratio() - 2.0).abs() < 1e-3
    });
    rig.close();
}

#[test]
fn a_sound_that_plays_again_is_no_problem_any_more() {
    let rig = Rig::new(0, 2);
    let first = &rig.take.sounds[0].parts[0].file;
    rig.media
        .change(first, |file| file.broken = Some("Oh no".into()));
    rig.player.play();
    let problems = || rig.player.state().problems;
    until("the problem", || problems().len() == 1);
    rig.hear(SECOND / 5);
    assert_eq!(problems()[0].with, ProblemWith::Sound("Sound".into()));
    rig.media.change(first, |file| file.broken = None);
    rig.player.seek(5 * SECOND, Seek::Exact);
    until("no problem", || problems().is_empty());
    rig.close();
}

#[test]
fn a_video_that_cannot_be_read_does_not_stop_the_rest() {
    let mut taken = take(&[(1280, 720), (1280, 720)], 2);
    taken.sounds[0].is_on = true;
    let media = FakeMedia::of(&taken);
    for file in [
        &taken.tiles[1].parts[0].file,
        &taken.sounds[1].parts[0].file,
    ] {
        media.change(file, |file| file.broken = Some("Oh no".into()));
    }
    let rig = Rig::of(taken, media);
    rig.player.set_view(view(2));
    rig.player.play();
    rig.hear(SECOND / 5);
    until("the first one", || rig.now(0) == Some(12));
    let mut problems = rig.player.state().problems;
    problems.sort_by_key(|problem| matches!(problem.with, ProblemWith::Sound(_)));
    let with: Vec<_> = problems
        .iter()
        .map(|problem| problem.with.clone())
        .collect();
    let wanted = [
        ProblemWith::Tile("Screen 2".into()),
        ProblemWith::Sound("Sound 2".into()),
    ];
    assert_eq!(with, wanted);
    assert!(
        problems
            .iter()
            .all(|problem| problem.message.contains("Oh no"))
    );
    assert!((rig.sound.heard()[8000] - sample_at(4000)).abs() < 1e-4);
    rig.close();
}

#[test]
fn everything_waits_for_a_slow_video() {
    let rig = Rig::new(2, 1);
    rig.shows(0);
    // From now on it takes a second for every picture.
    let file = rig.take.tiles[1].parts[0].file.clone();
    let slow = |delay| rig.media.change(&file, |file| file.delay = delay);
    slow(SECOND);
    rig.player.seek(2 * SECOND, Seek::Exact);
    rig.player.play();
    until("loading", || rig.player.state().is_loading);
    assert_eq!(rig.position(), 2 * SECOND);
    assert_eq!(
        rig.sound.advance(SECOND),
        Duration::ZERO,
        "nothing is heard"
    );
    // The other one is there already.
    until("the first one", || rig.now(0) == Some(120));
    until("the slow one", || rig.now(1) == Some(120));
    until("the end of loading", || !rig.player.state().is_loading);
    // It cannot follow, so it stops again, at half a second and what the output had.
    let mut heard = Duration::ZERO;
    until("the stop", || {
        heard += rig.sound.advance(SECOND / 100);
        rig.player.state().is_loading
    });
    assert!(heard > SECOND / 3 && heard < SECOND, "{heard:?}");
    // The file is read again with less to do, and now it can.
    slow(Duration::ZERO);
    rig.player.seek(4 * SECOND, Seek::Exact);
    rig.hear(SECOND);
    rig.shows(300);
    until("no more loading", || !rig.player.state().is_loading);
    rig.close();
}

#[test]
fn a_slow_computer_gets_fewer_pictures_and_says_so() {
    let taken = take(&[(1280, 720)], 1);
    let media = FakeMedia::of(&taken);
    // 40 pictures a second.
    let file = &taken.tiles[0].parts[0].file;
    media.change(file, |file| file.delay = Duration::from_millis(25));
    let rig = Rig::of(taken, media);
    rig.player.set_view(view(1));
    rig.player.play();
    // In real time.
    let start = Instant::now();
    let mut heard = Duration::ZERO;
    until("fewer pictures", || {
        heard += rig.sound.advance(start.elapsed().saturating_sub(heard));
        rig.player.state().reduced_fps == Some(30)
    });
    // The reader that was started for them opens the file a moment later.
    until("the third reader", || rig.asked(is_pictures) > 2);
    // Before that it tried the graphics card.
    let asked = rig.media.asked();
    let setups = asked.iter().filter_map(|asked| match asked {
        Asked::Pictures(ask) => Some((ask.use_hardware, ask.rate)),
        _ => None,
    });
    let setups: Vec<_> = setups.collect();
    let (whole, half) = (FrameRate::FPS_60, FrameRate::FPS_30.as_f64());
    assert_eq!(setups[..2], [(false, whole), (true, whole)]);
    assert!(setups[2].0 && setups[2].1.as_f64() == half);
    // Until the next time it is looked for.
    rig.player.seek(9 * SECOND, Seek::Exact);
    until("all pictures", || rig.player.state().reduced_fps.is_none());
    rig.close();
}

#[test]
fn a_trim_begins_with_the_picture_that_was_chosen() {
    let rig = Rig::new(1, 0);
    rig.player.set_view(view(1));
    for number in [61_u16, 62, 64] {
        // Those begin at 1016.7, 1033.3 and 1066.7 ms.
        let at = FrameRate::FPS_60.time_of(number.into());
        let mut edit = Edit::default();
        edit.set_start(at, rig.take.length);
        rig.player.set_edit(Arc::new(edit));
        rig.player.seek(Duration::ZERO, Seek::Exact);
        rig.is_at(at);
        rig.shows(number);
    }
    rig.close();
}

#[test]
fn an_edit_trims_crops_and_fades() {
    let rig = Rig::new(1, 1);
    let mut edit = Edit {
        start_ms: 2000,
        end_ms: Some(3000),
        fade_in_ms: 1000,
        ..Edit::default()
    };
    edit.change_track("Screen", |track| track.crop.right = 0.5);
    edit.change_track("Sound", |track| track.sound.volume_db = 6.0);
    rig.player.set_edit(Arc::new(edit));
    let mut tall = view(1);
    tall.tiles.insert(0, CanvasSize::new(320, 360));
    rig.player.set_view(tall);
    rig.is_at(2 * SECOND);
    let size = || rig.seen.lock().last().map(|seen| seen.3);
    // Half of the width is left, so the whole video is decoded twice as wide as its room.
    until("the crop", || size() == Some(CanvasSize::new(320, 360)));
    rig.player.play();
    rig.hear(SECOND);
    until("the end", || !rig.player.state().is_playing);
    assert_eq!(rig.position(), 3 * SECOND);
    let last = FrameRate::FPS_60.time_of(179);
    until("the last picture", || {
        rig.seen.lock().last().is_some_and(|seen| seen.1 == last)
    });
    let heard = rig.sound.heard();
    assert!(heard.is_empty(), "the output was started over at the end");
    rig.player.seek(Duration::ZERO, Seek::Exact);
    rig.is_at(2 * SECOND);
    rig.player.play();
    rig.hear(SECOND / 2);
    let heard = rig.sound.heard();
    let wanted = sample_at(20_000) * gain(6.0) * 20.0 / 48.0;
    assert!(
        (heard[40_000] - wanted).abs() < 1e-3,
        "{} {wanted}",
        heard[40_000]
    );
    rig.close();
}

#[test]
fn an_output_without_a_device_says_so() {
    let rig = Rig::new(1, 0);
    rig.sound.set_problem(Some("No sound output found.".into()));
    rig.player.play();
    // Without any sound, silence is the clock.
    rig.hear(SECOND / 5);
    rig.shows(12);
    let output = |problem: &PlayerProblem| problem.with == ProblemWith::Output;
    until("the problem", || {
        rig.player.state().problems.iter().any(output)
    });
    assert!(rig.sound.heard().iter().all(|sample| *sample == 0.0));
    rig.close();
}

#[test]
fn a_dropped_player_closes_its_files() {
    let rig = Rig::new(2, 2);
    rig.player.play();
    rig.hear(SECOND / 10);
    let media = rig.media.clone();
    drop(rig);
    until("the end", || media.open_streams() == 0);
}

#[test]
fn a_paused_player_does_nothing() {
    let rig = Rig::new(2, 1);
    rig.shows(0);
    until("key pictures", || {
        (0..2).all(|tile| rig.player.key_pictures(tile).is_some())
    });
    let events = rig.player.events();
    let (asked, seen) = (rig.media.asked().len(), rig.seen.lock().len());
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        (rig.media.asked().len(), rig.seen.lock().len()),
        (asked, seen)
    );
    assert_eq!(events.try_iter().count(), 0);
    rig.close();
}

#[test]
fn a_file_that_begins_later_is_black_until_then() {
    let taken = take(&[(1280, 720)], 1);
    let media = FakeMedia::of(&taken);
    let late = FakeFile {
        start: 2 * SECOND,
        ..FakeFile::video(1280, 720)
    };
    media.add(&taken.tiles[0].parts[0].file, late);
    let rig = Rig::of(taken, media);
    rig.player.set_view(view(1));
    until("a black picture", || {
        rig.seen.lock().last().is_some_and(|seen| seen.2.is_none())
    });
    rig.player.seek(3 * SECOND, Seek::Exact);
    rig.shows(60);
    rig.close();
}

#[test]
fn the_clock_is_smooth_and_never_goes_back() {
    let start = Instant::now();
    let mut clock = Clock::new(start);
    let at = |ms: f64| start + Duration::from_secs_f64(ms / 1000.0);
    let mut last = 0.0;
    let mut steps = Vec::new();
    // An output that starts after 30 ms and counts in blocks of 5 ms, looked at every millisecond.
    for ms in 0..2000 {
        let heard = (ms as f64 - 30.0).max(0.0);
        let blocks = (heard / 5.0).floor() * 240.0;
        let now = clock
            .tick(at(ms.into()), blocks as u64, 1 << 30)
            .as_secs_f64()
            * 1000.0;
        assert!(now >= last, "{ms}: {now} after {last}");
        if ms > 1000 {
            steps.push(now - last);
            assert!((now - heard).abs() < 6.0, "{ms}: {now}, not {heard}");
        }
        last = now;
    }
    assert!(
        steps.iter().all(|step| (0.8..1.2).contains(step)),
        "{steps:?}"
    );
    // It stands still.
    let stood = clock.tick(at(2100.0), 480 * 197, 1 << 30);
    assert_eq!(clock.tick(at(3000.0), 480 * 197, 1 << 30), stood);
    // The computer slept, and the output was heard on.
    let far = clock.tick(at(3001.0), 480_000, 1 << 30);
    assert!(
        far.abs_diff(10 * SECOND) < Duration::from_millis(12),
        "{far:?}"
    );
}
