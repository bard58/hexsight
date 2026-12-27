//! The queue of the icon downloads and the threads that work on it.
//!
//! The threads are few and never end (`net.rs` says why). Without work they block on a condition
//! variable with no timeout, so they cost no wakeup. An icon that a view asked for goes before
//! the icons to load in advance (the warm-up). All icons come from one public host that serves
//! the community for free, so a failed icon tries again after a growing pause, a few times at
//! most, and a host that does not answer gets one request at a time.

use crate::cache::{self, Fail};
use crate::worker::Shared;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The threads that load icons, so also the most connections at the same time.
pub const WORKERS: usize = 6;

/// The pauses after a failed try of one icon, in seconds. After the last one the icon rests.
const RETRY: [u64; 5] = [1, 2, 4, 8, 16];

/// An icon that failed all its tries starts again only when a view asks for it after this time.
const REST: Duration = Duration::from_secs(60);

/// After this many failures in a row, the host counts as down: one request at a time, with a
/// pause before each. The pause starts at one second and doubles up to `DOWN_MAX`.
const DOWN_AFTER: u32 = 4;
const DOWN_MAX: Duration = Duration::from_secs(60);

/// The icons step back for the stats of the own champion for this long at most, once for the
/// index and once for the file. A host that hangs must not hold them for its whole timeout.
const OWN_MAX: Duration = Duration::from_secs(3);

/// How long an icon in the cache stays fresh.
const ICON_AGE: Duration = Duration::from_secs(30 * 24 * 3600);

/// One icon that is not loaded yet.
struct Icon {
    /// A view waits for it. The window draws again when it is there.
    asked: bool,
    /// Its place in the order.
    seq: u64,
    loading: bool,
    fails: usize,
    /// No try before this time.
    due: Option<Instant>,
    /// The server says that the file does not exist.
    gone: bool,
}

impl Icon {
    /// It can load, now or after its pause.
    fn waits(&self) -> bool {
        !self.loading && !self.gone && self.fails <= RETRY.len()
    }

    fn ready(&self, now: Instant) -> bool {
        self.waits() && self.due.is_none_or(|t| t <= now)
    }
}

/// What a thread does next.
#[derive(Debug, PartialEq)]
enum Next {
    Load(String),
    /// Nothing to do before this time, or before the queue changes (`None`).
    Wait(Option<Instant>),
}

#[derive(Default)]
struct Queue {
    icons: HashMap<String, Icon>,
    seq: u64,
    /// Other downloads of the page that run now (see `Icons::page_load`).
    page_loads: usize,
    /// The stats of the own champion load (the index, then the file), and the icons step back
    /// until this time at most.
    own_until: Option<Instant>,
    /// Failures in a row, over all icons.
    fails: u32,
    /// The pause of a host that is down, and its end.
    pause: Duration,
    down_until: Option<Instant>,
}

impl Queue {
    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// Add an icon, or note that a view waits for it now. True when there may be new work.
    fn add(&mut self, url: &str, asked: bool, now: Instant) -> bool {
        if url.is_empty() {
            return false;
        }
        if let Some(i) = self.icons.get_mut(url) {
            let rested = asked && i.fails > RETRY.len() && i.due.is_none_or(|t| t <= now);
            if rested {
                i.fails = 0;
            }
            let news = (asked && !i.asked) || rested;
            i.asked |= asked;
            return news && i.ready(now);
        }
        let seq = self.next_seq();
        let icon = Icon {
            asked,
            seq,
            loading: false,
            fails: 0,
            due: None,
            gone: false,
        };
        self.icons.insert(url.to_string(), icon);
        true
    }

    /// The next icon to load: first what a view waits for, then the warm-up in its order. While
    /// the page loads something, the warm-up keeps to one connection. A slow line then gives the
    /// page as much as with a single icon thread.
    fn take(&mut self, now: Instant) -> Next {
        let loading = |asked| {
            self.icons
                .values()
                .filter(|i| i.loading && i.asked == asked)
                .count()
        };
        let (page, warm) = (loading(true), loading(false));
        if self.fails >= DOWN_AFTER {
            if page + warm > 0 {
                return Next::Wait(None);
            }
            if let Some(t) = self.down_until.filter(|&t| t > now) {
                return Next::Wait(Some(t));
            }
        }
        // The player reads the stats of the own champion first. No new warm-up icon starts
        // beside them, and one icon for a view at most.
        let own = self.own_until.filter(|&t| t > now);
        let warm_ok = own.is_none() && (warm == 0 || (self.page_loads == 0 && page == 0));
        let page_ok = own.is_none() || page == 0;
        let may = |i: &Icon| i.waits() && if i.asked { page_ok } else { warm_ok };
        let next = self
            .icons
            .iter_mut()
            .filter(|(_, i)| may(i) && i.ready(now))
            .min_by_key(|(_, i)| (!i.asked, i.seq));
        if let Some((url, i)) = next {
            i.loading = true;
            return Next::Load(url.clone());
        }
        Next::Wait(
            self.icons
                .values()
                .filter(|i| i.waits())
                .filter_map(|i| if may(i) { i.due } else { own })
                .min(),
        )
    }

    /// Keep the result of one load. True when a view waits for the icon and it is there.
    fn finish(&mut self, url: &str, got: Result<(), Fail>, now: Instant) -> bool {
        let seq = self.next_seq();
        let why = match got {
            Ok(()) => {
                self.fails = 0;
                return self.icons.remove(url).is_some_and(|i| i.asked);
            }
            Err(why) => why,
        };
        let Some(i) = self.icons.get_mut(url) else {
            return false;
        };
        i.loading = false;
        if matches!(why, Fail::Status(404 | 410)) {
            // The host answers, and another try gives the same answer.
            i.gone = true;
            self.fails = 0;
            return false;
        }
        let pause = RETRY.get(i.fails).map_or(REST, |&s| Duration::from_secs(s));
        i.fails += 1;
        i.due = Some(now + pause);
        // The other icons go first.
        i.seq = seq;
        let was_down = self.fails >= DOWN_AFTER;
        self.fails += 1;
        if matches!(why, Fail::Status(429 | 503)) {
            // The host asks for fewer requests.
            self.fails = self.fails.max(DOWN_AFTER);
        }
        if self.fails >= DOWN_AFTER {
            // Requests that ran already when the host went down do not make the pause longer.
            if !was_down {
                self.pause = Duration::from_secs(1);
                self.down_until = Some(now + self.pause);
            } else if self.down_until.is_none_or(|t| t <= now) {
                self.pause = (self.pause * 2).min(DOWN_MAX);
                self.down_until = Some(now + self.pause);
            }
        }
        false
    }
}

/// The icon queue. The window, the data thread, and the icon threads share it.
#[derive(Default)]
pub struct Icons {
    queue: Mutex<Queue>,
    changed: Condvar,
}

impl Icons {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap()
    }

    /// A view waits for this icon. It asks again in each frame until the icon is there. An icon
    /// that loads already gets the mark too, so the window draws again when it comes.
    pub fn ask(&self, url: &str) {
        if self.lock().add(url, true, Instant::now()) {
            self.changed.notify_one();
        }
    }

    /// Load these icons in advance. They wake no window.
    pub fn warm(&self, urls: impl IntoIterator<Item = String>) {
        let mut q = self.lock();
        let now = Instant::now();
        for url in urls {
            q.add(&url, false, now);
        }
        self.changed.notify_all();
    }

    /// Another thread loads a file for the page. The warm-up steps back until the guard drops.
    /// With `own`, the stats of the own champion wait for this file. All icons then step back,
    /// for `OWN_MAX` at most.
    pub fn page_load(&self, own: bool) -> PageLoad<'_> {
        let mut q = self.lock();
        q.page_loads += 1;
        if own {
            q.own_until = Some(Instant::now() + OWN_MAX);
        }
        PageLoad { icons: self, own }
    }

    /// Wait for the next icon to load.
    fn next(&self) -> String {
        let mut q = self.lock();
        loop {
            let now = Instant::now();
            q = match q.take(now) {
                Next::Load(url) => return url,
                Next::Wait(None) => self.changed.wait(q).unwrap(),
                Next::Wait(Some(t)) => self.changed.wait_timeout(q, t - now).unwrap().0,
            };
        }
    }

    fn finish(&self, url: &str, got: Result<(), Fail>) -> bool {
        let mut q = self.lock();
        let wake = q.finish(url, got, Instant::now());
        // The end of one load can open the way for more than one thread.
        if q.icons.values().any(Icon::waits) {
            self.changed.notify_all();
        }
        wake
    }
}

/// The page loads something else while this lives (see `Icons::page_load`).
pub struct PageLoad<'a> {
    icons: &'a Icons,
    own: bool,
}

impl PageLoad<'_> {
    /// The stats index is there, and the file of the own champion comes next. The icons stay
    /// back after this guard drops, until that file ends or the time of this step is over.
    pub fn hand_over(&mut self) {
        self.own = false;
    }
}

impl Drop for PageLoad<'_> {
    fn drop(&mut self) {
        let mut q = self.icons.lock();
        q.page_loads -= 1;
        if self.own {
            q.own_until = None;
        }
        if (q.page_loads == 0 || self.own) && q.icons.values().any(Icon::waits) {
            self.icons.changed.notify_all();
        }
    }
}

/// One icon thread. The threads share `web`, so they share its open connections.
pub fn icon_loop(
    shared: Arc<Mutex<Shared>>,
    ctx: egui::Context,
    icons: Arc<Icons>,
    web: ureq::Agent,
) {
    loop {
        load_one(&shared, &ctx, &icons, |url| {
            cache::get(&web, url, ICON_AGE, false)
        });
    }
}

/// Wait for one icon and load it with `get`. The icon is in `shared` before the queue forgets it.
/// A view that asks in between puts it in the queue again, and the next look finds it.
fn load_one(
    shared: &Mutex<Shared>,
    ctx: &egui::Context,
    icons: &Icons,
    get: impl Fn(&str) -> Result<Vec<u8>, cache::Failure>,
) {
    let url = icons.next();
    let have = shared.lock().unwrap().icons.contains_key(&url);
    let got = if have {
        Ok(())
    } else {
        get(&url).map_err(|f| f.why).map(|bytes| {
            let bytes = egui::load::Bytes::from(bytes);
            shared.lock().unwrap().icons.insert(url.clone(), bytes);
        })
    };
    if icons.finish(&url, got) {
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const SEC: Duration = Duration::from_secs(1);

    fn load(url: &str) -> Next {
        Next::Load(url.to_string())
    }

    fn warm_queue(n: usize, now: Instant) -> Queue {
        let mut q = Queue::default();
        for i in 0..n {
            assert!(q.add(&format!("w{i}"), false, now));
        }
        q
    }

    #[test]
    fn an_icon_that_a_view_waits_for_goes_before_the_warm_up() {
        let now = Instant::now();
        let mut q = warm_queue(3, now);
        assert_eq!(q.take(now), load("w0"));
        assert!(q.add("a", true, now));
        // A warm-up icon that a view asks for moves up too, and keeps one place only.
        assert!(q.add("w2", true, now));
        assert!(!q.add("w2", true, now), "the next frame adds nothing");
        assert_eq!(q.take(now), load("w2"));
        assert_eq!(q.take(now), load("a"));
        assert!(!q.add("", true, now), "an empty URL is no icon");
        assert_eq!(q.icons.len(), 4);
    }

    #[test]
    fn an_icon_wakes_the_window_only_when_a_view_asked_for_it() {
        let now = Instant::now();
        let mut q = warm_queue(2, now);
        assert_eq!(q.take(now), load("w0"));
        assert_eq!(q.take(now), load("w1"));
        // The view asks for w1 while the warm-up loads it: no second load, but a wake.
        assert!(!q.add("w1", true, now));
        assert_eq!(q.take(now), Next::Wait(None));
        assert!(!q.finish("w0", Ok(()), now));
        assert!(q.finish("w1", Ok(()), now));
        assert!(q.icons.is_empty());
    }

    #[test]
    fn the_warm_up_keeps_to_one_connection_while_the_page_loads() {
        let now = Instant::now();
        let mut q = warm_queue(4, now);
        q.page_loads = 1;
        assert_eq!(q.take(now), load("w0"));
        assert_eq!(q.take(now), Next::Wait(None));
        q.page_loads = 0;
        assert_eq!(q.take(now), load("w1"));
        // An icon for a view counts as the page. More than one can load at once.
        q.add("a", true, now);
        q.add("b", true, now);
        assert_eq!(q.take(now), load("a"));
        assert_eq!(q.take(now), load("b"));
        assert_eq!(q.take(now), Next::Wait(None));
        q.finish("a", Ok(()), now);
        q.finish("b", Ok(()), now);
        assert_eq!(q.take(now), load("w2"));
    }

    /// A queue with two warm-up icons, of which one loads, and three icons for a view.
    fn busy_icons(now: Instant) -> Icons {
        let icons = Icons::default();
        icons.warm(["w0".to_string(), "w1".to_string()]);
        assert_eq!(icons.lock().take(now), load("w0"));
        for url in ["a", "b", "c"] {
            icons.ask(url);
        }
        icons
    }

    #[test]
    fn the_icons_step_back_for_the_stats_of_the_own_champion() {
        let now = Instant::now();
        let icons = busy_icons(now);
        // The stats index loads. The icon that runs already may end, and one for a view starts.
        let mut index = icons.page_load(true);
        let end = icons.lock().own_until.unwrap();
        assert_eq!(icons.lock().take(now), load("a"));
        assert_eq!(icons.lock().take(now), Next::Wait(Some(end)));
        // The index is there. No icon slips in before the own file starts.
        index.hand_over();
        drop(index);
        assert_eq!(icons.lock().take(now), Next::Wait(Some(end)));
        let own = icons.page_load(true);
        assert!(icons.lock().own_until.unwrap() >= end, "a new step");
        icons.finish("w0", Ok(()));
        icons.finish("a", Ok(()));
        assert_eq!(icons.lock().take(now), load("b"));
        assert!(matches!(icons.lock().take(now), Next::Wait(Some(_))));
        // The own file is there, or it failed: the guard drops in both cases.
        drop(own);
        assert_eq!(icons.lock().own_until, None);
        assert_eq!(icons.lock().take(now), load("c"));
    }

    #[test]
    fn a_failed_index_ends_the_wait_of_the_icons() {
        let now = Instant::now();
        let icons = busy_icons(now);
        drop(icons.page_load(true));
        for url in ["a", "b", "c"] {
            assert_eq!(icons.lock().take(now), load(url));
        }
    }

    #[test]
    fn a_host_that_hangs_holds_the_icons_for_a_short_time_only() {
        let now = Instant::now();
        let icons = busy_icons(now);
        let _own = icons.page_load(true);
        let end = icons.lock().own_until.unwrap();
        assert!(end <= Instant::now() + OWN_MAX);
        assert_eq!(icons.lock().take(now), load("a"));
        assert_eq!(icons.lock().take(end - SEC), Next::Wait(Some(end)));
        assert_eq!(icons.lock().take(end), load("b"));
        assert_eq!(icons.lock().take(end), load("c"));
    }

    #[test]
    fn another_file_of_the_page_does_not_hold_the_icons_of_a_view() {
        let now = Instant::now();
        let icons = busy_icons(now);
        let _page = icons.page_load(false);
        for url in ["a", "b", "c"] {
            assert_eq!(icons.lock().take(now), load(url));
        }
        assert_eq!(icons.lock().take(now), Next::Wait(None));
    }

    #[test]
    fn an_empty_queue_blocks_without_a_timeout_also_while_the_own_stats_load() {
        let now = Instant::now();
        let mut q = Queue {
            own_until: Some(now + OWN_MAX),
            ..Default::default()
        };
        assert_eq!(q.take(now), Next::Wait(None));
    }

    #[test]
    fn a_failed_icon_tries_again_after_growing_pauses_and_then_rests() {
        let mut now = Instant::now();
        let mut q = Queue::default();
        q.add("a", true, now);
        for pause in RETRY {
            assert_eq!(q.take(now), load("a"));
            assert!(!q.finish("a", Err(Fail::Timeout), now));
            // Only this icon fails: the host is up.
            q.fails = 0;
            assert!(!q.add("a", true, now), "a frame does not end the pause");
            let due = now + Duration::from_secs(pause);
            assert_eq!(q.take(now), Next::Wait(Some(due)));
            now = due;
        }
        assert_eq!(q.take(now), load("a"));
        q.finish("a", Err(Fail::Timeout), now);
        q.fails = 0;
        // The last try failed. No thread waits for it with a timeout.
        assert_eq!(q.take(now + REST), Next::Wait(None));
        assert!(!q.add("a", true, now));
        assert_eq!(q.take(now), Next::Wait(None));
        assert!(q.add("a", true, now + REST), "a view can start it again");
        assert_eq!(q.take(now + REST), load("a"));
    }

    #[test]
    fn a_file_that_does_not_exist_is_not_asked_again() {
        let now = Instant::now();
        for status in [404, 410] {
            let mut q = Queue::default();
            q.add("a", true, now);
            assert_eq!(q.take(now), load("a"));
            assert!(!q.finish("a", Err(Fail::Status(status)), now));
            assert!(!q.add("a", true, now + 100 * REST));
            assert_eq!(q.take(now + 100 * REST), Next::Wait(None));
            assert_eq!(q.fails, 0);
        }
    }

    #[test]
    fn a_host_that_is_down_gets_one_request_at_a_time_with_growing_pauses() {
        let t0 = Instant::now();
        let mut q = warm_queue(200, t0);
        for i in 0..6 {
            assert_eq!(q.take(t0), load(&format!("w{i}")));
        }
        for i in 0..6 {
            q.finish(&format!("w{i}"), Err(Fail::Network), t0);
        }
        // The two requests that ran already do not make the first pause longer.
        assert_eq!(q.take(t0), Next::Wait(Some(t0 + SEC)));
        // An hour without a network: about one request a minute.
        let (mut now, mut tries, mut pauses) = (t0, 0, vec![]);
        while now < t0 + 3600 * SEC {
            match q.take(now) {
                Next::Load(url) => {
                    assert_eq!(q.take(now), Next::Wait(None), "one at a time");
                    q.finish(&url, Err(Fail::Network), now);
                    tries += 1;
                }
                Next::Wait(t) => {
                    let t = t.unwrap();
                    pauses.push((t - now).as_secs());
                    now = t;
                }
            }
        }
        assert_eq!(pauses[..8], [1, 2, 4, 8, 16, 32, 60, 60]);
        assert!((60..70).contains(&tries), "{tries}");
        // The first answer opens all connections again, and every icon is still there.
        let Next::Load(url) = q.take(now) else {
            panic!("no icon left")
        };
        q.finish(&url, Ok(()), now);
        for _ in 0..6 {
            assert!(matches!(q.take(now), Next::Load(_)));
        }
        assert_eq!(q.icons.len(), 199);
    }

    #[test]
    fn a_host_that_asks_for_fewer_requests_gets_one_at_a_time_at_once() {
        for status in [429, 503] {
            let now = Instant::now();
            let mut q = warm_queue(3, now);
            assert_eq!(q.take(now), load("w0"));
            q.finish("w0", Err(Fail::Status(status)), now);
            assert_eq!(q.take(now), Next::Wait(Some(now + SEC)));
            assert_eq!(q.take(now + SEC), load("w1"));
            assert_eq!(q.take(now + SEC), Next::Wait(None));
        }
    }

    /// The icon threads with `get` in place of the download, and the number of window wakes.
    /// The threads block for the rest of the test run, as in the app.
    fn threads(
        get: impl Fn(&str) -> Result<Vec<u8>, cache::Failure> + Send + Sync + 'static,
    ) -> (Arc<Mutex<Shared>>, Arc<Icons>, Arc<AtomicUsize>) {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (icons, wakes) = (Arc::new(Icons::default()), Arc::new(AtomicUsize::new(0)));
        let ctx = egui::Context::default();
        let w = wakes.clone();
        ctx.set_repaint_observer(move |_| {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let get = Arc::new(get);
        for _ in 0..WORKERS {
            let (s, c, i, get) = (shared.clone(), ctx.clone(), icons.clone(), get.clone());
            std::thread::spawn(move || {
                loop {
                    load_one(&s, &c, &i, |url| get(url));
                }
            });
        }
        (shared, icons, wakes)
    }

    fn wait_for(what: &str, ok: impl Fn() -> bool) {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < 30 * SEC, "{what} did not happen");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn the_threads_load_each_icon_once_and_wake_the_window_for_asked_icons_only() {
        let (now, most, all) = (AtomicUsize::new(0), Arc::default(), Arc::default());
        let (m, a): (Arc<AtomicUsize>, Arc<AtomicUsize>) = (most, all);
        let (most, all) = (m.clone(), a.clone());
        let (shared, icons, wakes) = threads(move |_| {
            a.fetch_add(1, Ordering::SeqCst);
            m.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(5));
            now.fetch_sub(1, Ordering::SeqCst);
            Ok(vec![1])
        });
        icons.warm((0..60).map(|i| format!("w{i}")));
        let loaded = || shared.lock().unwrap().icons.len();
        wait_for("the warm-up", || loaded() == 60);
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        // Two frames ask for the same new icon and for one that just came.
        for _ in 0..2 {
            icons.ask("a");
        }
        icons.ask("w5");
        wait_for("the wakes", || wakes.load(Ordering::SeqCst) >= 2);
        wait_for("the empty queue", || icons.lock().icons.is_empty());
        assert_eq!(loaded(), 61);
        assert_eq!(all.load(Ordering::SeqCst), 61, "one download for each icon");
        assert!(most.load(Ordering::SeqCst) <= WORKERS);
    }

    #[test]
    fn a_view_that_asks_while_the_warm_up_loads_the_icon_gets_its_wake() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let g = gate.clone();
        let (shared, icons, wakes) = threads(move |_| {
            let open = g.0.lock().unwrap();
            drop(g.1.wait_while(open, |o| !*o).unwrap());
            Ok(vec![1])
        });
        icons.warm(["w".to_string()]);
        wait_for("the load", || icons.lock().icons["w"].loading);
        icons.ask("w");
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        wait_for("the wake", || wakes.load(Ordering::SeqCst) == 1);
        assert!(shared.lock().unwrap().icons.contains_key("w"));
    }
}
