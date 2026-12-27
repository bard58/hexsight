//! Background threads. The UI thread never waits for the network or OCR.
//! - poll thread: League client state and live game state, about once a second.
//! - data thread: static data and the stats index (network, with retries).
//! - fetch thread: per-champion stats on demand.
//! - icon threads: icon downloads (see `icons.rs`).
//! - ocr thread: reads the offered augment cards while a pick is due.
//! - key thread: global hotkeys.
//! - history thread: saves the games of the player (waits without work most of the time).

use crate::data::{self, LoadError, NoStats, Stats};
use crate::history::{self, Game};
use crate::i18n::{Key, Lang};
use crate::icons::{self, Icons};
use crate::lcu::{self, ChampSelect, Lcu, LiveClient, Phase, TradeCall};
use crate::model::{ChampStats, StaticData, is_mayhem};
use crate::ocr::{
    self, CaptureHealth, CaptureWatch, Card, Desk, Geometry, Line, Matcher, Ocr, ScanRecord,
};
use crate::suggest::{self, Advice, MyStats, Roster};
use crate::{cache, update, win};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// The levels of the pick screens in ARAM Mayhem. A screen that shows at
/// another level is still read: the heartbeat scan finds it.
pub const PICK_LEVELS: [i64; 4] = [3, 7, 11, 15];

/// A pick screen that OCR never saw: stop waiting for it after this time.
const WAIT_GIVE_UP: Duration = Duration::from_secs(45);

/// While picks are left, capture the screen this often even when no pick is
/// due. A pick screen at an unexpected level is then still seen.
///
/// A heartbeat capture first runs the cheap `ocr::cards_visible` check (about
/// 5 us) and does the 200 ms read only when cards show or `FULL_READ_EVERY` is
/// due. A late pick screen is seen after 1.5 s at most. The capture
/// takes only the area of that check first (see `glance`).
const HEARTBEAT: Duration = Duration::from_millis(1500);

/// The heartbeat after the last normal pick screen (`Picks::Finished`). A game has four
/// screens, so a fifth one is rare (a Headliner). Five seconds still finds it.
const HEARTBEAT_FINISHED: Duration = Duration::from_secs(5);

/// A heartbeat capture without cards is not read. But a full read still runs
/// at least this often, so a screen layout that the check does not know (a
/// window shape or a color filter that nobody tested) is still seen.
const FULL_READ_EVERY: Duration = Duration::from_secs(30);

/// A band signature (see `ocr::band_signature`) may stand in for an OCR read
/// for this long. Then one real read runs, so a change that the signature
/// missed (a glow that hides a small text change) shows after 10 s at most.
/// The real read costs about 90 ms: under 1 % of one core at this rate.
const SIG_REUSE_MAX: Duration = Duration::from_secs(10);

/// Pause after a scan while cards show. With a 5 ms capture and a 90 ms read, a
/// scan that reads costs 13.7 % of one core at 600 ms. After a scan that the
/// signature answered (the band did not change), the next scan costs about 5 ms,
/// so the pause is 300 ms: 1.7 % per scan, and 2.5 % over 10 s with the forced
/// read. A band that changes all the time (an animation) keeps 600 ms.
const CARDS_PAUSE: Duration = Duration::from_millis(600);
const CARDS_PAUSE_STEADY: Duration = Duration::from_millis(300);

/// While the screen is locked there is nothing to read: look again this often.
const LOCKED_PAUSE: Duration = Duration::from_secs(1);
/// Most pick screens in one game. Four is normal. Headliners (patch 26.21,
/// for example K/DA) can add more, so the reader keeps a margin.
const MAX_PICKS: usize = 6;

/// The last scan (one image) stays in memory this long after a game, then
/// Hexsight frees it. The Settings page can save it until then.
const SCAN_KEEP: Duration = Duration::from_secs(10 * 60);

/// Pauses before each try to read a finished game from the match history. The
/// game can show up late, so the five tries spread over about two minutes.
const GAME_TRIES: [Duration; 5] = [
    Duration::from_secs(4),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(30),
    Duration::from_secs(60),
];

/// A toast shows at least this long before the next message takes its place.
const TOAST_MIN: Duration = Duration::from_millis(1500);

/// At most this many messages wait for their turn.
const TOAST_QUEUE: usize = 3;

/// The first import tries again after this pause (the client may not be signed
/// in yet), at most `IMPORT_TRIES` times.
const IMPORT_PAUSE: Duration = Duration::from_secs(30);
const IMPORT_TRIES: usize = 10;

/// The first import takes this many Mayhem games.
const IMPORT_GAMES: usize = 20;

/// The session read in game stops after this many tries without a game id.
const GAME_ID_TRIES: u32 = 30;

/// The stats of a champion that did not load (`NoStats::Transient`) are tried
/// again after this pause. A missing champion waits for the next stats index.
const STATS_RETRY: Duration = Duration::from_secs(60);

/// The pauses after a failed try for another champion (bench, team, enemy), in seconds. After the
/// last one, the champion waits for a new request. Each is shorter than `STATS_RETRY`.
const FETCH_AGAIN: [u64; 4] = [5, 10, 20, 40];

/// With no request, the fetch thread looks at the own champion this often. Its
/// stats then load in every phase, also while the window draws nothing.
const FETCH_TICK: Duration = Duration::from_secs(5);

/// The player list (for the item suggestions) is read this often, and at once after a purchase.
const ROSTER_EVERY: Duration = Duration::from_secs(4);

/// While the player is dead (the shop is open), and for `FAST_AFTER_BUY` after a purchase, the player
/// list is read on each pass of a game (one each second). The value is a bit under one second, so a
/// slow request does not skip a pass.
const ROSTER_FAST: Duration = Duration::from_millis(900);
const FAST_AFTER_BUY: Duration = Duration::from_secs(10);

/// A drop of this much gold between two passes is a purchase: the player list is read at once. A
/// 150-gold part counts, also with the gold that a pass brings in.
const PURCHASE_DROP: u32 = 100;

#[derive(Default, Clone)]
pub struct Live {
    pub level: i64,
    /// Your gold (`currentGold` of the Live Client). `None` when the answer lacks it.
    pub gold: Option<u32>,
    /// Your own armor and magic resist (`championStats` of the same answer).
    pub stats: Option<MyStats>,
}

impl Live {
    /// Pick screens due at this level (0..=4). 0 while the level is unknown
    /// and below the first pick level.
    pub fn picks_due(&self) -> usize {
        PICK_LEVELS.iter().filter(|&&l| self.level >= l).count()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    /// Offered augments, left to right: the id and the place of the title line
    /// of the card (fractions of the captured area, 0 to 1).
    pub cards: Vec<Card>,
    /// Pick screen number in this game (1..=`MAX_PICKS`).
    pub screen: usize,
    /// Where the scan read the cards, in screen pixels. The badges on the cards
    /// need it. `None` when the scan did not read the game window.
    pub geometry: Option<Geometry>,
}

impl Offer {
    /// The augment ids only. The place of a card can move by a pixel between scans.
    pub fn augment_ids(&self) -> Vec<i64> {
        self.cards.iter().map(|c| c.id).collect()
    }
}

/// Where Hexsight got the own champion: the champ select session, or the live game.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChampSource {
    ChampSelect,
    LiveClient,
}

/// How many times the window writes the item sets of one champion in a champ select.
pub const SETS_MAX_TRIES: u8 = 3;
/// The pause after a failed write, before the window tries again.
pub const SETS_RETRY: Duration = Duration::from_secs(5);

/// The item sets of the shop folder. One value holds what the window asked, what the worker
/// answered, and what a clear did. The window and the worker both change it under the `Shared`
/// lock, only through the methods below.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ShopSets {
    /// Nothing asked in this champ select.
    #[default]
    None,
    /// The window asked the worker to write the sets of this champion. `tries` counts the asks.
    Asked { champion: i64, tries: u8 },
    /// The sets of this champion are in the shop folder.
    Written(i64),
    /// The last write failed at `at`. The window may try again after `SETS_RETRY`.
    Failed {
        champion: i64,
        tries: u8,
        at: Instant,
    },
    /// The worker deletes our sets (the setting is off).
    Clearing,
    /// Our sets are deleted.
    Cleared,
    /// The last clear did not run (no League folder yet) or failed. The next champ select tries again.
    ClearFailed,
}

impl ShopSets {
    /// The champion whose sets are in the shop now.
    pub fn written(self) -> Option<i64> {
        match self {
            ShopSets::Written(c) => Some(c),
            _ => None,
        }
    }

    /// Whether the window should ask for the sets of `champion` at `now`. A new champion always
    /// qualifies. After a failed write the same champion qualifies again after `SETS_RETRY`, up to
    /// `SETS_MAX_TRIES` asks.
    pub fn due(self, champion: i64, now: Instant) -> bool {
        match self {
            ShopSets::Asked { champion: c, .. } | ShopSets::Written(c) => c != champion,
            ShopSets::Failed {
                champion: c,
                tries,
                at,
            } => c != champion || (tries < SETS_MAX_TRIES && now >= at + SETS_RETRY),
            ShopSets::None | ShopSets::Clearing | ShopSets::Cleared | ShopSets::ClearFailed => true,
        }
    }

    /// When the next try of a failed write of `champion` is due. `None` when none waits.
    pub fn retry_at(self, champion: i64) -> Option<Instant> {
        match self {
            ShopSets::Failed {
                champion: c,
                tries,
                at,
            } if c == champion && tries < SETS_MAX_TRIES => Some(at + SETS_RETRY),
            _ => None,
        }
    }

    /// The window sends `Cmd::WriteItemSet` for `champion`.
    pub fn ask(self, champion: i64) -> ShopSets {
        let tries = match self {
            ShopSets::Failed {
                champion: c, tries, ..
            } if c == champion => tries,
            _ => 0,
        };
        ShopSets::Asked {
            champion,
            tries: tries.saturating_add(1),
        }
    }

    /// The worker finished the write for `champion`. An answer for a champion that is no longer
    /// asked (the setting went off, a new champ select) changes nothing.
    pub fn write_done(self, champion: i64, ok: bool, now: Instant) -> ShopSets {
        match self {
            ShopSets::Asked { champion: c, tries } if c == champion => {
                if ok {
                    ShopSets::Written(champion)
                } else {
                    ShopSets::Failed {
                        champion,
                        tries,
                        at: now,
                    }
                }
            }
            other => other,
        }
    }

    /// Newer stats of `champion` replaced the ones that its sets came from: write them again.
    fn outdated(self, champion: i64) -> ShopSets {
        match self {
            ShopSets::Asked { champion: c, .. } | ShopSets::Written(c) if c == champion => {
                ShopSets::None
            }
            other => other,
        }
    }

    /// A new champ select starts. Sets of the last one are forgotten, and a clear that failed
    /// gets one more try. A clear that runs or is done stays as it is.
    pub fn new_champ_select(self) -> ShopSets {
        match self {
            ShopSets::Clearing | ShopSets::Cleared => self,
            _ => ShopSets::None,
        }
    }

    /// The setting goes on: write again in the next champ select.
    pub fn switch_on(self) -> ShopSets {
        ShopSets::None
    }

    /// The setting goes off, or a clear is due: the window sends `Cmd::ClearItemSets` at once.
    pub fn switch_off(self) -> ShopSets {
        ShopSets::Clearing
    }

    /// With the setting off, the window sends one clear in a champ select that has none yet
    /// (for files of an older run).
    pub fn clear_due(self) -> bool {
        self == ShopSets::None
    }

    /// The worker finished a clear. After the setting went on again, the answer changes nothing.
    pub fn clear_done(self, ok: bool) -> ShopSets {
        match self {
            ShopSets::Clearing if ok => ShopSets::Cleared,
            ShopSets::Clearing => ShopSets::ClearFailed,
            other => other,
        }
    }
}

#[derive(Default)]
pub struct Shared {
    pub phase: Phase,
    pub queue: Option<i64>,
    pub champ_select: Option<ChampSelect>,
    /// Last known own champion (champ select, then in game).
    pub my_champion: Option<i64>,
    pub locale: String,
    /// The language of the interface. The window sets it. The messages that
    /// the worker threads write (`say`) use it.
    pub lang: Lang,
    pub static_data: Option<Arc<StaticData>>,
    pub stats: Option<Arc<Stats>>,
    /// `Some` while `stats` comes from old saved files and the first load of the index still
    /// runs. The fetch thread then reads saved files only. The list holds the champions that
    /// it looked for, with or without a file, in order. `store_stats` asks for them again.
    pub early: Option<Vec<i64>>,
    pub details: HashMap<i64, Arc<ChampStats>>,
    /// Details from the stats index before the last refresh. The UI shows them
    /// until the new details of that champion arrive.
    pub old_details: HashMap<i64, Arc<ChampStats>>,
    /// `WindowMode` of League (`game.cfg`): 0 Fullscreen, 1 Windowed, 2 Borderless.
    pub window_mode: Option<i32>,
    /// The setting "Check for new versions". The window sets it. The data thread
    /// sends the update request only while it is on.
    pub update_check: bool,
    /// The update: the tag of a newer release (for example "v0.2.0"), and what the one-click
    /// update does now. The data thread writes it, the window shows `view()`. A failure goes
    /// away after a while (`UpdateError::show_for`), so the button comes back.
    pub update: update::Update,
    /// The new exe runs. The window saves its settings and ends this process.
    pub update_quit: bool,
    /// Champions whose stats did not load: the time of the last try, and why.
    /// `no_stats` turns it into the text of the window. A stats refresh clears it.
    pub failed: HashMap<i64, (Instant, NoStats)>,
    /// Why the last data load failed. The window writes it in its language.
    pub error: Option<LoadError>,
    pub icons: HashMap<String, egui::load::Bytes>,
    pub live: Live,
    pub offer: Option<Offer>,
    /// Pick screens that closed in this game. Only the OCR thread writes it, together with
    /// `picks_gen`. Read it with `picks_done_now()`.
    pub picks_done: usize,
    /// The value of `game_gen` when the OCR thread wrote `picks_done`.
    pub picks_gen: u64,
    /// Grows by one each time a game ends (`end_game`). It is the reset signal for the OCR
    /// thread: the thread throws away its pick state when the number changes, and it stores
    /// no result that it read under an older number.
    pub game_gen: u64,
    /// The item sets in the League folder: asked, written, failed, or cleared.
    pub shop_sets: ShopSets,
    /// A note for the Settings page and the overlay (a key, so it follows the language).
    pub ocr_note: Option<Key>,
    pub scan_always: bool,
    /// Hotkeys as Win32 virtual keys. The key thread reads them on each pass,
    /// so a change on the Settings page needs no restart.
    pub keys: Keys,
    /// The Settings page waits for a new hotkey. The key thread then ignores
    /// the hotkeys.
    pub rebinding: bool,
    /// Hotkey presses not yet handled by the UI.
    pub overlay_presses: u32,
    pub lock_presses: u32,
    pub scan_presses: u32,
    pub last_action: Option<String>,
    /// The raw error behind `last_action`, for example "http status: 404". The
    /// toast shows it only on hover.
    pub last_detail: Option<String>,
    /// When `last_action` changed. The UI shows it as a short toast.
    pub action_at: Option<Instant>,
    /// Messages that wait for their turn, oldest first, each with its raw error.
    /// `say` and `next_toast` keep them.
    pub later: VecDeque<(String, Option<String>)>,
    /// The setting for any suggestion is on (the item tips, the summary, or the fit mark).
    /// The window sets it. The poll thread reads the player list only while it is on.
    pub suggest_on: bool,
    /// The ten players of the game, from the last read of the player list. Hexsight keeps no
    /// name. It lives for the game and is never written or sent.
    pub roster: Option<Roster>,
    /// The suggestions for the window. The poll thread stores it only when it changes.
    pub advice: Option<Arc<Advice>>,
    /// The enemy champions of this game whose stats were asked for (`enemy_prefetch`), so each
    /// goes to the fetch thread once. Their data gives the damage split of the summary.
    pub prefetched: HashSet<i64>,
    /// Your deaths and who killed you in this game, from the rosters (the death recap).
    pub recap: suggest::recap::Tracker,
    /// Language tag of the OCR engine, for example "en-US". `None` until it starts.
    pub ocr_language: Option<String>,
    /// The League game window exists. `None` outside a game.
    pub game_window: Option<bool>,
    /// Where the own champion came from, the last time it was known.
    pub champ_source: Option<ChampSource>,
    /// The last scan of the card reader. One image at most: a new scan
    /// replaces it, and `SCAN_KEEP` after a game it goes away.
    pub scan: Option<Arc<ScanRecord>>,
    /// Screen rect of the main window (left, top, right, bottom, in pixels)
    /// while it shows in a game. A scan that covers it is not kept as the
    /// saved scan, because it would show Hexsight and not the game.
    pub window_rect: Option<[i32; 4]>,
    /// Screen rect of the overlay (left, top, right, bottom, in pixels) while it
    /// shows in recordings. The card reader drops the text lines inside it.
    pub overlay_rect: Option<[i32; 4]>,
    /// The cards that each pick screen offered in this game: screen number and
    /// augment ids. Hexsight cannot know which card the player took.
    pub offered: Vec<(usize, Vec<i64>)>,
    /// The saved games of the player, newest first. The history thread
    /// replaces the list when it adds a game.
    pub history: Arc<Vec<Game>>,
    /// Grows by one each time the history thread replaces `history`. The page keys its cached
    /// numbers by this value, not by the `Arc` address.
    pub history_gen: u64,
    /// `history.json` exists, or the first import ran. A sync that finds no new
    /// game then does not write the file again.
    pub history_ready: bool,
    /// `history.json` is there, but it could not be read. `history` then holds only the games of
    /// this run, and nothing writes the file until a read works (`reread_history`).
    pub history_unread: bool,
    /// The history thread reads the match list now (or waits to try again).
    /// My games shows `Key::GamesImporting` while this is true and the list is empty.
    pub importing: bool,
    /// The League install folder is known (the client runs, or a known place has it).
    pub league_found: bool,
    /// The Windows OCR engine can start: `None` while Hexsight looks for it.
    pub ocr_probe: Option<bool>,
    /// How the last scan of the game window looked: fine, black, or frozen.
    pub capture: CaptureHealth,
}

impl Shared {
    /// Show a short message (a toast). While the last message has shown for
    /// less than `TOAST_MIN`, the new one waits behind it, so a result is never
    /// hidden at once by the next one (a trade, then the item set of the new champion).
    pub fn say(&mut self, msg: String) {
        self.say_with_detail(msg, None);
    }

    /// Like `say`, with the raw error that the toast shows on hover.
    pub fn say_with_detail(&mut self, msg: String, detail: Option<String>) {
        if self.action_at.is_some_and(|t| t.elapsed() < TOAST_MIN) {
            self.later.push_back((msg, detail));
            // A long line of messages shows old news. The oldest ones go.
            while self.later.len() > TOAST_QUEUE {
                self.later.pop_front();
            }
        } else {
            self.last_action = Some(msg);
            self.last_detail = detail;
            self.action_at = Some(Instant::now());
        }
    }

    /// Put the next waiting message in place, when the shown one had `TOAST_MIN`.
    /// The window calls it for each frame. Returns true when the toast changed.
    pub fn next_toast(&mut self) -> bool {
        if self.later.is_empty() || self.action_at.is_some_and(|t| t.elapsed() < TOAST_MIN) {
            return false;
        }
        let (msg, detail) = self.later.pop_front().unzip();
        self.last_action = msg;
        self.last_detail = detail.flatten();
        self.action_at = Some(Instant::now());
        true
    }

    /// Remember the cards of a pick screen. The pairs hint on the later screens
    /// uses them. A new scan of the same screen replaces the old entry.
    pub fn note_offered(&mut self, screen: usize, ids: &[i64]) {
        match self.offered.iter_mut().find(|o| o.0 == screen) {
            Some(o) if o.1 == ids => {}
            Some(o) => o.1 = ids.to_vec(),
            None => self.offered.push((screen, ids.to_vec())),
        }
    }

    /// Why the window has no stats for `id` now: the source has none
    /// (`Missing`), or the last try failed (`Transient`: the window says that
    /// Hexsight tries again). It stays `Transient` during the next try, so the
    /// text does not go back to "Loading" once a minute. `None` while there are
    /// details (fresh or old), and while the first try runs.
    pub fn no_stats(&self, id: i64) -> Option<NoStats> {
        if self.details.contains_key(&id) || self.old_details.contains_key(&id) {
            return None;
        }
        self.failed.get(&id).map(|&(_, why)| why)
    }

    /// Should the fetch thread load the stats of `id` now? Not while there is no
    /// stats index or the details are there, not for a missing champion, and not
    /// before `STATS_RETRY` after a failed try. Id 0 is "no champion yet" in champ
    /// select: it has no file.
    fn wants_fetch(&self, id: i64) -> bool {
        id > 0
            && self.stats.is_some()
            && !self.details.contains_key(&id)
            && !self.early.as_ref().is_some_and(|e| e.contains(&id))
            && match self.failed.get(&id) {
                None => true,
                Some(&(_, NoStats::Missing)) => false,
                Some(&(at, NoStats::Transient)) => at.elapsed() >= STATS_RETRY,
            }
    }

    /// The next champion for the fetch thread. The own champion goes first, in
    /// every phase, until its details load. The others come from `queue` in order.
    /// Ids that need no fetch leave the queue. Without a stats index nothing
    /// leaves it: the requests wait for the index.
    fn next_fetch(&self, queue: &mut VecDeque<i64>) -> Option<i64> {
        self.stats.as_ref()?;
        if let Some(c) = self.my_champion.filter(|&c| self.wants_fetch(c)) {
            queue.retain(|&q| q != c);
            return Some(c);
        }
        while let Some(id) = queue.pop_front() {
            if self.wants_fetch(id) {
                return Some(id);
            }
        }
        None
    }

    /// Keep the result of one fetch. `from` is the stats index of the download.
    /// When the index changed during the download, nothing is kept and the answer
    /// is false: the caller asks again with the new index. A load that worked can
    /// mean that the network is back, so the own champion does not wait for its pause.
    fn store_fetch(
        &mut self,
        from: &Arc<Stats>,
        id: i64,
        got: Result<ChampStats, NoStats>,
    ) -> bool {
        if !self.stats.as_ref().is_some_and(|x| Arc::ptr_eq(x, from)) {
            return false;
        }
        match got {
            Ok(cs) => {
                self.details.insert(id, Arc::new(cs));
                if self.old_details.remove(&id).is_some() {
                    self.shop_sets = self.shop_sets.outdated(id);
                }
                self.failed.remove(&id);
                if let Some(c) = self.my_champion {
                    self.end_pause(c);
                }
            }
            Err(why) => {
                self.failed.insert(id, (Instant::now(), why));
            }
        }
        true
    }

    /// The own champion is known, and the window has no stats of it yet, also no old ones. The
    /// icons then step back for the stats (see `Icons::page_load`).
    fn own_stats_wait(&self) -> bool {
        self.my_champion.is_some_and(|c| {
            c > 0 && !self.details.contains_key(&c) && !self.old_details.contains_key(&c)
        })
    }

    /// Let a champion that did not load try again now. A missing one stays missing.
    fn end_pause(&mut self, id: i64) {
        if matches!(self.failed.get(&id), Some((_, NoStats::Transient))) {
            self.failed.remove(&id);
        }
    }

    /// Show the stats index of old saved files until the first load of the index ends.
    fn store_early_stats(&mut self, new: Stats, want: &Sender<i64>) {
        self.stats = Some(Arc::new(new));
        self.early = Some(Vec::new());
        if let Some(c) = self.my_champion {
            let _ = want.send(c);
        }
    }

    /// Keep what the saved file of one champion gave while the index is `early`. `None` leaves
    /// no mark in `failed`: the champion waits for the index. The answer is false when the
    /// index changed meanwhile, as in `store_fetch`.
    fn store_early_fetch(&mut self, from: &Arc<Stats>, id: i64, got: Option<ChampStats>) -> bool {
        if !self.stats.as_ref().is_some_and(|x| Arc::ptr_eq(x, from)) {
            return false;
        }
        if let Some(early) = &mut self.early {
            early.push(id);
        }
        if let Some(cs) = got {
            self.details.insert(id, Arc::new(cs));
        }
        true
    }

    /// Keep a stats index that loaded. The own champion is asked for first, then the
    /// champions that the fetch thread looked for with the `early` index.
    fn store_stats(&mut self, new: Arc<Stats>, want: &Sender<i64>) {
        // The details of the same version stay right. Of another version, keep the old
        // details. The UI shows them until the new ones arrive, so the overlay never
        // flashes "Loading".
        if !self.stats.as_ref().is_some_and(|x| x.same_version(&new)) {
            let old = std::mem::take(&mut self.details);
            self.old_details.extend(old);
        }
        self.stats = Some(new);
        self.failed.clear();
        self.error = None;
        let early = self.early.take().unwrap_or_default();
        for c in self.my_champion.into_iter().chain(early) {
            let _ = want.send(c);
        }
    }

    /// Keep new advice. Returns true when it differs from the old one, so the window draws again
    /// only for a change. `None` clears it.
    pub fn store_advice(&mut self, new: Option<Advice>) -> bool {
        if self.advice.as_deref() == new.as_ref() {
            return false;
        }
        self.advice = new.map(Arc::new);
        true
    }

    /// Pick screens that closed in this game. A count that the OCR thread wrote in an
    /// older game is no count of this one, so it reads as 0 until the thread has reset.
    pub fn picks_done_now(&self) -> usize {
        if self.picks_gen == self.game_gen {
            self.picks_done
        } else {
            0
        }
    }

    /// The OCR thread calls this at the top of each pass with the game number that its pick
    /// state belongs to. When a game has ended since, the shared part resets and the answer is
    /// true: the thread must reset its own state too. The thread stores no scan when
    /// `scan_is_stale` says so.
    fn sync_picks(&mut self, seen_gen: &mut u64) -> bool {
        if self.game_gen == *seen_gen {
            return false;
        }
        *seen_gen = self.game_gen;
        self.offer = None;
        self.picks_done = 0;
        self.picks_gen = *seen_gen;
        true
    }

    /// Did a game end after a scan started under `seen_gen`? Then its cards are old.
    fn scan_is_stale(&self, seen_gen: u64) -> bool {
        self.game_gen != seen_gen
    }

    fn end_game(&mut self) {
        self.roster = None;
        self.advice = None;
        self.prefetched.clear();
        self.recap = suggest::recap::Tracker::default();
        // The OCR thread owns the pick state. It resets when it sees the new number, and it
        // drops a result that it read before. The offer goes at once, so no card shows late.
        self.offer = None;
        self.game_gen += 1;
        self.offered.clear();
        self.live = Live::default();
        self.capture = CaptureHealth::Fine;
        // A note about a pick of this game ends with it.
        if self.ocr_note == Some(Key::OcrGaveUp) {
            self.ocr_note = None;
        }
    }
}

pub enum Cmd {
    BenchSwap(i64),
    /// A call on the champion trade with this id (`trades[].id` of the session).
    Trade(i64, TradeCall),
    Reload,
    /// Write the item sets of this champion (one for each build) into the League
    /// folder.
    WriteItemSet(i64, Arc<ChampStats>),
    /// Delete the item sets of Hexsight from the League folder (the setting is off).
    ClearItemSets,
    /// Set League to Borderless through the client. Only the button "Fix" sends it.
    FixBorderless,
    /// The button "Update now": download the new version, check it, replace the exe, restart.
    UpdateNow,
}

enum DataCmd {
    Locale(String),
    Reload,
    /// Run the one-click update (the poll thread has set the state already).
    Update,
}

/// Work for the history thread.
pub enum HistoryJob {
    /// Read the newest 20 games and add the Mayhem games that `history.json`
    /// lacks. It runs at each client start, so the games that you play while
    /// Hexsight is closed are not lost.
    Sync,
    /// Read one finished game (its id) from the match history.
    Game(i64),
}

pub struct Handles {
    pub shared: Arc<Mutex<Shared>>,
    pub cmd: Sender<Cmd>,
    pub icons: Arc<Icons>,
    pub want: Sender<i64>,
}

/// The two hotkeys, as Win32 virtual keys.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Keys {
    pub overlay: i32,
    pub scan: i32,
}

pub fn start(ctx: egui::Context, keys: Keys, scan_always: bool, last_locale: String) -> Handles {
    let shared = Arc::new(Mutex::new(Shared {
        scan_always,
        keys,
        history_unread: true,
        ..Default::default()
    }));
    // A file that another program holds now is read again by the history thread.
    let _ = reread_history(&history::path(), &shared);
    let (cmd_tx, cmd_rx) = channel();
    let (hist_tx, hist_rx) = channel();
    let icons = Arc::new(Icons::default());
    let (want_tx, want_rx) = channel();
    let (data_tx, data_rx) = channel();
    // Each thread has a name. A line of crash.log says which thread failed.
    let spawn = |name: &str, f: Box<dyn FnOnce() + Send>| {
        let _ = std::thread::Builder::new().name(name.to_string()).spawn(f);
    };
    let (s, c, w, d) = (shared.clone(), ctx.clone(), want_tx.clone(), data_tx);
    spawn(
        "poll",
        Box::new(move || poll_loop(s, c, cmd_rx, w, d, hist_tx)),
    );
    let (s, c, w, i) = (shared.clone(), ctx.clone(), want_tx.clone(), icons.clone());
    spawn(
        "data",
        Box::new(move || data_loop(s, c, data_rx, w, i, last_locale)),
    );
    let (s, c, i) = (shared.clone(), ctx.clone(), icons.clone());
    spawn("fetch", Box::new(move || fetch_loop(s, c, want_rx, i)));
    let web = cache::web_agent_for(icons::WORKERS);
    for _ in 0..icons::WORKERS {
        let (s, c, i, web) = (shared.clone(), ctx.clone(), icons.clone(), web.clone());
        spawn("icon", Box::new(move || icons::icon_loop(s, c, i, web)));
    }
    let (s, c) = (shared.clone(), ctx.clone());
    spawn("ocr", Box::new(move || ocr_loop(s, c)));
    let (s, c) = (shared.clone(), ctx.clone());
    spawn("key", Box::new(move || key_loop(s, c)));
    let (s, c) = (shared.clone(), ctx.clone());
    spawn(
        "history",
        Box::new(move || history_loop(s, c, hist_rx, &history::path())),
    );
    // One short look at the OCR engine, for the first-run checklist. The thread ends at once.
    let (s, c) = (shared.clone(), ctx);
    spawn(
        "ocr-probe",
        Box::new(move || {
            unsafe {
                let _ = windows::Win32::System::WinRT::RoInitialize(
                    windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
                );
            }
            let found = Ocr::new().is_some();
            s.lock().unwrap().ocr_probe = Some(found);
            c.request_repaint();
        }),
    );
    Handles {
        shared,
        cmd: cmd_tx,
        icons,
        want: want_tx,
    }
}

/// The stats index loads again after this time.
const STATS_EVERY: Duration = Duration::from_secs(3 * 3600);

/// The augment icon URLs that are not in `warmed` yet. They go into it.
fn new_icons(sd: &StaticData, warmed: &mut HashSet<String>) -> Vec<String> {
    sd.augments
        .values()
        .map(|a| a.icon.clone())
        .filter(|u| !u.is_empty() && warmed.insert(u.clone()))
        .collect()
}

/// The forced refresh of the data thread. The refresh button starts it. While it is on, the
/// static data and the stats index download again, also when the cached file is young. It ends
/// when both loads worked. A load that fails keeps it on, and the retry every 60 seconds is
/// forced too. Only the data thread holds this value, so the fetch and icon threads always use
/// the normal cache rules. A stale file counts as a load that worked: the cache gives it back
/// when the download fails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Refresh {
    on: bool,
    static_ok: bool,
    stats_ok: bool,
}

impl Refresh {
    /// The refresh button: both loads are due again.
    fn start() -> Refresh {
        Refresh {
            on: true,
            static_ok: false,
            stats_ok: false,
        }
    }

    /// Whether the cache calls of the data thread must download again.
    fn force(self) -> bool {
        self.on
    }

    /// Another client language: the static data is due again, with a fresh download.
    fn locale_changed(self) -> Refresh {
        Refresh {
            static_ok: false,
            ..self
        }
    }

    /// The static data loaded.
    fn static_loaded(self) -> Refresh {
        Refresh {
            static_ok: true,
            ..self
        }
        .settled()
    }

    /// The stats index loaded.
    fn stats_loaded(self) -> Refresh {
        Refresh {
            stats_ok: true,
            ..self
        }
        .settled()
    }

    /// Off once both loads worked. Without a refresh, a load records nothing.
    fn settled(self) -> Refresh {
        if !self.on || (self.static_ok && self.stats_ok) {
            Refresh::default()
        } else {
            self
        }
    }
}

/// Delete the cache files of dead stats versions on a thread of its own that ends at once.
/// The first run after an update can delete more than 1,500 files. The background mode of
/// Windows gives the thread the lowest CPU and disk priority, so no other thread waits for it.
fn delete_old_stats(stats: Arc<Stats>, before: SystemTime) {
    let _ = std::thread::Builder::new()
        .name("cache-cleanup".into())
        .spawn(move || {
            use windows_sys::Win32::System::Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
            };
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
            stats.delete_old_versions(&cache::dir(), before);
        });
}

/// Static data (client language) and the stats index. Runs apart from the
/// poll thread, so slow downloads never freeze champ select. The saved files show
/// first, whatever their age, and the downloads run behind them. After the static
/// data loads, it hands all augment icon URLs to `warm` once, so the first
/// pick screen shows icons and not grey squares.
fn data_loop(
    shared: Arc<Mutex<Shared>>,
    ctx: egui::Context,
    rx: Receiver<DataCmd>,
    want: Sender<i64>,
    icons: Arc<Icons>,
    first_locale: String,
) {
    let web = cache::web_agent();
    cache::cleanup(Duration::from_secs(45 * 24 * 3600));
    let mut want_loc = if first_locale.is_empty() {
        "en_US".to_string()
    } else {
        first_locale
    };
    let mut loaded_loc: Option<String> = None;
    let mut static_retry = Instant::now();
    let mut next_stats = Instant::now();
    // The next update request. One per day, sooner after a failure, and none while the setting is off.
    let mut next_update = Instant::now();
    let mut update_failures = 0;
    let mut refresh = Refresh::default();
    let mut first = true;
    let mut warmed: HashSet<String> = HashSet::new();
    // The saved files show before any download. Young data is as good as a load. Old data
    // stays until the load below replaces it.
    if let Some((sd, young)) = data::saved_static(&want_loc) {
        if young {
            icons.warm(new_icons(&sd, &mut warmed));
            loaded_loc = Some(want_loc.clone());
        }
        shared.lock().unwrap().static_data = Some(Arc::new(sd));
        ctx.request_repaint();
    }
    if let Some((st, young)) = Stats::saved() {
        let mut s = shared.lock().unwrap();
        if young {
            s.store_stats(Arc::new(st), &want);
            next_stats = Instant::now() + STATS_EVERY;
        } else {
            s.store_early_stats(st, &want);
        }
        drop(s);
        ctx.request_repaint();
    }
    loop {
        // Wake on a command, else check every 5 seconds.
        let wait = if first {
            Duration::ZERO
        } else {
            Duration::from_secs(5)
        };
        first = false;
        match rx.recv_timeout(wait) {
            Ok(DataCmd::Locale(l)) => {
                if l != want_loc {
                    want_loc = l;
                    refresh = refresh.locale_changed();
                    static_retry = Instant::now();
                }
            }
            Ok(DataCmd::Reload) => {
                refresh = Refresh::start();
                loaded_loc = None;
                static_retry = Instant::now();
                next_stats = Instant::now();
            }
            Ok(DataCmd::Update) => run_update(&shared, &ctx),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if expire_failed_update(&mut shared.lock().unwrap(), Instant::now()) {
            ctx.request_repaint();
        }
        let now = Instant::now();
        if loaded_loc.as_deref() != Some(want_loc.as_str()) && now >= static_retry {
            match data::load_static(&web, &want_loc, refresh.force()) {
                Ok(sd) => {
                    icons.warm(new_icons(&sd, &mut warmed));
                    // The same data stays in place: the card reader keeps its last reading.
                    let shown = shared.lock().unwrap().static_data.clone();
                    if shown.as_deref() != Some(&sd) {
                        shared.lock().unwrap().static_data = Some(Arc::new(sd));
                    }
                    loaded_loc = Some(want_loc.clone());
                    refresh = refresh.static_loaded();
                }
                Err(e) => {
                    shared.lock().unwrap().error = Some(e);
                    static_retry = now + Duration::from_secs(60);
                }
            }
            ctx.request_repaint();
        }
        if now >= next_stats {
            let before = SystemTime::now();
            // The tiers go before the augment icons of the warm-up.
            let own = shared.lock().unwrap().own_stats_wait();
            let mut page = icons.page_load(own);
            match Stats::load(&web, refresh.force()) {
                Ok(st) => {
                    let st = Arc::new(st);
                    delete_old_stats(st.clone(), before);
                    shared.lock().unwrap().store_stats(st, &want);
                    next_stats = now + STATS_EVERY;
                    refresh = refresh.stats_loaded();
                    if shared.lock().unwrap().own_stats_wait() {
                        page.hand_over();
                    }
                }
                Err(e) => {
                    shared.lock().unwrap().error = Some(e);
                    next_stats = now + Duration::from_secs(60);
                }
            }
            ctx.request_repaint();
        }
        if now >= next_update && shared.lock().unwrap().update_check {
            // A plain GET of the public release data. Nothing else leaves the PC. The cache file also keeps a restart from asking again within the day.
            let release = cache::get_answer(
                &web,
                &update::api_url(update::REPO),
                update::check_cache_age(),
                update::is_release,
            );
            // A failed request is no answer: it must not clear a known update.
            let answer = update::check_answer(release.as_ref(), &update::current_version());
            next_update = Instant::now() + update::next_check(&answer, &mut update_failures);
            let writable =
                !matches!(answer, update::CheckAnswer::Newer(_)) || exe_folder_writable();
            store_found_update(&shared, answer, writable);
            ctx.request_repaint();
        }
    }
}

// ---------------------------------------------------------------------------
// The one-click update. The window sends `Cmd::UpdateNow`. The data thread downloads the
// exe, so no thread starts for it. See `update.rs` for the pure parts.

/// True when the update cannot start now, from the state of the shared data.
fn update_block(s: &Shared) -> bool {
    !update::update_allowed(s.phase, s.game_window, s.live.level)
}

/// Keep the result of the daily check. A newer version in a folder that Hexsight cannot
/// write to gets the "use the download page" state, because no click could work.
fn store_found_update(shared: &Mutex<Shared>, answer: update::CheckAnswer, writable: bool) {
    let mut s = shared.lock().unwrap();
    #[cfg(feature = "e2e")]
    if let update::CheckAnswer::Newer(tag) = &answer {
        crate::e2e::log(&format!("update found tag={tag} writable={writable}"));
    }
    s.update = std::mem::take(&mut s.update).checked(answer, writable, Instant::now());
}

/// Let an old failure go, so the button comes back. True when the state changed.
fn expire_failed_update(s: &mut Shared, now: Instant) -> bool {
    // The data thread asks at each wake-up: only a failure can expire, so copy nothing else.
    if !matches!(s.update, update::Update::Failed { .. }) {
        return false;
    }
    let before = s.update.view();
    s.update = std::mem::take(&mut s.update).expired(now);
    s.update.view() != before
}

/// True when Hexsight can write next to its own exe.
fn exe_folder_writable() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(update::folder_writable))
        .unwrap_or(false)
}

/// The click on "Update now", on the poll thread. It starts nothing in a champ select or a
/// game, while an update runs, with the setting off, or with no newer version.
fn start_update(shared: &Mutex<Shared>, data: &Sender<DataCmd>, ctx: &egui::Context) {
    start_update_with(shared, data, ctx, update::live_port_open);
}

/// `start_update` with the look at port 2999 as a function, so a test needs no real port.
fn start_update_with(
    shared: &Mutex<Shared>,
    data: &Sender<DataCmd>,
    ctx: &egui::Context,
    port_open: impl FnOnce() -> bool,
) {
    {
        let s = shared.lock().unwrap();
        if s.update.busy() || !s.update_check || s.update.tag().is_none() || update_block(&s) {
            return;
        }
    }
    // A game opens port 2999 before the client says so. The look takes 200 ms at most and
    // the lock is free meanwhile. No download starts, and the window says why.
    if port_open() {
        set_update_state(
            shared,
            ctx,
            update::UpdateState::Failed(update::UpdateError::Busy),
        );
        return;
    }
    set_update_state(
        shared,
        ctx,
        update::UpdateState::Downloading { done: 0, total: 0 },
    );
    let _ = data.send(DataCmd::Update);
}

/// The checks before the swap: the setting is on, and no game or champ select runs (also
/// not on port 2999, which a game opens before the client says so).
fn update_guard(shared: &Mutex<Shared>) -> Result<(), update::UpdateError> {
    {
        let s = shared.lock().unwrap();
        if !s.update_check {
            return Err(update::UpdateError::Disabled);
        }
        if update_block(&s) {
            return Err(update::UpdateError::Busy);
        }
    }
    if update::live_port_open() {
        return Err(update::UpdateError::Busy);
    }
    Ok(())
}

fn set_update_state(shared: &Mutex<Shared>, ctx: &egui::Context, state: update::UpdateState) {
    #[cfg(feature = "e2e")]
    crate::e2e::state(&state);
    {
        let mut s = shared.lock().unwrap();
        s.update = std::mem::take(&mut s.update).with_state(state, Instant::now());
    }
    ctx.request_repaint();
}

/// An agent for the update. A download takes longer than the 20 seconds of the other
/// agents: 10 minutes in all, so a slow line can finish, while a read that waits 30 seconds
/// for data is the real stall guard. It follows no redirect itself: `get_checked` looks at
/// each address first.
fn update_agent() -> ureq::Agent {
    crate::net::agent(
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(600)))
            .timeout_per_read(Some(Duration::from_secs(30)))
            .max_redirects(0)
            .user_agent(cache::user_agent())
            .build(),
    )
}

/// GET with the redirects checked by hand. The first address has to pass
/// `download_url_ok`, each further one `redirect_ok`, and the chain has at most
/// `MAX_HOPS` redirects. Only a 200 answer counts.
fn get_checked(
    agent: &ureq::Agent,
    first: &str,
) -> Result<ureq::http::Response<ureq::Body>, update::UpdateError> {
    use update::UpdateError::Net;
    let mut url = first.to_string();
    for hop in 0..=update::MAX_HOPS {
        let allowed = if hop == 0 {
            update::download_url_ok(&url, update::REPO)
        } else {
            update::redirect_ok(&url)
        };
        if !allowed {
            return Err(Net);
        }
        let resp = agent.get(&url).call().map_err(|_| Net)?;
        match resp.status().as_u16() {
            200 => return Ok(resp),
            301 | 302 | 303 | 307 | 308 => {
                let location = resp
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .ok_or(Net)?;
                url = update::resolve_location(&url, location).ok_or(Net)?;
            }
            _ => return Err(Net),
        }
    }
    Err(Net)
}

/// The answer of the releases API, fresh (not from the cache of the daily check).
fn fetch_release(agent: &ureq::Agent) -> Result<serde_json::Value, update::UpdateError> {
    let mut resp = agent
        .get(&update::api_url(update::REPO))
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|_| update::UpdateError::Net)?;
    if resp.status().as_u16() != 200 {
        return Err(update::UpdateError::Net);
    }
    resp.body_mut()
        .with_config()
        .limit(2_000_000)
        .read_json()
        .map_err(|_| update::UpdateError::Net)
}

/// Download the exe into `dest` and give back its hash. The state shows the progress,
/// at most four times a second.
fn download_exe(
    agent: &ureq::Agent,
    asset: &update::Asset,
    dest: &Path,
    shared: &Mutex<Shared>,
    ctx: &egui::Context,
) -> Result<[u8; 32], update::UpdateError> {
    let mut resp = get_checked(agent, &asset.url)?;
    if resp
        .body()
        .content_length()
        .is_some_and(|n| n > update::MAX_EXE_BYTES)
    {
        return Err(update::UpdateError::TooBig);
    }
    let file = std::fs::File::create(dest).map_err(|_| update::UpdateError::Disk)?;
    let sink = &file;
    let reader = resp
        .body_mut()
        .with_config()
        .limit(update::MAX_EXE_BYTES + 1)
        .reader();
    let mut last = Instant::now();
    let (bytes, hash) = update::copy_hashed(reader, sink, update::MAX_EXE_BYTES, |done| {
        if last.elapsed() >= Duration::from_millis(250) {
            last = Instant::now();
            set_update_state(
                shared,
                ctx,
                update::UpdateState::Downloading {
                    done,
                    total: asset.size,
                },
            );
        }
    })?;
    // The release says how big the file is. A short file is a cut connection.
    update::check_size(bytes, asset.size)?;
    // The bytes must be on the disk before the rename: a power loss after the swap must not
    // leave a cut file under the name of the exe.
    file.sync_all().map_err(|_| update::UpdateError::Disk)?;
    Ok(hash)
}

/// The steps of the update. On `Ok` the new exe runs, and `update_quit` tells the window
/// to end this process. On `Err` the old exe is in place and the download is gone, except for
/// `RollbackFailed`, which names the path of the old exe.
fn try_update(shared: &Mutex<Shared>, ctx: &egui::Context) -> Result<(), update::UpdateError> {
    use update::UpdateError as E;
    update_guard(shared)?;
    let exe = std::env::current_exe().map_err(|_| E::Swap)?;
    if !exe.parent().is_some_and(update::folder_writable) {
        return Err(E::NotWritable);
    }
    let new = update::new_path(&exe);
    let _ = std::fs::remove_file(&new);
    let agent = update_agent();
    let release = fetch_release(&agent)?;
    // The release can change between the daily check and the click.
    let tag = update::newer_tag(&release, &update::current_version()).ok_or(E::UpToDate)?;
    let asset = update::pick_asset(&release, &tag, update::REPO).ok_or(E::Asset)?;
    // The hash file first: it is tiny, and a bad one saves the download.
    let mut sha = get_checked(&agent, &asset.sha_url)?;
    let sha = sha
        .body_mut()
        .with_config()
        .limit(update::MAX_SHA_BYTES)
        .read_to_string()
        .map_err(|_| E::Net)?;
    let want = update::parse_sha256(&sha, &asset.name).ok_or(E::Hash)?;
    let got = match download_exe(&agent, &asset, &new, shared, ctx) {
        Ok(hash) => hash,
        Err(e) => {
            let _ = std::fs::remove_file(&new);
            return Err(e);
        }
    };
    let finish = || {
        set_update_state(shared, ctx, update::UpdateState::Verifying);
        if got != want {
            return Err(E::Hash);
        }
        if !update::looks_like_exe(&new) {
            return Err(E::NotExe);
        }
        // A game may have started during the download.
        update_guard(shared)?;
        set_update_state(shared, ctx, update::UpdateState::Installing);
        // The new copy has to prove that it runs before this one ends. Else the old exe
        // comes back.
        let ready = crate::win::ReadyEvent::create();
        update::install_and_restart(
            &exe,
            &new,
            |p| update::spawn_new(p, std::process::id()),
            |child| watch_new_copy(child, ready.as_ref()),
        )
    };
    let done = finish();
    if done.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    done?;
    shared.lock().unwrap().update_quit = true;
    ctx.request_repaint();
    Ok(())
}

/// The update, on the data thread. A failure shows in the window with the link to the
/// download page. The setting off is no failure: nothing was sent, and the state resets.
fn run_update(shared: &Mutex<Shared>, ctx: &egui::Context) {
    let state = match try_update(shared, ctx) {
        Ok(()) => update::UpdateState::Installing,
        Err(update::UpdateError::Disabled) => update::UpdateState::Idle,
        Err(update::UpdateError::UpToDate) => {
            // No newer release exists any more: the note goes away.
            {
                let mut s = shared.lock().unwrap();
                s.update = update::Update::Current;
            }
            #[cfg(feature = "e2e")]
            crate::e2e::state(&update::UpdateState::Idle);
            ctx.request_repaint();
            return;
        }
        Err(e) => update::UpdateState::Failed(e),
    };
    let done = state == update::UpdateState::Installing;
    set_update_state(shared, ctx, state);
    if done {
        // The window saves its settings and closes. If it cannot (no frame runs, for
        // example), this process ends here, so the new copy gets the mutex.
        std::thread::sleep(QUIT_GRACE);
        #[cfg(feature = "e2e")]
        crate::e2e::log("exit (data thread, after the update)");
        std::process::exit(0);
    }
}

/// How long the window has to end the process after an update, before the data thread does.
const QUIT_GRACE: Duration = Duration::from_secs(5);

/// Watch the new copy after its start: it has to say that it is up (the ready event), and it
/// must not end. The old copy keeps running while it watches.
fn watch_new_copy(mut child: std::process::Child, ready: Option<&crate::win::ReadyEvent>) -> bool {
    use update::StartProbe;
    update::wait_for_start(
        || match child.try_wait() {
            Ok(None) if ready.is_some_and(|r| r.is_set()) => {
                #[cfg(feature = "e2e")]
                crate::e2e::log("ready event seen by the old copy");
                StartProbe::Up
            }
            Ok(None) => StartProbe::Silent,
            Ok(Some(_)) | Err(_) => StartProbe::Dead,
        },
        std::thread::sleep,
        Duration::from_millis(100),
        Duration::from_secs(1),
        Duration::from_secs(10),
    )
}

fn poll_loop(
    shared: Arc<Mutex<Shared>>,
    ctx: egui::Context,
    cmds: Receiver<Cmd>,
    want: Sender<i64>,
    data: Sender<DataCmd>,
    hist: Sender<HistoryJob>,
) {
    let mut lcu = Lcu::new();
    let live = LiveClient::new();
    let mut phase = Phase::Offline;
    let mut misses = 0;
    // The last time that the client named its phase.
    let mut answered_at = Instant::now();
    let mut queue: Option<i64> = None;
    let mut queue_read = false;
    let mut locale_sent = false;
    // The own champion of the last champ select. In the game after it, it wins
    // over the answer of the live game, which only has names.
    let mut picked: Option<i64> = None;
    let mut window_mode: Option<i32> = None;
    // The League folder whose game.cfg gave `window_mode`.
    let mut mode_read_in: Option<std::path::PathBuf> = None;
    // The game lifecycle: the id and queue of the game that runs, and whether its champion is
    // known. The history thread reads that game after it ends.
    let mut game = GameState::None;
    // The history sync of this client connection was asked for.
    let mut sync_sent = false;
    // Memory trim: once 20 seconds after start-up, and once after a game ends.
    // More trims would only show a smaller number: the pages come back at the next scan.
    let mut trim_at = Some(Instant::now() + Duration::from_secs(20));
    // The player list for the suggestions: when it was read last, and the gold of the last pass.
    let mut last_roster: Option<Instant> = None;
    let mut last_gold: Option<u32> = None;
    // The last player list said that the player is dead, and the time of the last purchase.
    let mut last_dead = false;
    let mut last_buy: Option<Instant> = None;
    // The last state of the client connection that went to the log.
    let mut last_link = String::new();

    loop {
        let tick = Instant::now();

        // 1. Client phase. One failed request keeps the last phase.
        if !lcu.connected() {
            lcu.refresh_lock();
            locale_sent = false;
        }
        let mut now_phase = if lcu.connected() {
            match lcu::phase(&mut lcu) {
                Some(p) => {
                    misses = 0;
                    answered_at = Instant::now();
                    p
                }
                None => {
                    misses += 1;
                    if client_gone(phase, misses, answered_at.elapsed()) {
                        Phase::Offline
                    } else {
                        phase
                    }
                }
            }
        } else {
            Phase::Offline
        };
        // The game API answers while a game runs, also when Hexsight cannot reach the client
        // (a restart of the client, or a client that does not answer). Ask it then, and in a
        // game whose queue the client did not name yet. While the client is closed, ask only
        // when a program listens on the port of the game API: no game answers without one.
        let game_mode = if (now_phase == Phase::Offline && lcu.game_can_answer())
            || (now_phase == Phase::InGame && queue.is_none())
        {
            live.get("gamestats")
                .map(|g| g["gameMode"].as_str().unwrap_or("").to_string())
        } else {
            None
        };
        if now_phase == Phase::Offline && game_mode.is_some() {
            now_phase = Phase::InGame;
        }
        // The log: one line each time the state of the client connection changes.
        let link = client_link(
            lcu.connected(),
            lcu.port(),
            misses,
            lcu.last_error(),
            game_mode.as_deref(),
        );
        if link != last_link {
            log_client(&link);
            last_link = link;
        }
        if now_phase != phase {
            queue_read = false;
        }
        // The player can change the window mode between games: read it again at each
        // phase change. Read it also as soon as the League folder is known, so the
        // first-run card knows it before the client starts.
        if let Some(dir) = lcu.install_dir()
            && (now_phase != phase || mode_read_in.as_deref() != Some(dir))
        {
            window_mode = read_window_mode(dir);
            mode_read_in = Some(dir.to_path_buf());
        }
        let mut session_id = None;
        let mut session_answered = false;
        let mut queue_asked = None;
        if !queue_read {
            let wants_queue =
                matches!(now_phase, Phase::Lobby | Phase::ChampSelect | Phase::InGame);
            let session = if wants_queue && lcu.connected() {
                lcu::game_session(&mut lcu)
            } else {
                None
            };
            let read = session.and_then(|s| s.queue);
            queue = next_queue(now_phase, read, queue);
            queue = queue_from_mode(now_phase, queue, game_mode.as_deref());
            session_id = session.and_then(|s| s.game_id);
            session_answered = session.is_some();
            queue_asked = Some((wants_queue, read.is_some()));
        }
        // The game lifecycle takes this pass. Its effects run at the publish below.
        let (next_game, game_fx) = game.step(&PollInput {
            phase: now_phase,
            session_id,
            session_answered,
            queue,
        });
        game = next_game;
        if let Some((wants_queue, read_some)) = queue_asked {
            // In game, read again until the game id is known (a few tries at most).
            // Only a real answer ends the reading: a queue kept from before does not.
            queue_read =
                !wants_queue || (read_some && (now_phase != Phase::InGame || game.id_settled()));
        }
        if lcu.connected()
            && !locale_sent
            && let Some(l) = lcu::locale(&mut lcu)
        {
            shared.lock().unwrap().locale = l.clone();
            let _ = data.send(DataCmd::Locale(l));
            locale_sent = true;
            // The language of the interface (Auto) follows the locale: draw the window again.
            ctx.request_repaint();
        }
        let mut cs = if now_phase == Phase::ChampSelect {
            lcu::champ_select(&mut lcu)
        } else {
            None
        };
        // The first step of a Mayhem champ select: the player has no champion yet, and the
        // client offers some. One more request, only while there is none, and only in a
        // Mayhem queue: other queues have no such step, so they get no extra request.
        if let Some(c) = cs.as_mut().filter(|c| wants_choices(c.my_champion, queue)) {
            c.choices = lcu::subset_champions(&mut lcu);
        }
        picked = keep_picked(now_phase, cs.as_ref().map(|c| c.my_champion), picked);

        // 2. In game: level, and the champion until it is known (when no champ
        // select gave it). Also whether the game window exists (the card reader needs it).
        let mut live_champ = None;
        let mut live_state = None;
        let mut game_window = None;
        let mut new_roster = None;
        if now_phase == Phase::InGame {
            let (sd, suggest_on) = {
                let s = shared.lock().unwrap();
                (s.static_data.clone(), s.suggest_on)
            };
            let ask = RosterAsk {
                on: suggest_runs(now_phase, queue, suggest_on),
                since_last: last_roster.map(|t| t.elapsed()),
                gold_before: last_gold,
                fast: roster_fast(last_dead, last_buy.map(|t| t.elapsed())),
            };
            let read = read_live(
                &live,
                sd.as_deref(),
                !game.champ_known() && picked.is_none(),
                &ask,
            );
            (live_champ, live_state, new_roster) = (read.champion, read.state, read.roster);
            if read.asked {
                last_roster = Some(Instant::now());
            }
            if let Some(r) = &new_roster {
                last_dead = r.me().dead;
            }
            let gold = live_state.as_ref().and_then(|l| l.gold);
            if bought(last_gold, gold) {
                last_buy = Some(Instant::now());
            }
            last_gold = gold;
            if live_champ.is_some() {
                game = game.with_champ_known();
            }
            game_window = Some(ocr::game_window_found());
        } else {
            (last_roster, last_gold, last_dead, last_buy) = (None, None, false, None);
        }

        // 3. Publish. Repaint only on change.
        {
            let league_found = lcu.install_dir().is_some();
            let mut s = shared.lock().unwrap();
            let mut changed = s.phase != now_phase
                || s.queue != queue
                || s.window_mode != window_mode
                || s.game_window != game_window
                || s.league_found != league_found;
            s.window_mode = window_mode;
            s.game_window = game_window;
            s.league_found = league_found;
            for fx in game_fx {
                match fx {
                    Effect::EndGame => s.end_game(),
                    // The OCR thread frees its engine within a second, so trim a bit later.
                    Effect::TrimIn(d) => trim_at = Some(Instant::now() + d),
                    // A Mayhem game: the history thread saves it.
                    Effect::SaveGame(id) => {
                        let _ = hist.send(HistoryJob::Game(id));
                    }
                }
            }
            // The champ select of this game decides. The live game names the champion
            // only when Hexsight saw no champ select (it started during the game).
            let mine = picked.or(live_champ);
            let entered_select = now_phase == Phase::ChampSelect && s.phase != Phase::ChampSelect;
            let champion =
                next_champion(now_phase, entered_select, cs.is_some(), mine, s.my_champion);
            if champion != s.my_champion {
                s.my_champion = champion;
                changed = true;
            }
            if mine.is_some() {
                let source = if picked.is_some() {
                    ChampSource::ChampSelect
                } else {
                    ChampSource::LiveClient
                };
                if s.champ_source != Some(source) {
                    s.champ_source = Some(source);
                    changed = true;
                }
            } else if champion.is_none() && s.champ_source.take().is_some() {
                changed = true;
            }
            // The last scan (an image) must not stay in memory for hours after a game.
            if now_phase != Phase::InGame
                && s.scan.as_ref().is_some_and(|r| r.at.elapsed() > SCAN_KEEP)
            {
                s.scan = None;
                changed = true;
            }
            if s.champ_select != cs {
                changed = true;
                for id in cs.iter().flat_map(select_prefetch) {
                    let _ = want.send(id);
                }
            }
            // The first read of a game or a new read of the player list. A pass that reads none keeps the last one.
            // Each new roster feeds the death recap, and asks once for the stats of each enemy
            // champion (their damage split). The own champion still loads first.
            if let Some(r) = new_roster {
                store_roster(&mut s, &want, r);
            }
            match live_state {
                Some(l) => {
                    if l.level != s.live.level {
                        changed = true;
                    }
                    s.live = l;
                }
                // No answer from the game: stop the pick logic until it answers.
                // Outside a game the old level must not stay: it keeps "Update now" grey.
                // An Offline blip in the middle of a game keeps it, so the button stays grey.
                None if !(game.open() && now_phase == Phase::Offline) => {
                    if s.live.level != 0 {
                        changed = true;
                    }
                    s.live = Live::default();
                }
                None => {}
            }
            // Ask for the own champion on each pass, in champ select and in the game.
            // The fetch thread drops a request that needs no download.
            if let Some(c) = s.my_champion {
                let _ = want.send(c);
            }
            s.phase = now_phase;
            s.queue = queue;
            s.champ_select = cs;
            if changed {
                ctx.request_repaint();
            }
        }
        phase = now_phase;

        // 3b. The suggestions. They run in a Mayhem game only, while a setting asks for them, and once the
        // data of the game and of the own champion is there. The work runs outside the lock.
        suggest_pass(&shared, &ctx, now_phase, queue);

        // At each client start: read the newest 20 games and add the Mayhem games that
        // Hexsight missed. The next start of the client asks again.
        if !lcu.connected() {
            sync_sent = false;
        } else if !sync_sent && now_phase != Phase::InGame {
            sync_sent = true;
            shared.lock().unwrap().importing = true;
            let _ = hist.send(HistoryJob::Sync);
        }

        // Test build only: the click of "Update now", once, as soon as an update is stored.
        #[cfg(feature = "e2e")]
        if crate::e2e::click_due(shared.lock().unwrap().update.tag().is_some()) {
            start_update(&shared, &data, &ctx);
        }

        if trim_at.is_some_and(|t| Instant::now() >= t) {
            win::trim_memory();
            trim_at = None;
        }

        // Champ select changes fast. Other phases do not.
        let period = match phase {
            Phase::ChampSelect => Duration::from_millis(700),
            Phase::InGame => Duration::from_millis(1000),
            // A pass without a client and a game is cheap. It must see the start of a game
            // soon: the request that waited on the closed port saw it within the wait.
            Phase::Offline => Duration::from_millis(1000),
            _ => Duration::from_millis(1500),
        };
        // Wait for the rest of the period on the command channel: a command runs at once, and
        // the next pass still starts at the end of the period. No command needs a fresh pass
        // first: the toast shows the result of the call, and the next pass reads the new state.
        wait_cmds(&cmds, tick + period, |cmd| {
            handle_cmd(cmd, &mut lcu, &shared, &data, &ctx, &mut window_mode);
        });
    }
}

/// The game lifecycle that the poll loop tracks. A game starts at the first `InGame` pass and
/// ends at the first phase that is neither `InGame` nor `Offline`, also when `Offline` came in
/// between (the client did not answer for a few seconds at the end). An `Offline` blip in the
/// middle of a game, followed by `InGame` again, is the same game: nothing ends and nothing
/// starts. The state holds what the loop must know about the running game, so no flag of it
/// lives apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum GameState {
    /// No game runs.
    #[default]
    None,
    /// A game runs. The client link may be lost for some passes.
    Playing {
        /// The id of the game, from the gameflow session, once it is known.
        id: Option<i64>,
        /// The queue of the game, once it is known.
        queue: Option<i64>,
        /// The live game named the own champion.
        champ_known: bool,
        /// How many session answers came in this game. The id read gives up after a few.
        id_tries: u32,
    },
}

/// What one pass of the poll loop tells the lifecycle.
#[derive(Clone, Copy, Debug)]
struct PollInput {
    /// The phase of this pass, after the fall back to the game API.
    phase: Phase,
    /// The game id that the session named in this pass (`None` when it was not read or has none).
    session_id: Option<i64>,
    /// The session answered in this pass.
    session_answered: bool,
    /// The queue after the read of this pass.
    queue: Option<i64>,
}

/// What the poll loop does for a step of the lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    /// Clear the state of the game in the shared data.
    EndGame,
    /// The history thread saves this Mayhem game.
    SaveGame(i64),
    /// Trim the memory after this time.
    TrimIn(Duration),
}

impl GameState {
    /// A new game. It starts with a clean state of its own.
    fn start(i: &PollInput) -> GameState {
        GameState::Playing {
            id: i.session_id,
            queue: i.queue,
            champ_known: false,
            id_tries: u32::from(i.session_answered),
        }
    }

    /// The effects of the end of this game: save a Mayhem game, clear it, trim a bit later.
    fn end_effects(self) -> Vec<Effect> {
        let mut fx = Vec::new();
        if let GameState::Playing {
            id: Some(id),
            queue: Some(q),
            ..
        } = self
            && is_mayhem(q)
        {
            fx.push(Effect::SaveGame(id));
        }
        fx.push(Effect::EndGame);
        fx.push(Effect::TrimIn(Duration::from_secs(5)));
        fx
    }

    /// The next state and its effects. A real end of the game (not a lost connection) happens
    /// once per game. A new game id in a game that runs counts as the end of that game and the
    /// start of a new one.
    fn step(self, i: &PollInput) -> (GameState, Vec<Effect>) {
        match (self, i.phase) {
            (GameState::None, Phase::InGame) => (GameState::start(i), vec![Effect::EndGame]),
            (GameState::None, _) => (GameState::None, vec![]),
            (GameState::Playing { .. }, Phase::Offline) => (self, vec![]),
            (
                GameState::Playing {
                    id,
                    queue,
                    champ_known,
                    id_tries,
                },
                Phase::InGame,
            ) => match (id, i.session_id) {
                // The end effects already clear the shared state, so the start adds none.
                (Some(old), Some(new)) if old != new => (GameState::start(i), self.end_effects()),
                _ => (
                    GameState::Playing {
                        id: i.session_id.or(id),
                        queue: i.queue.or(queue),
                        champ_known,
                        id_tries: id_tries + u32::from(i.session_answered),
                    },
                    vec![],
                ),
            },
            (GameState::Playing { .. }, _) => (GameState::None, self.end_effects()),
        }
    }

    /// A game runs, also while the client link is lost.
    fn open(self) -> bool {
        matches!(self, GameState::Playing { .. })
    }

    /// The game id is known, or the tries to read it are used up.
    fn id_settled(self) -> bool {
        matches!(
            self,
            GameState::Playing { id, id_tries, .. } if id.is_some() || id_tries >= GAME_ID_TRIES
        )
    }

    /// The live game named the own champion of this game.
    fn champ_known(self) -> bool {
        matches!(
            self,
            GameState::Playing {
                champ_known: true,
                ..
            }
        )
    }

    /// The same game after the live game named the own champion.
    fn with_champ_known(self) -> GameState {
        match self {
            GameState::Playing {
                id,
                queue,
                id_tries,
                ..
            } => GameState::Playing {
                id,
                queue,
                champ_known: true,
                id_tries,
            },
            GameState::None => GameState::None,
        }
    }
}

/// Hands each message of `rx` to `handle` as soon as it arrives, until `deadline`. Messages that wait
/// already are handled first, also when the deadline has passed. It blocks on the channel, so an idle
/// thread does not wake up. A closed channel does not make a hot loop: it sleeps until the deadline.
fn wait_cmds<T>(rx: &Receiver<T>, deadline: Instant, mut handle: impl FnMut(T)) {
    loop {
        // A zero timeout still returns a message that waits, so the deadline never hides one.
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(msg) => handle(msg),
            Err(RecvTimeoutError::Timeout) => return,
            Err(RecvTimeoutError::Disconnected) => {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                return;
            }
        }
    }
}

/// Runs one command from the UI. The poll thread calls it as soon as the command arrives.
fn handle_cmd(
    cmd: Cmd,
    lcu: &mut Lcu,
    shared: &Mutex<Shared>,
    data: &Sender<DataCmd>,
    ctx: &egui::Context,
    window_mode: &mut Option<i32>,
) {
    match cmd {
        Cmd::BenchSwap(id) => {
            let r = lcu::bench_swap(lcu, id);
            let mut s = shared.lock().unwrap();
            let lang = s.lang;
            match r {
                Ok(()) => s.say(lang.t(Key::SwapSent).into()),
                // The raw error is English ("http status: 404"). The toast names the reason, and shows the raw text on hover.
                Err(e) => s.say_with_detail(
                    lang.fmt(Key::SwapFailed, &[&lang.client_error(&e)]),
                    Some(e),
                ),
            }
            drop(s);
            ctx.request_repaint();
        }
        Cmd::Trade(id, call) => {
            let r = lcu::trade(lcu, id, call);
            let mut s = shared.lock().unwrap();
            let lang = s.lang;
            match r {
                Ok(()) => s.say(
                    lang.t(match call {
                        TradeCall::Request => Key::TradeRequested,
                        TradeCall::Accept => Key::TradeAccepted,
                        TradeCall::Decline => Key::TradeDeclined,
                        TradeCall::Cancel => Key::TradeCancelled,
                    })
                    .into(),
                ),
                Err(e) => s.say_with_detail(
                    lang.fmt(Key::TradeFailed, &[&lang.client_error(&e)]),
                    Some(e),
                ),
            }
            drop(s);
            ctx.request_repaint();
        }
        Cmd::UpdateNow => start_update(shared, data, ctx),
        Cmd::Reload => {
            let _ = data.send(DataCmd::Reload);
            let mut s = shared.lock().unwrap();
            let lang = s.lang;
            s.say(lang.t(Key::Reloading).into());
            drop(s);
            ctx.request_repaint();
        }
        Cmd::WriteItemSet(id, cs) => {
            let (sd, lang) = {
                let s = shared.lock().unwrap();
                (s.static_data.clone(), s.lang)
            };
            // The window asks only after the data loaded (`item_set_due`). A request that comes
            // earlier says so, not that League is missing.
            let r = match (lcu.install_dir(), sd) {
                (Some(dir), Some(sd)) => crate::itemset::write(lang, dir, id, &cs, &sd),
                (None, _) => Err(lang.t(Key::ErrLeagueFolder).into()),
                (Some(_), None) => Err(lang.t(Key::ErrDataLoading).into()),
            };
            // The build card shows a success (a check mark and a line), so it needs no toast.
            let mut s = shared.lock().unwrap();
            s.shop_sets = s.shop_sets.write_done(id, r.is_ok(), Instant::now());
            if let Err(e) = r {
                s.say(lang.fmt(Key::ItemSetFailed, &[&e]));
            }
            drop(s);
            ctx.request_repaint();
        }
        Cmd::FixBorderless => {
            let r = lcu::set_borderless(lcu);
            // The client writes `game.cfg` a moment after the save. Read it again to show the result.
            let after = match (&r, lcu.install_dir()) {
                (Ok(()), Some(dir)) => mode_after_save(dir),
                _ => None,
            };
            if after.is_some() {
                *window_mode = after;
            }
            let mut s = shared.lock().unwrap();
            let lang = s.lang;
            match fix_outcome(&r, after) {
                FixOutcome::Done => s.say(lang.t(Key::FixDone).into()),
                FixOutcome::Still => s.say(lang.t(Key::FixStill).into()),
                FixOutcome::Sent => s.say(lang.t(Key::FixSent).into()),
                FixOutcome::Failed => {
                    let e = r.err().unwrap_or_default();
                    s.say_with_detail(lang.fmt(Key::FixFailed, &[&lang.client_error(&e)]), Some(e));
                }
            }
            drop(s);
            ctx.request_repaint();
        }
        Cmd::ClearItemSets => {
            // The folder may not be known yet. That is no error to show, but the window must try again later.
            let result = lcu.install_dir().map(crate::itemset::clear);
            let mut s = shared.lock().unwrap();
            s.shop_sets = s.shop_sets.clear_done(matches!(result, Some(Ok(()))));
            if let Some(Err(e)) = result {
                let lang = s.lang;
                s.say(lang.fmt(Key::ItemSetFailed, &[&e]));
            }
            drop(s);
            ctx.request_repaint();
        }
    }
}

/// `WindowMode` of League: 0 Fullscreen, 1 Windowed, 2 Borderless. It is in
/// `<League>\Config\game.cfg`. `None` when the file or the key is missing.
fn read_window_mode(league: &Path) -> Option<i32> {
    let bytes = std::fs::read(league.join("Config").join("game.cfg")).ok()?;
    parse_window_mode(&String::from_utf8_lossy(&bytes))
}

/// Value of the key `WindowMode` in the `[General]` section of a `game.cfg` text.
fn parse_window_mode(cfg: &str) -> Option<i32> {
    let mut general = false;
    for line in cfg.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            general = section.eq_ignore_ascii_case("General");
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if general && key.trim().eq_ignore_ascii_case("WindowMode") {
            return value.trim().parse().ok();
        }
    }
    None
}

/// What the button "Fix" reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixOutcome {
    /// The client took it, and `game.cfg` now says Borderless.
    Done,
    /// The client took it, but `game.cfg` still says another mode.
    Still,
    /// The client took it, and `game.cfg` cannot be read, so Hexsight cannot confirm.
    Sent,
    /// The client refused, or did not answer.
    Failed,
}

/// The result of the fix from the answer of the client and a new read of `game.cfg`.
fn fix_outcome(sent: &Result<(), String>, mode_after: Option<i32>) -> FixOutcome {
    match (sent, mode_after) {
        (Err(_), _) => FixOutcome::Failed,
        (Ok(()), Some(2)) => FixOutcome::Done,
        (Ok(()), Some(_)) => FixOutcome::Still,
        (Ok(()), None) => FixOutcome::Sent,
    }
}

/// `WindowMode` after a save. The client can take a moment to write the file, so
/// the read tries again a few times while it still shows another mode.
fn mode_after_save(league: &Path) -> Option<i32> {
    let mut mode = None;
    for i in 0..4 {
        mode = read_window_mode(league);
        if mode == Some(2) {
            break;
        }
        if i < 3 {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    mode
}

/// Do the suggestions run? In a Mayhem game only, and only while a setting asks for them.
pub(crate) fn suggest_runs(phase: Phase, queue: Option<i64>, on: bool) -> bool {
    on && phase == Phase::InGame && queue.is_some_and(is_mayhem)
}

/// Is the player list (the larger request of the Live Client) due in this pass? Only while the
/// suggestions run (`on`). It is read at once after the first pass of a game (`since_last` is
/// `None`), every `ROSTER_EVERY` (every `ROSTER_FAST` when `fast`), and at once after a purchase
/// (`bought`).
pub(crate) fn roster_due(
    on: bool,
    since_last: Option<Duration>,
    gold_before: Option<u32>,
    gold_now: Option<u32>,
    fast: bool,
) -> bool {
    if !on {
        return false;
    }
    let every = if fast { ROSTER_FAST } else { ROSTER_EVERY };
    since_last.is_none_or(|d| d >= every) || bought(gold_before, gold_now)
}

/// A purchase: a fall of `PURCHASE_DROP` gold or more between two passes.
pub(crate) fn bought(gold_before: Option<u32>, gold_now: Option<u32>) -> bool {
    matches!((gold_before, gold_now), (Some(before), Some(now)) if before >= now.saturating_add(PURCHASE_DROP))
}

/// Is the player list read on each pass? While the last list says that the player is dead, and for
/// `FAST_AFTER_BUY` after a purchase (`since_buy`): then the player shops, and the items change.
pub(crate) fn roster_fast(dead: bool, since_buy: Option<Duration>) -> bool {
    dead || since_buy.is_some_and(|d| d < FAST_AFTER_BUY)
}

/// What `read_live` needs to know about the player list.
struct RosterAsk {
    /// The suggestions run (`suggest_runs`).
    on: bool,
    /// The time since the last read of the player list.
    since_last: Option<Duration>,
    /// The gold of the pass before.
    gold_before: Option<u32>,
    /// Read on each pass (`roster_fast`).
    fast: bool,
}

/// What one pass of the Live Client gave.
#[derive(Default)]
struct LiveRead {
    champion: Option<i64>,
    state: Option<Live>,
    /// The player list was asked for in this pass.
    asked: bool,
    /// The players, when the list came and the player is in it.
    roster: Option<Roster>,
}

/// Level and gold from the Live Client API. With `want_champ`, also the own champion (riot id
/// match in the player list, a larger request). The same request gives the roster of the
/// suggestions when it is due (`roster_due`), so a pass asks for the player list at most once.
fn read_live(
    live: &LiveClient,
    sd: Option<&StaticData>,
    want_champ: bool,
    ask: &RosterAsk,
) -> LiveRead {
    let Some(me) = live.get("activeplayer") else {
        return LiveRead::default();
    };
    let gold = me["currentGold"].as_f64().map(|g| g.max(0.0) as u32);
    let state = Some(Live {
        level: me["level"].as_i64().unwrap_or(0),
        gold,
        stats: suggest::stats::parse_my_stats(&me),
    });
    let due = roster_due(ask.on, ask.since_last, ask.gold_before, gold, ask.fast);
    let Some(sd) = sd.filter(|_| want_champ || due) else {
        return LiveRead {
            state,
            ..Default::default()
        };
    };
    let my_id = me["riotId"]
        .as_str()
        .or(me["summonerName"].as_str())
        .unwrap_or("");
    let roster = live
        .get("playerlist")
        .and_then(|l| suggest::parse_players(&l, my_id, &sd.champions));
    LiveRead {
        champion: roster
            .as_ref()
            .filter(|_| want_champ)
            .map(|r| r.me().champion)
            .filter(|&id| id > 0),
        state,
        asked: due,
        roster: roster.filter(|_| due),
    }
}

/// The champions of a champ select whose icons and stats to fetch: yours, the bench
/// that you can swap to, and the champions of your teammates (the team strip shows
/// their tiers, and a click asks for a trade).
pub(crate) fn select_prefetch(c: &ChampSelect) -> Vec<i64> {
    std::iter::once(c.my_champion)
        .chain(c.bench.iter().copied())
        .chain(c.team.iter().map(|m| m.champion))
        .collect()
}

/// The enemy champions of a new roster whose stats are not asked for yet (`sent`): each known
/// champion once, no ally, and at most 5 in a game. The poll thread sends them to the fetch thread
/// and adds them to `sent`.
pub(crate) fn enemy_prefetch(roster: &Roster, sent: &HashSet<i64>) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    for e in roster.enemies() {
        if e.champion > 0 && !sent.contains(&e.champion) && !out.contains(&e.champion) {
            out.push(e.champion);
        }
    }
    out.truncate(MAX_PREFETCH.saturating_sub(sent.len()));
    out
}

/// Keep a new roster of the game: it feeds the death recap, and the enemy champions that were not
/// asked for yet go to the fetch thread (`want`), once each.
fn store_roster(s: &mut Shared, want: &Sender<i64>, r: Roster) {
    s.recap.observe(&r, Instant::now());
    let ids = enemy_prefetch(&r, &s.prefetched);
    for &id in &ids {
        let _ = want.send(id);
    }
    s.prefetched.extend(ids);
    s.roster = Some(r);
}

/// At most this many enemy champions are prefetched in one game.
const MAX_PREFETCH: usize = 5;

/// The magic share of the damage of each enemy champion, from its own data (fresh or old
/// details). An enemy without data, or without a share in it, is left out: the summary then uses
/// its role.
fn enemy_shares(s: &Shared, roster: &Roster) -> HashMap<i64, f32> {
    roster
        .enemies()
        .filter_map(|e| {
            let d = s
                .details
                .get(&e.champion)
                .or(s.old_details.get(&e.champion))?;
            Some((e.champion, d.magic_share?))
        })
        .collect()
}

/// What the last advice gives the next pass, for the hysteresis of the rules and the path.
struct Prev {
    path: Option<u16>,
    fed: Option<i64>,
    rules: Option<suggest::RuleState>,
}

/// The path, the fed enemy and the team rules of the last advice. All `None` without one.
fn prev_of(last: Option<&Advice>) -> Prev {
    Prev {
        path: last.and_then(|a| a.path_state),
        fed: last.and_then(|a| a.fed_rule),
        rules: last.map(|a| a.rules),
    }
}

/// One pass of the suggestions: from the roster of the game, the own champion and the offers so
/// far, make the advice, and store it when it changed. Outside a Mayhem game, or with every setting
/// off, the advice is cleared. The work runs outside the lock. The summary of the enemy team needs
/// the roster and the static data only. While the stats of the champion are still loading, the pass
/// waits. When they are not there (the champion is unknown, or the load failed), the advice has the
/// summary and no items: it says that there is no build.
fn suggest_pass(shared: &Mutex<Shared>, ctx: &egui::Context, phase: Phase, queue: Option<i64>) {
    let work = {
        let s = shared.lock().unwrap();
        let details = s
            .my_champion
            .and_then(|c| s.details.get(&c).or(s.old_details.get(&c)).cloned());
        let stats_gone = s.my_champion.is_none_or(|c| s.failed.contains_key(&c));
        match (
            suggest_runs(phase, queue, s.suggest_on),
            s.static_data.clone(),
            s.roster.clone(),
        ) {
            (true, Some(sd), Some(roster)) if details.is_some() || stats_gone => {
                let prev = prev_of(s.advice.as_deref());
                Some((
                    sd,
                    details,
                    enemy_shares(&s, &roster),
                    roster,
                    s.live.gold,
                    s.live.stats,
                    s.offered
                        .iter()
                        .flat_map(|o| o.1.iter().copied())
                        .collect::<Vec<i64>>(),
                    s.recap.killer(),
                    s.recap.recap().cloned(),
                    prev,
                ))
            }
            _ => None,
        }
    };
    let advice = work.map(|work| {
        let (sd, details, shares, roster, gold, stats, offered, killer, recap, prev) = work;
        let summary = suggest::context(&roster, &sd, &shares);
        let no_stats = ChampStats::default();
        let input = suggest::Input {
            me: roster.me(),
            gold,
            ctx: Some(&summary),
            details: details.as_deref().unwrap_or(&no_stats),
            sd: &sd,
            offered: &offered,
            stats,
            killer,
            recap: recap.as_ref(),
            prev_path: prev.path,
            prev_fed: prev.fed,
            prev_rules: prev.rules,
        };
        suggest::advise(&input)
    });
    if shared.lock().unwrap().store_advice(advice) {
        ctx.request_repaint();
    }
}

/// The own champion of the last champ select, after one pass of the poll loop.
/// `session` is the champion that the champ select session names for the player
/// (0 before the player has one), or `None` when the session did not answer.
/// Champ select sets it: a session with champion 0 means that the player has none
/// yet, and a pass without an answer keeps the last one. The game after it keeps it,
/// also while the client is offline (the client can restart during a game). The
/// lobby, the end of the game, and the idle client forget it, so the next game
/// starts clean.
pub(crate) fn keep_picked(phase: Phase, session: Option<i64>, picked: Option<i64>) -> Option<i64> {
    match phase {
        Phase::ChampSelect => match session {
            Some(c) => Some(c).filter(|&c| c > 0),
            None => picked,
        },
        Phase::InGame | Phase::Offline => picked,
        Phase::Lobby | Phase::Idle | Phase::PostGame => None,
    }
}

/// The queue after one pass of the queue read in the poll loop. `read` is what the gameflow
/// session named in this pass: `None` when the call failed or the session has no queue yet.
/// In a lobby, a champ select and a game, a real value replaces the queue, and a pass without
/// one keeps it, so one failed call does not drop it (a Ranked champ select would look like an
/// unknown queue for a pass). The end of the game keeps the queue of the game: the window
/// picks its result screen with it, and a Ranked game has no After card. A client with no game
/// (idle or offline) forgets it.
pub(crate) fn next_queue(phase: Phase, read: Option<i64>, queue: Option<i64>) -> Option<i64> {
    match phase {
        Phase::Lobby | Phase::ChampSelect | Phase::InGame => read.or(queue),
        Phase::PostGame => queue,
        Phase::Idle | Phase::Offline => None,
    }
}

/// The queue of ARAM Mayhem. The game API names the mode (`KIWI`), not the queue.
pub(crate) const MAYHEM_QUEUE: i64 = 2400;

/// The queue in a game that the client did not name: the mode of the game API decides.
/// A queue from the client always wins.
pub(crate) fn queue_from_mode(phase: Phase, queue: Option<i64>, mode: Option<&str>) -> Option<i64> {
    match (phase, queue, mode) {
        (Phase::InGame, None, Some("KIWI")) => Some(MAYHEM_QUEUE),
        _ => queue,
    }
}

/// Is the client gone, after `misses` failed phase requests in a row and `silent` since its
/// last answer? In a game, also wait 12 seconds: the client can crash while the game loads,
/// and the game API answers only after that. The requests to a dead port fail at once, so the
/// misses alone would end the game in the middle of its loading screen.
pub(crate) fn client_gone(phase: Phase, misses: u32, silent: Duration) -> bool {
    misses >= 4 && (phase != Phase::InGame || silent >= Duration::from_secs(12))
}

/// One line about the client connection for the log. The poll loop writes it when it changes.
/// It holds the port at most, never the password.
pub(crate) fn client_link(
    connected: bool,
    port: Option<u16>,
    misses: u32,
    error: Option<&str>,
    game_mode: Option<&str>,
) -> String {
    let client = match (connected, port) {
        (false, _) | (true, None) => "League Client: no lockfile or no answer".to_string(),
        (true, Some(p)) if misses >= 4 => {
            format!(
                "League Client: port {p} does not answer: {}",
                error.unwrap_or("unknown error")
            )
        }
        (true, Some(p)) => format!("League Client: connected on port {p}"),
    };
    match game_mode {
        Some(m) if !connected || misses >= 4 => {
            format!("{client}. Game API: a game runs, mode {m}")
        }
        _ => client,
    }
}

/// Write a line about the client connection to the data log. The tests never write it.
fn log_client(text: &str) {
    #[cfg(not(test))]
    crate::datalog::append(
        &crate::cache::app_dir(),
        &format!(
            "{} {text}",
            crate::history::iso_date(crate::datalog::now_ms())
        ),
    );
    #[cfg(test)]
    let _ = text;
}

/// The own champion that the window shows after one pass of the poll loop. A known
/// champion (`mine`) wins. Without one, a champ select forgets the champion of the
/// game before: at the start of the champ select (`entered_select`), and whenever the
/// session answers (`session_read`) and names none. Item sets are written only for
/// a champion of this champ select, so the old one must not stay. Other phases keep
/// the last champion (the result card of the game that ended shows it).
pub(crate) fn next_champion(
    phase: Phase,
    entered_select: bool,
    session_read: bool,
    mine: Option<i64>,
    current: Option<i64>,
) -> Option<i64> {
    match mine {
        Some(c) => Some(c),
        None if phase == Phase::ChampSelect && (entered_select || session_read) => None,
        None => current,
    }
}

/// Does the poll loop ask for the offered champions? Only in the first step of a
/// Mayhem champ select: the player has no champion (id 0) and the queue is Mayhem.
pub(crate) fn wants_choices(session_champion: i64, queue: Option<i64>) -> bool {
    session_champion == 0 && queue.is_some_and(is_mayhem)
}

/// Loads the stats of one champion at a time. The own champion goes first and
/// stays wanted until its details load: the thread looks at it every
/// `FETCH_TICK`, so a failed try runs again after `STATS_RETRY` in every phase
/// (the own champion stays until the next champ select), without a request
/// from the window. Another champion that failed tries again after the pauses of
/// `FETCH_AGAIN`. The icon warm-up steps back while this thread loads.
fn fetch_loop(
    shared: Arc<Mutex<Shared>>,
    ctx: egui::Context,
    rx: Receiver<i64>,
    icons: Arc<Icons>,
) {
    let web = cache::web_agent();
    // Requests in order. A request that is in the queue already is not added again.
    let mut queue: VecDeque<i64> = VecDeque::new();
    let add = |queue: &mut VecDeque<i64>, id: i64| {
        if !queue.contains(&id) {
            queue.push_back(id);
        }
    };
    let mut again = Again::default();
    // It lives from the first load to the end of the queue, so no gap between two files opens
    // the warm-up.
    let mut page = None;
    loop {
        for id in rx.try_iter() {
            add(&mut queue, id);
        }
        for id in again.due(Instant::now()) {
            shared.lock().unwrap().end_pause(id);
            add(&mut queue, id);
        }
        let (next, early) = {
            let s = shared.lock().unwrap();
            let next = s
                .next_fetch(&mut queue)
                .zip(s.stats.clone())
                .map(|(id, stats)| (id, stats, s.my_champion == Some(id), s.own_stats_wait()));
            (next, s.early.is_some())
        };
        let Some((id, stats, own, wait)) = next else {
            page = None;
            // Nothing to load: wait for a request, or look at the own champion again.
            match rx.recv_timeout(FETCH_TICK) {
                Ok(id) => add(&mut queue, id),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            continue;
        };
        let kept = if early {
            // The saved file comes from the disk: no guard, and no other try.
            let got = stats.saved_champion(id);
            shared.lock().unwrap().store_early_fetch(&stats, id, got)
        } else {
            page.get_or_insert_with(|| icons.page_load(false));
            let got = {
                let _own = (own && wait).then(|| icons.page_load(true));
                stats.champion(&web, id)
            };
            // The own champion has its own pause (see `Shared::wants_fetch`).
            let failed = !own && matches!(got, Err(NoStats::Transient));
            let kept = shared.lock().unwrap().store_fetch(&stats, id, got);
            if kept {
                again.result(id, failed, Instant::now());
            }
            kept
        };
        if !kept {
            // The index changed during the download. Ask again with the new one.
            queue.push_front(id);
            continue;
        }
        ctx.request_repaint();
    }
}

/// The champions that did not load and try again without a new request.
#[derive(Default)]
struct Again {
    /// The failed tries of a champion since its last request.
    tries: HashMap<i64, usize>,
    due: Vec<(Instant, i64)>,
}

impl Again {
    fn result(&mut self, id: i64, failed: bool, now: Instant) {
        let n = self.tries.remove(&id).unwrap_or(0);
        if failed && let Some(&pause) = FETCH_AGAIN.get(n) {
            self.tries.insert(id, n + 1);
            self.due.push((now + Duration::from_secs(pause), id));
        }
    }

    /// The champions whose pause is over. They leave the list.
    fn due(&mut self, now: Instant) -> Vec<i64> {
        self.due
            .extract_if(.., |(at, _)| *at <= now)
            .map(|(_, id)| id)
            .collect()
    }
}

/// How long the history thread waits before it reads a `history.json` again that it could not read.
const HISTORY_REREAD: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 15_000 });

/// One job of the history thread and the time of its next try.
struct Todo {
    job: HistoryJob,
    due: Instant,
    tries: usize,
}

/// Saves the games of the player. It waits for a job without any work. A job
/// that cannot finish yet (the game is not in the match history, or the client
/// is not signed in) tries again later. It has its own client connection, so
/// the poll thread never waits for it. While `history.json` (`path`) could not be read, it also
/// reads the file again every `HISTORY_REREAD`.
fn history_loop(
    shared: Arc<Mutex<Shared>>,
    ctx: egui::Context,
    rx: Receiver<HistoryJob>,
    path: &Path,
) {
    let mut lcu = Lcu::new();
    let mut todo: Vec<Todo> = Vec::new();
    loop {
        let unread = shared.lock().unwrap().history_unread;
        let reread = unread.then(|| Instant::now() + HISTORY_REREAD);
        let next = todo.iter().map(|t| t.due).chain(reread).min();
        let job = match next {
            None => match rx.recv() {
                Ok(job) => Some(job),
                Err(_) => return,
            },
            Some(due) => match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(job) => Some(job),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
        };
        if let Some(job) = job {
            let wait = match job {
                HistoryJob::Sync => {
                    // A new start of the client replaces a sync that still waits.
                    todo.retain(|t| !matches!(t.job, HistoryJob::Sync));
                    Duration::ZERO
                }
                HistoryJob::Game(_) => GAME_TRIES[0],
            };
            todo.push(Todo {
                job,
                due: Instant::now() + wait,
                tries: 0,
            });
            continue;
        }
        // The games of this run go into the file as soon as it can be read.
        if unread && let Ok(more) = reread_history(path, &shared) {
            if more {
                save_games(path, &shared, &ctx, Vec::new(), None);
            }
            ctx.request_repaint();
        }
        let now = Instant::now();
        let mut i = 0;
        while i < todo.len() {
            if todo[i].due > now {
                i += 1;
                continue;
            }
            let done = history_try(&mut lcu, &todo[i].job, path, &shared, &ctx);
            let t = &mut todo[i];
            t.tries += 1;
            let (limit, pause) = match t.job {
                HistoryJob::Sync => (IMPORT_TRIES, IMPORT_PAUSE),
                HistoryJob::Game(_) => (
                    GAME_TRIES.len(),
                    GAME_TRIES[t.tries.min(GAME_TRIES.len() - 1)],
                ),
            };
            if done || t.tries >= limit {
                // The sync is over (it worked, or it gave up): My games stops saying "Checking…".
                if matches!(todo.remove(i).job, HistoryJob::Sync) {
                    shared.lock().unwrap().importing = false;
                    ctx.request_repaint();
                }
            } else {
                t.due = Instant::now() + pause;
                i += 1;
            }
        }
    }
}

/// One try of a job. Returns true when the job is done and needs no more tries.
fn history_try(
    lcu: &mut Lcu,
    job: &HistoryJob,
    path: &Path,
    shared: &Mutex<Shared>,
    ctx: &egui::Context,
) -> bool {
    if !lcu.connected() && !lcu.refresh_lock() {
        return false;
    }
    let Some(puuid) = lcu::puuid(lcu) else {
        return false;
    };
    match job {
        HistoryJob::Game(id) => {
            let Some(game) = lcu::match_game(lcu, *id) else {
                return false;
            };
            if history::is_remake(&game) {
                return true;
            }
            match history::parse_game(&game, &puuid) {
                Some(g) if is_mayhem(g.queue) => {
                    save_games(path, shared, ctx, vec![g], Some(Key::GameSaved));
                    true
                }
                // Another queue: nothing to save.
                Some(_) => true,
                // The player is not in the data yet. Try again later.
                None => false,
            }
        }
        HistoryJob::Sync => {
            let Some(list) = lcu::match_list(lcu, &puuid) else {
                return false;
            };
            // The games that the file has need no call.
            let known: HashSet<i64> = shared
                .lock()
                .unwrap()
                .history
                .iter()
                .map(|g| g.id)
                .collect();
            let mut games = Vec::new();
            for e in history::missing(history::parse_list(&list), &known, IMPORT_GAMES) {
                // The whole game first. The list entry holds the own participant
                // too, so it stands in when the whole game is not there.
                let full = lcu::match_game(lcu, e.id);
                let src = full
                    .as_ref()
                    .filter(|g| history::parse_game(g, &puuid).is_some())
                    .unwrap_or(e.raw);
                if history::is_remake(src) {
                    continue;
                }
                games.extend(history::parse_game(src, &puuid));
            }
            // An empty list is saved too, so the file exists after the first sync.
            save_games(path, shared, ctx, games, None);
            true
        }
    }
}

/// Read `history.json` when it could not be read before, and put the games of this run on top.
/// `Ok(true)`: this run has games that the file lacks. An error leaves all as it is.
fn reread_history(path: &Path, shared: &Mutex<Shared>) -> Result<bool, String> {
    if !shared.lock().unwrap().history_unread {
        return Ok(false);
    }
    let saved = history::load(path)?;
    let ready = saved.is_some();
    let mut list = saved.unwrap_or_default();
    let mut s = shared.lock().unwrap();
    let added = history::merge(&mut list, s.history.iter().cloned());
    s.history = Arc::new(list);
    s.history_gen += 1;
    s.history_unread = false;
    // Without a file, and with games that the file lacks, the next save writes.
    s.history_ready = ready && added == 0;
    Ok(added > 0)
}

/// Add games to the list in memory and in `history.json`, then wake the window. While the file
/// cannot be read, the games stay in memory: a write would lose the games of the file.
/// `toast` is a short message for the window.
fn save_games(
    path: &Path,
    shared: &Mutex<Shared>,
    ctx: &egui::Context,
    new: Vec<Game>,
    toast: Option<Key>,
) {
    let unread = reread_history(path, shared).err();
    let (mut list, ready) = {
        let s = shared.lock().unwrap();
        (s.history.as_ref().clone(), s.history_ready)
    };
    let added = history::merge(&mut list, new);
    if let Some(e) = unread {
        if added > 0 {
            let mut s = shared.lock().unwrap();
            s.history = Arc::new(list);
            s.history_gen += 1;
            let lang = s.lang;
            s.say(lang.fmt(Key::GamesSaveFailed, &[&e]));
            drop(s);
            ctx.request_repaint();
        }
        return;
    }
    // A sync that finds nothing new leaves the file as it is.
    if added == 0 && ready {
        return;
    }
    // The file write runs without the lock.
    let saved = history::save(path, &list);
    let mut s = shared.lock().unwrap();
    s.history = Arc::new(list);
    s.history_gen += 1;
    // A failed write leaves the games in memory only, so the next save writes also without a new game.
    s.history_ready = saved.is_ok();
    let lang = s.lang;
    match (saved, toast) {
        (Ok(()), Some(t)) if added > 0 => s.say(lang.t(t).to_string()),
        (Err(e), _) => s.say(lang.fmt(Key::GamesSaveFailed, &[&e])),
        _ => {}
    }
    drop(s);
    ctx.request_repaint();
}

/// Reads the cards only in ARAM Mayhem games. Scan rate: every 0.6 s while
/// cards show (every 0.3 s while the title band does not change, because such
/// a scan skips OCR), every 1.2 s while a pick screen is due, and every 1.5 s as a
/// heartbeat while picks are left. The heartbeat captures only the area of the
/// cheap check, and takes and reads a whole capture when that check sees cards
/// (or every 30 s, as a safety). The scan hotkey (F9 at first) scans at any time.
/// On a locked screen the loop does not capture.
fn ocr_loop(shared: Arc<Mutex<Shared>>, ctx: egui::Context) {
    unsafe {
        let _ = windows::Win32::System::WinRT::RoInitialize(
            windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
        );
    }
    let mut ocr: Option<Ocr> = None;
    let mut matcher: Option<(Arc<StaticData>, Matcher)> = None;
    let mut seen_presses = 0;
    // The pick screens of this game. Only this thread writes the state and the count.
    let mut picks = PickState::default();
    // The game number (`Shared::game_gen`) that `picks` belongs to.
    let mut seen_gen = 0;
    let mut last_scan: Option<Instant> = None;
    // The last full OCR read. A heartbeat capture without cards skips the read.
    let mut last_read: Option<Instant> = None;
    // Judges the scans of one game: a black or a frozen capture.
    let mut watch = CaptureWatch::default();
    // The last OCR read of the title band. An equal band is not read again.
    let mut memo: Option<BandMemo> = None;
    loop {
        let (phase, queue, live, sd, presses, always) = {
            let mut s = shared.lock().unwrap();
            if s.sync_picks(&mut seen_gen) {
                // A game ended: the pick state, the shared part and the reading go together.
                picks = PickState::default();
                memo = None;
            }
            (
                s.phase,
                s.queue,
                s.live.clone(),
                s.static_data.clone(),
                s.scan_presses,
                s.scan_always,
            )
        };
        let manual = presses != seen_presses;
        seen_presses = presses;
        let in_game = phase == Phase::InGame;
        if !in_game && !manual {
            // Free the OCR engine outside games.
            ocr = None;
            // The first screen of the next game must not match the last screen of this one.
            picks = picks.away();
            watch = CaptureWatch::default();
            memo = None;
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        let due = live.picks_due();
        let (next, fx) = picks.step(PickEvent::Tick {
            due,
            now: Instant::now(),
        });
        picks = next;
        if fx.gave_up {
            // A screen that OCR never saw (picked fast, or another UI scale), or
            // cards that the player opens later. The count is a guess from now on.
            let mut s = shared.lock().unwrap();
            if !s.scan_is_stale(seen_gen) {
                s.picks_done = picks.done();
                s.picks_gen = seen_gen;
                // Say so: without a note the player sees nothing at all.
                if s.ocr_note.is_none() {
                    s.ocr_note = Some(Key::OcrGaveUp);
                    ctx.request_repaint();
                }
            }
            continue;
        }
        let has_offer = picks.showing();
        let pending = due > picks.done();
        let mayhem = queue.is_some_and(is_mayhem);
        let armed = in_game && mayhem && live.level > 0;
        let likely = armed && (always || pending || has_offer);
        let since_scan = last_scan.map(|t| t.elapsed());
        if !(manual
            || scan_wanted(
                armed,
                always,
                pending,
                has_offer,
                picks.heartbeat(),
                since_scan,
            ))
        {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        let Some(sd) = sd else {
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };
        // A locked screen, a secure prompt, or a disconnected remote session shows
        // nothing to capture. Say so, and skip the capture and the read.
        let desk = ocr::desk_state();
        if desk == Desk::Locked {
            watch = CaptureWatch::default();
            memo = None;
            set_capture(&shared, &ctx, CaptureHealth::Locked);
            std::thread::sleep(LOCKED_PAUSE);
            continue;
        }
        if matcher.as_ref().is_none_or(|(k, _)| !Arc::ptr_eq(k, &sd)) {
            // New names: an old reading no longer holds.
            memo = None;
            let names = sd
                .augments
                .iter()
                .flat_map(|(id, a)| [(*id, a.name.as_str()), (*id, a.name_en.as_str())]);
            matcher = Some((sd.clone(), Matcher::new(names)));
        }
        if ocr.is_none() {
            ocr = Ocr::new();
            if ocr.is_none() {
                shared.lock().unwrap().ocr_note = Some(Key::OcrUnavailable);
                std::thread::sleep(Duration::from_secs(30));
                continue;
            }
            let mut s = shared.lock().unwrap();
            s.ocr_language = ocr.as_ref().map(|e| e.language().to_string());
            // The engine works now: an old note that it does not must go.
            if s.ocr_note == Some(Key::OcrUnavailable) {
                s.ocr_note = None;
            }
        }
        let (Some(engine), Some((_, m))) = (&ocr, &matcher) else {
            continue;
        };
        let (overlay, window) = {
            let s = shared.lock().unwrap();
            (s.overlay_rect, s.window_rect)
        };
        // Only a plain heartbeat may skip the read: not a pick that is due, not
        // an offer that shows, not "all game", and not the scan hotkey.
        let must_read = manual || always || pending || has_offer;
        let mut may_skip = may_skip_read(must_read, last_read.map(|t| t.elapsed()));
        if may_skip {
            match glance(ocr::capture_card_area().as_ref(), &mut watch) {
                Glance::NoCards(h) => {
                    last_scan = Some(Instant::now());
                    set_capture(&shared, &ctx, ocr::capture_state(desk, h));
                    std::thread::sleep(scan_pause(false, false, false));
                    continue;
                }
                Glance::Cards => may_skip = false,
                Glance::Unsure => {}
            }
        }
        let (rec, kind) = scan_once(engine, m, manual, overlay, may_skip, &mut memo);
        last_scan = Some(rec.at);
        // A capture of the screen (F9 without a game window) says nothing about the game.
        let health = rec
            .shot
            .as_ref()
            .filter(|s| s.game_window)
            .map(|s| ocr::capture_state(desk, watch.step_shot(s, live.level)));
        if kind == ScanKind::Skipped {
            // No cards on this capture: keep the last read, update only the health of the capture.
            if let Some(h) = health {
                set_capture(&shared, &ctx, h);
            }
            std::thread::sleep(scan_pause(false, false, false));
            continue;
        }
        // A reused reading is no new full read: the safety timer of the heartbeat counts real reads.
        if kind == ScanKind::Read {
            last_read = Some(rec.at);
        }
        let found = rec.matched.clone();
        let ids: Vec<i64> = found.iter().map(|c| c.id).collect();
        let geometry = rec.shot.as_ref().and_then(|s| s.geometry());
        // The main window shows over the game: this scan would show Hexsight.
        // Keep the saved scan from before.
        let covered = window
            .zip(rec.shot.as_ref())
            .is_some_and(|(r, shot)| ocr::crop_overlaps(shot.crop, r));
        {
            let mut s = shared.lock().unwrap();
            if s.scan_is_stale(seen_gen) {
                // The game ended while this scan ran: its cards belong to the old game.
                // The next pass resets the state.
                continue;
            }
            if !covered {
                s.scan = Some(Arc::new(rec));
            }
            if let Some(h) = health.filter(|&h| h != s.capture) {
                s.capture = h;
                ctx.request_repaint();
            }
            if found.len() >= 2 {
                // The screen that shows keeps its number. Cards that came back (closed
                // without a pick, or a reroll) are the screen that closed.
                let (next, _) = picks.step(PickEvent::Cards { ids: &ids, due });
                picks = next;
                let screen = picks.screen().unwrap_or(1);
                // A move of the game window changes the badges, so it wakes the window too.
                if s.offer.as_ref().map(|o| (o.augment_ids(), o.geometry)) != Some((ids, geometry))
                {
                    ctx.request_repaint();
                }
                s.offer = Some(Offer {
                    cards: found,
                    screen,
                    geometry,
                });
                // Cards came: a note that the last pick was not read no longer holds.
                if s.ocr_note == Some(Key::OcrGaveUp) {
                    s.ocr_note = None;
                }
            } else if picks.showing() {
                let (next, fx) = picks.step(PickEvent::NoCards);
                picks = next;
                if fx.closed {
                    s.offer = None;
                    s.picks_done = picks.done();
                    s.picks_gen = seen_gen;
                    ctx.request_repaint();
                }
            }
            if manual {
                let lang = s.lang;
                let msg = match &s.offer {
                    Some(o) => lang.fmt(Key::ScanRead, &[&o.cards.len()]),
                    None => lang.t(Key::ScanNoCards).into(),
                };
                s.say(msg);
                ctx.request_repaint();
            }
        }
        let cards = shared.lock().unwrap().offer.is_some();
        std::thread::sleep(scan_pause(
            cards,
            likely || manual,
            kind == ScanKind::Reused,
        ));
    }
}

/// Publish the capture state when it changed.
fn set_capture(shared: &Mutex<Shared>, ctx: &egui::Context, health: CaptureHealth) {
    let mut s = shared.lock().unwrap();
    if s.capture != health {
        s.capture = health;
        drop(s);
        ctx.request_repaint();
    }
}

/// The last OCR read of the title band, kept so that an equal band is not read
/// again (see `ocr::band_signature`).
struct BandMemo {
    sig: u64,
    /// The capture area and the overlay rect of that read. The positions of the
    /// cards and the dropped lines depend on them.
    crop: ocr::Crop,
    overlay: Option<[i32; 4]>,
    read_at: Instant,
    lines: Vec<Line>,
    dropped: usize,
    matched: Vec<Card>,
}

impl BandMemo {
    /// May this reading answer for a capture with signature `sig`? The band, the
    /// capture area and the overlay must be the same, and the read must be younger
    /// than `SIG_REUSE_MAX` (`age`).
    fn answers(&self, sig: u64, crop: ocr::Crop, overlay: Option<[i32; 4]>, age: Duration) -> bool {
        self.sig == sig && self.crop == crop && self.overlay == overlay && age < SIG_REUSE_MAX
    }
}

/// What the small capture of a heartbeat says (see `ocr::capture_card_area`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Glance {
    /// No cards, and the capture works: no whole capture is needed.
    NoCards(CaptureHealth),
    /// Cards show: take the whole capture and read it.
    Cards,
    /// No small capture, or no cards but a dark or a still area. Take the whole
    /// capture: it decides about the cards and about a black or a frozen image.
    Unsure,
}

fn glance(area: Option<&ocr::CardArea>, watch: &mut CaptureWatch) -> Glance {
    match area {
        None => Glance::Unsure,
        Some(a) if a.cards_visible() => Glance::Cards,
        Some(a) => watch.step_area(a).map_or(Glance::Unsure, Glance::NoCards),
    }
}

/// What one scan did with its capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanKind {
    /// No cards on the capture (the cheap check): not read.
    Skipped,
    /// The OCR engine read it.
    Read,
    /// The title band did not change: the last reading stands, no OCR ran.
    Reused,
}

/// One scan: capture the game area and read the cards (see `Ocr::read_cards`).
/// `overlay` is the screen rect of the overlay while it shows in recordings.
/// With `may_skip`, a capture that the cheap check says has no cards is not
/// read. The answer says what happened to the capture (`ScanKind`). A capture
/// that failed is never skipped: its record says so, as before.
///
/// Before OCR, the signature of the title band is compared with the one of
/// `memo`, the last read. An equal band is the same pick screen, so the last
/// reading is reused and OCR does not run. A reroll or a pick changes the band
/// and is read at once. The scan hotkey (`fallback`) never reuses: it reads.
/// Only a reading with two or more cards, from the band alone, is kept.
fn scan_once(
    engine: &Ocr,
    m: &Matcher,
    fallback: bool,
    overlay: Option<[i32; 4]>,
    may_skip: bool,
    memo: &mut Option<BandMemo>,
) -> (ScanRecord, ScanKind) {
    let shot = ocr::capture_shot(fallback);
    if may_skip
        && shot
            .as_ref()
            .is_some_and(|s| !ocr::cards_visible(&s.bgra, s.crop.w as u32, s.crop.h as u32))
    {
        let rec = ScanRecord {
            at: Instant::now(),
            shot,
            lines: Vec::new(),
            dropped: 0,
            matched: Vec::new(),
            engine_failed: false,
        };
        return (rec, ScanKind::Skipped);
    }
    let crop = shot.as_ref().map(|s| s.crop);
    let sig = shot
        .as_ref()
        .and_then(|s| ocr::band_signature(&s.bgra, s.crop.w as u32, s.crop.h as u32));
    if let (Some(sig), Some(crop), false) = (sig, crop, fallback)
        && let Some(old) = memo
            .as_ref()
            .filter(|o| o.answers(sig, crop, overlay, o.read_at.elapsed()))
    {
        let rec = ScanRecord {
            at: Instant::now(),
            shot,
            lines: old.lines.clone(),
            dropped: old.dropped,
            matched: old.matched.clone(),
            engine_failed: false,
        };
        return (rec, ScanKind::Reused);
    }
    let reading = shot.as_ref().map(|s| engine.read_cards(s, m, overlay));
    // Keep this reading for the next scan, or forget the old one.
    *memo = match (&reading, sig, crop) {
        (Some(r), Some(sig), Some(crop))
            if r.from_band && !r.engine_failed && r.matched.len() >= 2 =>
        {
            Some(BandMemo {
                sig,
                crop,
                overlay,
                read_at: Instant::now(),
                lines: r.lines.clone(),
                dropped: r.dropped,
                matched: r.matched.clone(),
            })
        }
        _ => None,
    };
    let (lines, dropped, matched, engine_failed) = match reading {
        Some(r) => (r.lines, r.dropped, r.matched, r.engine_failed),
        None => (Vec::new(), 0, Vec::new(), false),
    };
    (
        ScanRecord {
            at: Instant::now(),
            shot,
            lines,
            dropped,
            matched,
            engine_failed,
        },
        ScanKind::Read,
    )
}

/// May the loop skip the read of a capture that shows no cards? Only a plain
/// heartbeat may (`must_read` is false), and only while the last full read is
/// younger than `FULL_READ_EVERY`. With no read yet, the answer is no.
fn may_skip_read(must_read: bool, since_read: Option<Duration>) -> bool {
    !must_read && since_read.is_some_and(|t| t < FULL_READ_EVERY)
}

/// Should the card reader scan now? `armed` means a Mayhem game with a known
/// level. While a pick is due, cards show, or the setting "all game" is on, the
/// answer is yes. Else the answer is yes once every `heartbeat` (see
/// `PickState::heartbeat`, `None` for no heartbeat): a pick screen can come at a
/// level that nobody confirmed.
fn scan_wanted(
    armed: bool,
    always: bool,
    pending: bool,
    has_offer: bool,
    heartbeat: Option<Duration>,
    since_scan: Option<Duration>,
) -> bool {
    if !armed {
        return false;
    }
    always || pending || has_offer || heartbeat.is_some_and(|h| since_scan.is_none_or(|t| t >= h))
}

/// One owner for the pick screens of a game: the OCR thread.
#[derive(Clone, Debug, PartialEq)]
enum Picks {
    /// Nothing seen yet in this game, no pick due.
    Quiet { done: usize },
    /// A pick is due and no cards show. Since `since`. `last` is the screen that closed before.
    Waiting {
        done: usize,
        since: Instant,
        last: Option<Last>,
    },
    /// Cards show. `screen` is their number, `ids` their augments. `missed` counts the scans
    /// since without cards.
    Showing {
        done: usize,
        screen: usize,
        ids: Vec<i64>,
        missed: u8,
    },
    /// The last screen closed. The same cards may come back.
    Closed { done: usize, last: Last },
    /// All normal screens are done (`PICK_LEVELS`). The heartbeat slows down.
    Finished { done: usize, last: Option<Last> },
}

/// The cards and the number of a screen that closed.
type Last = (Vec<i64>, usize);

/// What happened to the pick screens.
#[derive(Clone, Copy, Debug)]
enum PickEvent<'a> {
    /// The loop looks at the game. `due` is the number of screens due by level.
    Tick { due: usize, now: Instant },
    /// A scan read two or more cards.
    Cards { ids: &'a [i64], due: usize },
    /// A scan read fewer than two cards.
    NoCards,
}

/// What the loop does after a step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PickFx {
    /// The wait for a screen gave up: publish the count, say so, and skip this pass.
    gave_up: bool,
    /// The cards closed: clear the offer and publish the count.
    closed: bool,
}

/// The pick screens of one game, and whether the count is a guess.
#[derive(Clone, Debug, PartialEq)]
struct PickState {
    picks: Picks,
    /// The wait gave up on a pick screen in this game, so the count is a guess.
    guessed: bool,
}

impl Default for PickState {
    fn default() -> Self {
        PickState {
            picks: Picks::Quiet { done: 0 },
            guessed: false,
        }
    }
}

impl PickState {
    /// Pick screens that closed in this game.
    fn done(&self) -> usize {
        match &self.picks {
            Picks::Quiet { done }
            | Picks::Waiting { done, .. }
            | Picks::Showing { done, .. }
            | Picks::Closed { done, .. }
            | Picks::Finished { done, .. } => *done,
        }
    }

    fn showing(&self) -> bool {
        matches!(self.picks, Picks::Showing { .. })
    }

    /// The number of the screen that shows.
    fn screen(&self) -> Option<usize> {
        match self.picks {
            Picks::Showing { screen, .. } => Some(screen),
            _ => None,
        }
    }

    /// The pause between idle scans. `None` once the count is past `MAX_PICKS`.
    fn heartbeat(&self) -> Option<Duration> {
        match self.picks {
            Picks::Finished { done, .. } if done >= MAX_PICKS => None,
            Picks::Finished { .. } => Some(HEARTBEAT_FINISHED),
            _ => Some(HEARTBEAT),
        }
    }

    /// The state at rest for a count, with the screen that closed last.
    fn rest(done: usize, last: Option<Last>) -> Picks {
        match last {
            _ if done >= PICK_LEVELS.len() => Picks::Finished { done, last },
            Some(last) => Picks::Closed { done, last },
            None => Picks::Quiet { done },
        }
    }

    /// The state outside a game: the count stays, the wait and the last screen go. The
    /// first screen of the next game then does not match the last screen of this one.
    /// Cards that still show stay: a scan by hand outside a game must find them again, and
    /// close them when they are gone.
    fn away(&self) -> PickState {
        let picks = match &self.picks {
            Picks::Showing { .. } => self.picks.clone(),
            _ => Self::rest(self.done(), None),
        };
        PickState {
            picks,
            guessed: self.guessed,
        }
    }

    /// The new state after `event`, and what the loop does about it. It touches nothing else.
    fn step(&self, event: PickEvent) -> (PickState, PickFx) {
        let mut fx = PickFx::default();
        let mut guessed = self.guessed;
        let picks = match event {
            PickEvent::Tick { due, now } => match &self.picks {
                Picks::Showing { .. } => self.picks.clone(),
                // Nothing is due (the count caught up): the wait ends.
                Picks::Waiting { done, last, .. } if due <= *done => {
                    Self::rest(*done, last.clone())
                }
                Picks::Waiting { since, last, .. }
                    if now.saturating_duration_since(*since) > WAIT_GIVE_UP =>
                {
                    guessed = true;
                    fx.gave_up = true;
                    Self::rest(due, last.clone())
                }
                Picks::Quiet { done } if due > *done => Picks::Waiting {
                    done: *done,
                    since: now,
                    last: None,
                },
                Picks::Closed { done, last } if due > *done => Picks::Waiting {
                    done: *done,
                    since: now,
                    last: Some(last.clone()),
                },
                _ => self.picks.clone(),
            },
            PickEvent::Cards { ids, due } => {
                let (done, last) = match &self.picks {
                    Picks::Showing {
                        done,
                        screen,
                        missed: _,
                        ids: _,
                    } => {
                        // The screen that shows keeps its number, also when the level goes up.
                        let picks = Picks::Showing {
                            done: *done,
                            screen: *screen,
                            ids: ids.to_vec(),
                            missed: 0,
                        };
                        return (PickState { picks, guessed }, fx);
                    }
                    Picks::Quiet { done } => (*done, None),
                    Picks::Waiting { done, last, .. } | Picks::Finished { done, last } => {
                        (*done, last.clone())
                    }
                    Picks::Closed { done, last } => (*done, Some(last.clone())),
                };
                let closed = last.as_ref().map(|(c, n)| (c.as_slice(), *n));
                let screen = offer_screen(closed, ids, done, guessed, due);
                Picks::Showing {
                    done,
                    screen,
                    ids: ids.to_vec(),
                    missed: 0,
                }
            }
            PickEvent::NoCards => match &self.picks {
                Picks::Showing {
                    done,
                    screen,
                    ids,
                    missed,
                } => {
                    // Cards gone: the player picked. Two misses avoid flicker.
                    if *missed + 1 >= 2 {
                        fx.closed = true;
                        Self::rest(count_closed(*done, *screen), Some((ids.clone(), *screen)))
                    } else {
                        Picks::Showing {
                            done: *done,
                            screen: *screen,
                            ids: ids.clone(),
                            missed: missed + 1,
                        }
                    }
                }
                other => other.clone(),
            },
        };
        (PickState { picks, guessed }, fx)
    }
}

/// Pause after a scan: while cards show, 0.6 s, or 0.3 s when the last scan
/// was answered by the band signature (`steady`, see `CARDS_PAUSE_STEADY`).
/// Else 1.2 s while a pick is due (or after the scan hotkey), else the 0.5 s of
/// the idle check. A heartbeat scan then waits there until the next heartbeat.
fn scan_pause(cards: bool, busy: bool, steady: bool) -> Duration {
    if cards {
        if steady {
            CARDS_PAUSE_STEADY
        } else {
            CARDS_PAUSE
        }
    } else if busy {
        Duration::from_millis(1200)
    } else {
        Duration::from_millis(500)
    }
}

/// The number of the pick screen whose cards show now (1..=`MAX_PICKS`).
/// - `closed` is the last screen that closed: its cards and its number. When two
///   or more of these cards come back, the player closed the cards without a
///   pick, or a reroll hid them for two scans. It is the same screen.
/// - Else it is the screen after `done`. After a give-up in this game
///   (`guessed`), the count can be one too high, because the player can open
///   the cards late. The number then stays at or below `due`, the screens due by level.
fn offer_screen(
    closed: Option<(&[i64], usize)>,
    ids: &[i64],
    done: usize,
    guessed: bool,
    due: usize,
) -> usize {
    if let Some((_, screen)) =
        closed.filter(|(cards, _)| ids.iter().filter(|i| cards.contains(i)).count() >= 2)
    {
        return screen;
    }
    let cap = if guessed && due > 0 { due } else { MAX_PICKS };
    (done + 1).min(cap).clamp(1, MAX_PICKS)
}

/// The count after the cards of `screen` closed. A screen that the count has
/// already (cards opened late after a give-up, or cards that came back) does
/// not count again.
fn count_closed(done: usize, screen: usize) -> usize {
    done.max(screen)
}

/// Finds the new presses of the two hotkeys. A press is a key that goes down.
#[derive(Default)]
struct KeyEdges {
    keys: Keys,
    was: (bool, bool),
}

impl KeyEdges {
    /// Feed the key states of one pass. Returns which hotkeys were pushed.
    /// When the hotkeys change, a new key can be down already (the user just
    /// pushed it to bind it). That is no press.
    fn step(&mut self, keys: Keys, now: (bool, bool)) -> (bool, bool) {
        if keys != self.keys {
            self.keys = keys;
            self.was = now;
        }
        let pressed = (now.0 && !self.was.0, now.1 && !self.was.1);
        self.was = now;
        pressed
    }
}

fn key_loop(shared: Arc<Mutex<Shared>>, ctx: egui::Context) {
    let mut edges = KeyEdges::default();
    loop {
        // The Settings page can change the keys at any time.
        let (keys, rebinding) = {
            let s = shared.lock().unwrap();
            (s.keys, s.rebinding)
        };
        let ctrl = win::key_down(0x11);
        let (a, b) = edges.step(
            keys,
            (win::key_down(keys.overlay), win::key_down(keys.scan)),
        );
        let in_game = {
            let mut s = shared.lock().unwrap();
            // While the Settings page waits for a new key, a push is no command.
            if a && !rebinding {
                if ctrl {
                    s.lock_presses += 1
                } else {
                    s.overlay_presses += 1
                }
                ctx.request_repaint();
            }
            if b && !rebinding {
                s.scan_presses += 1;
            }
            s.phase == Phase::InGame
        };
        // Fast in game, slow elsewhere.
        std::thread::sleep(Duration::from_millis(if in_game { 40 } else { 100 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suggest::testkit;

    #[test]
    fn a_refresh_is_off_until_the_button_starts_it() {
        assert!(!Refresh::default().force());
        // Loads without a refresh change nothing.
        assert_eq!(Refresh::default().static_loaded(), Refresh::default());
        assert_eq!(Refresh::default().stats_loaded(), Refresh::default());
        assert!(Refresh::start().force());
    }

    #[test]
    fn a_refresh_ends_when_both_loads_worked_in_any_order() {
        assert!(!Refresh::start().static_loaded().stats_loaded().force());
        assert!(!Refresh::start().stats_loaded().static_loaded().force());
    }

    #[test]
    fn a_refresh_stays_on_while_one_load_keeps_failing() {
        // The static load works, the stats load fails again and again: no event, still forced.
        let r = Refresh::start().static_loaded();
        assert!(r.force());
        let r = Refresh::start().stats_loaded();
        assert!(r.force());
        // The retry that works ends it.
        assert!(!r.static_loaded().force());
    }

    #[test]
    fn a_new_language_during_a_refresh_forces_the_static_data_again() {
        let r = Refresh::start().static_loaded().locale_changed();
        assert!(r.force());
        assert!(!r.static_ok && !r.stats_ok);
        assert!(r.stats_loaded().force());
        assert!(!r.stats_loaded().static_loaded().force());
    }

    #[test]
    fn a_language_change_without_a_refresh_stays_normal() {
        assert!(!Refresh::default().locale_changed().force());
    }

    #[test]
    fn picks_due_follows_level() {
        let at = |level| {
            Live {
                level,
                ..Default::default()
            }
            .picks_due()
        };
        assert_eq!(at(0), 0);
        // The first pick is at level 3, the same as the pick card says.
        assert_eq!(at(1), 0);
        assert_eq!(at(2), 0);
        assert_eq!(at(3), 1);
        assert_eq!(at(6), 1);
        assert_eq!(at(7), 2);
        assert_eq!(at(11), 3);
        assert_eq!(at(18), 4);
    }

    #[test]
    fn scan_waits_for_a_mayhem_game_then_follows_the_pick_state() {
        let ago = |s: u64| Some(Duration::from_secs(s));
        let beat = Some(HEARTBEAT);
        // Outside a Mayhem game with a known level nothing scans.
        assert!(!scan_wanted(false, true, true, true, beat, None));
        // A pick is due, or cards show, or "all game" is on: scan.
        assert!(scan_wanted(true, false, true, false, beat, ago(0)));
        assert!(scan_wanted(true, false, false, true, beat, ago(0)));
        assert!(scan_wanted(true, true, false, false, None, ago(0)));
        // Nothing due: a heartbeat every 1.5 seconds while picks are left.
        assert!(!scan_wanted(
            true,
            false,
            false,
            false,
            beat,
            Some(Duration::from_millis(1400))
        ));
        assert!(scan_wanted(
            true,
            false,
            false,
            false,
            beat,
            Some(Duration::from_millis(1500))
        ));
        assert!(scan_wanted(true, false, false, false, beat, None));
        // After the fourth screen the heartbeat is slow, and it stops after the sixth.
        let slow = Some(HEARTBEAT_FINISHED);
        assert!(!scan_wanted(true, false, false, false, slow, ago(4)));
        assert!(scan_wanted(true, false, false, false, slow, ago(5)));
        assert!(!scan_wanted(true, false, false, false, None, ago(60)));
    }

    #[test]
    fn scan_pause_keeps_the_known_rates() {
        assert_eq!(scan_pause(true, true, false), Duration::from_millis(600));
        assert_eq!(scan_pause(true, false, false), Duration::from_millis(600));
        assert_eq!(scan_pause(false, true, false), Duration::from_millis(1200));
        assert_eq!(scan_pause(false, false, false), Duration::from_millis(500));
    }

    #[test]
    fn the_pause_halves_only_while_cards_show_and_the_band_is_steady() {
        // A scan that the band signature answered: the next one comes in 300 ms.
        assert_eq!(scan_pause(true, true, true), Duration::from_millis(300));
        assert_eq!(scan_pause(true, false, true), Duration::from_millis(300));
        // Without cards, the steady flag changes nothing.
        assert_eq!(scan_pause(false, true, true), Duration::from_millis(1200));
        assert_eq!(scan_pause(false, false, true), Duration::from_millis(500));
        assert_eq!(SIG_REUSE_MAX, Duration::from_secs(10));
    }

    /// A memo of a read made now, for the capture area `crop`.
    fn memo_of(sig: u64, crop: ocr::Crop, overlay: Option<[i32; 4]>) -> BandMemo {
        BandMemo {
            sig,
            crop,
            overlay,
            read_at: Instant::now(),
            lines: Vec::new(),
            dropped: 0,
            matched: Vec::new(),
        }
    }

    #[test]
    fn an_equal_band_reuses_the_last_reading_and_a_changed_one_does_not() {
        let crop = ocr::Crop {
            x: 192,
            y: 130,
            w: 1536,
            h: 712,
        };
        let memo = memo_of(42, crop, None);
        let young = Duration::from_secs(1);
        assert!(memo.answers(42, crop, None, young));
        // A reroll or a pick: another signature, read at once.
        assert!(!memo.answers(43, crop, None, young));
        // The game window moved or changed size: the positions differ.
        assert!(!memo.answers(42, ocr::Crop { x: 200, ..crop }, None, young));
        // The overlay moved over or away from the capture: the dropped lines can differ.
        assert!(!memo.answers(42, crop, Some([0, 0, 100, 100]), young));
        assert!(!memo_of(42, crop, Some([0, 0, 100, 100])).answers(
            42,
            crop,
            Some([0, 0, 120, 100]),
            young
        ));
        assert!(memo_of(42, crop, Some([0, 0, 100, 100])).answers(
            42,
            crop,
            Some([0, 0, 100, 100]),
            young
        ));
    }

    #[test]
    fn a_reading_is_reused_for_ten_seconds_at_most() {
        let crop = ocr::Crop {
            x: 0,
            y: 0,
            w: 1536,
            h: 712,
        };
        let memo = memo_of(7, crop, None);
        assert!(memo.answers(7, crop, None, Duration::from_millis(9_999)));
        assert!(!memo.answers(7, crop, None, SIG_REUSE_MAX));
        assert!(!memo.answers(7, crop, None, Duration::from_secs(60)));
    }

    #[test]
    fn only_a_plain_heartbeat_may_skip_the_read() {
        let ago = |s: u64| Some(Duration::from_secs(s));
        // A heartbeat after a recent read: skip when there are no cards.
        assert!(may_skip_read(false, ago(0)));
        assert!(may_skip_read(false, ago(29)));
        // A pick that is due, an offer, "all game" or the hotkey (must_read): always read.
        assert!(!may_skip_read(true, ago(0)));
        assert!(!may_skip_read(true, ago(29)));
        // The safety: a full read at least every 30 seconds, and at the first heartbeat.
        assert!(!may_skip_read(false, ago(30)));
        assert!(!may_skip_read(false, ago(600)));
        assert!(!may_skip_read(false, None));
    }

    #[test]
    fn without_a_small_capture_the_heartbeat_takes_the_whole_one() {
        // No game window, or a capture that failed.
        assert_eq!(glance(None, &mut CaptureWatch::default()), Glance::Unsure);
    }

    #[test]
    fn reads_window_mode_from_game_cfg() {
        // Shape of a real game.cfg: a blank first line, several sections.
        let cfg = "\n[FloatingText]\nWindowMode=7\n\n[General]\nCfgVersion=16.21.829.8620\nHeight=1080\nWindowMode=2\nWidth=1920\n";
        assert_eq!(parse_window_mode(cfg), Some(2));
        assert_eq!(
            parse_window_mode("[General]\r\nWindowMode = 0\r\n"),
            Some(0)
        );
        assert_eq!(
            parse_window_mode("\u{feff}[general]\nwindowmode=1\n"),
            Some(1)
        );
    }

    #[test]
    fn window_mode_needs_the_general_section() {
        assert_eq!(parse_window_mode(""), None);
        assert_eq!(parse_window_mode("[General]\nHeight=1080\n"), None);
        // The key in another section does not count.
        assert_eq!(
            parse_window_mode("[Other]\nWindowMode=0\n[General]\nHeight=1\n"),
            None
        );
        assert_eq!(parse_window_mode("[General]\nWindowMode=abc\n"), None);
    }

    #[test]
    fn a_finished_game_gets_five_tries_over_two_minutes() {
        assert_eq!(GAME_TRIES.len(), 5);
        // The last try runs after the sum of all pauses: more than two minutes.
        assert!(GAME_TRIES.iter().sum::<Duration>() >= Duration::from_secs(120));
        // The pauses grow, so a late game still has a try.
        assert!(GAME_TRIES.windows(2).all(|w| w[0] < w[1]));
        // The first import waits for a signed-in client for five minutes.
        assert_eq!(IMPORT_PAUSE * IMPORT_TRIES as u32, Duration::from_secs(300));
        assert_eq!(IMPORT_GAMES, 20);
    }

    #[test]
    fn a_hotkey_press_is_a_key_that_goes_down() {
        let keys = Keys {
            overlay: 0x77,
            scan: 0x78,
        };
        let mut e = KeyEdges::default();
        // The first pass learns the keys. F8 is down already: no press.
        assert_eq!(e.step(keys, (true, false)), (false, false));
        // F8 goes up, then down: one press. Held: no second press.
        assert_eq!(e.step(keys, (false, false)), (false, false));
        assert_eq!(e.step(keys, (true, false)), (true, false));
        assert_eq!(e.step(keys, (true, false)), (false, false));
        // The user binds the overlay to F5, and F5 is still down: no press.
        let moved = Keys {
            overlay: 0x74,
            scan: 0x78,
        };
        assert_eq!(e.step(moved, (true, false)), (false, false));
        assert_eq!(e.step(moved, (true, false)), (false, false));
        // Up and down again: both keys give a press.
        assert_eq!(e.step(moved, (false, false)), (false, false));
        assert_eq!(e.step(moved, (true, true)), (true, true));
    }

    #[test]
    fn a_new_message_waits_while_the_last_one_has_just_shown() {
        let ago = |d: Duration| Instant::now().checked_sub(d);
        let mut s = Shared::default();
        s.say("trade accepted".into());
        s.say("build sent".into());
        // The first message shows for 1.5 seconds at least. The second one waits.
        assert_eq!(s.last_action.as_deref(), Some("trade accepted"));
        assert_eq!(s.later.len(), 1);
        assert!(!s.next_toast());
        s.action_at = ago(TOAST_MIN);
        assert!(s.next_toast());
        assert_eq!(s.last_action.as_deref(), Some("build sent"));
        // Nothing waits any more, and the new message has its own 1.5 seconds.
        assert!(!s.next_toast());
        assert!(s.action_at.is_some_and(|t| t.elapsed() < TOAST_MIN));
        // After a pause, a message shows at once.
        s.action_at = ago(Duration::from_secs(10));
        s.say("later".into());
        assert_eq!(
            (s.last_action.as_deref(), s.later.len()),
            (Some("later"), 0)
        );
    }

    #[test]
    fn only_a_few_messages_wait() {
        let mut s = Shared::default();
        for n in 0..10 {
            s.say(format!("message {n}"));
        }
        // The first one shows. The newest `TOAST_QUEUE` of the others wait, in order.
        assert_eq!(s.last_action.as_deref(), Some("message 0"));
        let waiting: Vec<&str> = s.later.iter().map(|(m, _)| m.as_str()).collect();
        assert_eq!(waiting, vec!["message 7", "message 8", "message 9"]);
    }

    #[test]
    fn a_raw_error_goes_with_its_message_and_only_with_it() {
        let ago = |d: Duration| Instant::now().checked_sub(d);
        let mut s = Shared::default();
        s.say_with_detail(
            "swap failed: League didn't allow it".into(),
            Some("http status: 404".into()),
        );
        assert_eq!(s.last_detail.as_deref(), Some("http status: 404"));
        // The next message waits, and it has no raw error. The detail goes with its own message.
        s.say("build sent".into());
        assert_eq!(s.last_detail.as_deref(), Some("http status: 404"));
        s.action_at = ago(TOAST_MIN);
        assert!(s.next_toast());
        assert_eq!(
            (s.last_action.as_deref(), s.last_detail.as_deref()),
            (Some("build sent"), None)
        );
        // A waiting message keeps its detail too.
        s.say_with_detail("trade failed".into(), Some("timeout".into()));
        s.action_at = ago(TOAST_MIN);
        assert!(s.next_toast());
        assert_eq!(
            (s.last_action.as_deref(), s.last_detail.as_deref()),
            (Some("trade failed"), Some("timeout"))
        );
    }

    #[test]
    fn the_game_api_mode_gives_the_queue_only_when_the_client_names_none() {
        // The client is not reached, and the game API says ARAM Mayhem: the Mayhem queue.
        assert_eq!(
            queue_from_mode(Phase::InGame, None, Some("KIWI")),
            Some(MAYHEM_QUEUE)
        );
        assert!(is_mayhem(MAYHEM_QUEUE));
        // Another mode, no answer, or no game: nothing to add.
        assert_eq!(queue_from_mode(Phase::InGame, None, Some("ARAM")), None);
        assert_eq!(queue_from_mode(Phase::InGame, None, None), None);
        assert_eq!(queue_from_mode(Phase::Lobby, None, Some("KIWI")), None);
        // A queue from the client always wins.
        assert_eq!(
            queue_from_mode(Phase::InGame, Some(450), Some("KIWI")),
            Some(450)
        );
    }

    #[test]
    fn the_client_line_of_the_log_names_the_state_and_never_a_password() {
        assert_eq!(
            client_link(true, Some(62671), 0, None, None),
            "League Client: connected on port 62671"
        );
        assert_eq!(
            client_link(true, Some(62671), 4, Some("timeout: global"), Some("KIWI")),
            "League Client: port 62671 does not answer: timeout: global. Game API: a game runs, mode KIWI"
        );
        assert_eq!(
            client_link(false, None, 0, None, None),
            "League Client: no lockfile or no answer"
        );
        // Three misses keep the connection, so the line stays the same: no new log line.
        assert_eq!(
            client_link(true, Some(1), 3, Some("x"), Some("KIWI")),
            client_link(true, Some(1), 0, None, None)
        );
    }

    #[test]
    fn a_note_about_a_missed_pick_ends_with_the_game_and_a_note_about_ocr_stays() {
        let mut s = Shared {
            ocr_note: Some(Key::OcrGaveUp),
            ..Default::default()
        };
        s.end_game();
        assert_eq!(s.ocr_note, None);
        s.ocr_note = Some(Key::OcrUnavailable);
        s.end_game();
        assert_eq!(s.ocr_note, Some(Key::OcrUnavailable));
    }

    #[test]
    fn the_cards_of_a_screen_are_noted_once_and_cleared_at_game_end() {
        let mut s = Shared::default();
        s.note_offered(1, &[10, 11, 12]);
        s.note_offered(2, &[20, 21, 22]);
        // The same cards again: nothing changes.
        s.note_offered(2, &[20, 21, 22]);
        assert_eq!(
            s.offered,
            vec![(1, vec![10, 11, 12]), (2, vec![20, 21, 22])]
        );
        // A new scan of the same screen replaces its entry.
        s.note_offered(1, &[10, 13, 12]);
        assert_eq!(
            s.offered,
            vec![(1, vec![10, 13, 12]), (2, vec![20, 21, 22])]
        );
        s.end_game();
        assert!(s.offered.is_empty());
    }

    // ---- The pick screens as one state.

    fn at(secs: u64, base: Instant) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn a_pick_state_walks_quiet_waiting_showing_closed() {
        let t = Instant::now();
        let s = PickState::default();
        assert_eq!(s.picks, Picks::Quiet { done: 0 });
        // Nothing due: still quiet.
        let (s, fx) = s.step(PickEvent::Tick { due: 0, now: t });
        assert_eq!(s.picks, Picks::Quiet { done: 0 });
        assert_eq!(fx, PickFx::default());
        // Level 3: waiting.
        let (s, _) = s.step(PickEvent::Tick { due: 1, now: t });
        assert!(matches!(s.picks, Picks::Waiting { done: 0, .. }));
        // Two cards: screen 1 shows.
        let (s, _) = s.step(PickEvent::Cards {
            ids: &[1, 2, 3],
            due: 1,
        });
        assert_eq!(s.screen(), Some(1));
        assert!(s.showing());
        // One miss does not close, and a card read resets the miss.
        let (s, fx) = s.step(PickEvent::NoCards);
        assert!(!fx.closed && s.showing());
        let (s, _) = s.step(PickEvent::Cards {
            ids: &[1, 2, 3],
            due: 1,
        });
        let (s, fx) = s.step(PickEvent::NoCards);
        assert!(!fx.closed);
        let (s, fx) = s.step(PickEvent::NoCards);
        assert!(fx.closed);
        assert_eq!(
            s.picks,
            Picks::Closed {
                done: 1,
                last: (vec![1, 2, 3], 1)
            }
        );
        // The same cards come back: the same screen, and the count stays.
        let (s, _) = s.step(PickEvent::Cards {
            ids: &[1, 2, 9],
            due: 1,
        });
        assert_eq!(s.screen(), Some(1));
        assert_eq!(s.done(), 1);
    }

    #[test]
    fn the_wait_gives_up_after_45_seconds_and_the_count_is_a_guess() {
        let t = Instant::now();
        let s = PickState::default();
        let (s, _) = s.step(PickEvent::Tick { due: 1, now: t });
        let (s, fx) = s.step(PickEvent::Tick {
            due: 1,
            now: at(45, t),
        });
        assert!(!fx.gave_up);
        let (s, fx) = s.step(PickEvent::Tick {
            due: 1,
            now: at(46, t),
        });
        assert!(fx.gave_up && s.guessed);
        assert_eq!(s.picks, Picks::Quiet { done: 1 });
        // Nothing is due after the guess: no new wait.
        let (s, fx) = s.step(PickEvent::Tick {
            due: 1,
            now: at(47, t),
        });
        assert_eq!(s.picks, Picks::Quiet { done: 1 });
        assert_eq!(fx, PickFx::default());
    }

    #[test]
    fn a_wait_ends_when_nothing_is_due_any_more() {
        let t = Instant::now();
        let (s, _) = PickState::default().step(PickEvent::Tick { due: 1, now: t });
        let (s, fx) = s.step(PickEvent::Tick {
            due: 0,
            now: at(1, t),
        });
        assert_eq!(s.picks, Picks::Quiet { done: 0 });
        assert_eq!(fx, PickFx::default());
    }

    #[test]
    fn the_last_screen_survives_a_wait_and_the_cards_keep_their_number() {
        let t = Instant::now();
        let mut s = PickState::default();
        for ev in [
            PickEvent::Cards {
                ids: &[1, 2, 3],
                due: 1,
            },
            PickEvent::NoCards,
            PickEvent::NoCards,
            PickEvent::Tick { due: 2, now: t },
        ] {
            s = s.step(ev).0;
        }
        assert!(matches!(
            s.picks,
            Picks::Waiting {
                done: 1,
                last: Some(_),
                ..
            }
        ));
        // The old cards come back while the next screen is due: still screen 1.
        let (s, _) = s.step(PickEvent::Cards {
            ids: &[1, 2, 3],
            due: 2,
        });
        assert_eq!(s.screen(), Some(1));
        // Other cards are the next screen.
        let mut s = s;
        s = s.step(PickEvent::NoCards).0;
        s = s.step(PickEvent::NoCards).0;
        let (s, _) = s.step(PickEvent::Cards {
            ids: &[4, 5, 6],
            due: 2,
        });
        assert_eq!(s.screen(), Some(2));
    }

    #[test]
    fn the_fourth_screen_finishes_the_picks_and_the_heartbeat_slows_down() {
        let mut g = Game::default();
        for (level, ids) in [(3, [1, 2, 3]), (7, [4, 5, 6]), (11, [7, 8, 9])] {
            g.level = level;
            g.pick(ids);
            assert_eq!(g.state.heartbeat(), Some(HEARTBEAT));
        }
        g.level = 15;
        g.pick([10, 11, 12]);
        assert!(matches!(g.state.picks, Picks::Finished { done: 4, .. }));
        assert_eq!(g.state.heartbeat(), Some(Duration::from_secs(5)));
        // Cards come back after the fourth screen: still screen 4, still finished.
        assert_eq!(g.pick([10, 11, 12]), 4);
        assert!(matches!(g.state.picks, Picks::Finished { done: 4, .. }));
        // The count was wrong: other cards are a fifth screen, and the full read stays on.
        assert_eq!(g.pick([20, 21, 22]), 5);
        assert_eq!(g.done(), 5);
        assert_eq!(g.state.heartbeat(), Some(HEARTBEAT_FINISHED));
        // After the sixth the heartbeat stops.
        g.pick([23, 24, 25]);
        assert_eq!(g.done(), 6);
        assert_eq!(g.state.heartbeat(), None);
    }

    #[test]
    fn a_give_up_at_the_last_level_finishes_the_picks() {
        let mut g = Game {
            level: 15,
            ..Default::default()
        };
        g.wait();
        assert!(matches!(g.state.picks, Picks::Finished { done: 4, .. }));
        assert!(g.state.guessed);
    }

    #[test]
    fn leaving_the_game_keeps_the_count_and_forgets_the_last_screen() {
        let mut g = Game {
            level: 3,
            ..Default::default()
        };
        g.pick([1, 2, 3]);
        g.level = 7;
        g.tick();
        let away = g.state.away();
        assert_eq!(away.picks, Picks::Quiet { done: 1 });
        // The same cards in the next game are a new screen, not the one that closed.
        let (s, _) = away.step(PickEvent::Cards {
            ids: &[1, 2, 3],
            due: 2,
        });
        assert_eq!(s.screen(), Some(2));
    }

    #[test]
    fn cards_that_show_survive_leaving_the_game_so_a_scan_by_hand_can_close_them() {
        let (s, _) = PickState::default().step(PickEvent::Cards {
            ids: &[1, 2, 3],
            due: 0,
        });
        let away = s.away();
        assert!(away.showing());
        // Two scans by hand without cards close the screen, as in a game.
        let (s, _) = away.step(PickEvent::NoCards);
        let (s, fx) = s.step(PickEvent::NoCards);
        assert!(fx.closed);
        assert_eq!(s.done(), 1);
        assert!(!s.showing());
    }

    #[test]
    fn the_thread_resets_once_per_game_and_clears_the_shared_part() {
        let mut shared = Shared {
            picks_done: 3,
            picks_gen: 0,
            offer: Some(Offer {
                cards: Vec::new(),
                screen: 3,
                geometry: None,
            }),
            ..Default::default()
        };
        let mut seen = 0;
        // Same game: nothing happens.
        assert!(!shared.sync_picks(&mut seen));
        assert_eq!(shared.picks_done_now(), 3);
        shared.end_game();
        assert!(shared.offer.is_none());
        assert!(shared.scan_is_stale(seen));
        assert_eq!(shared.picks_done_now(), 0);
        assert!(shared.sync_picks(&mut seen));
        assert!(!shared.scan_is_stale(seen));
        assert_eq!((shared.picks_done, shared.picks_gen), (0, 1));
        assert!(shared.offer.is_none());
        // Two games end before the thread looks: one reset, and the number catches up.
        shared.end_game();
        shared.end_game();
        assert!(shared.sync_picks(&mut seen));
        assert_eq!(seen, 3);
        assert!(!shared.sync_picks(&mut seen));
    }

    // ---- Stats of the own champion: retries and the text of the window.

    /// Shared state with a stats index and this own champion.
    fn with_stats(mine: Option<i64>) -> Shared {
        Shared {
            stats: Some(Arc::new(Stats::of_champions(HashMap::new()))),
            my_champion: mine,
            ..Default::default()
        }
    }

    fn ago(d: Duration) -> Instant {
        Instant::now().checked_sub(d).unwrap()
    }

    #[test]
    fn no_stats_means_a_recent_failure_and_no_details() {
        let mut s = with_stats(Some(74));
        assert_eq!(s.no_stats(74), None);
        // A failed try: the window says that Hexsight tries again.
        s.failed.insert(74, (Instant::now(), NoStats::Transient));
        assert_eq!(s.no_stats(74), Some(NoStats::Transient));
        // After the pause a new try runs. The text stays: no "Loading" once a minute
        // while the network is down.
        s.failed.insert(74, (ago(STATS_RETRY), NoStats::Transient));
        assert!(s.wants_fetch(74));
        assert_eq!(s.no_stats(74), Some(NoStats::Transient));
        // A missing champion stays missing until the next stats index. The age is the pause
        // and not an hour: a PC that started less than an hour ago has no such instant.
        s.failed.insert(74, (ago(STATS_RETRY), NoStats::Missing));
        assert!(!s.wants_fetch(74));
        assert_eq!(s.no_stats(74), Some(NoStats::Missing));
        // Old details from before a refresh still show, so nothing is missing.
        s.old_details.insert(74, Arc::new(ChampStats::default()));
        assert_eq!(s.no_stats(74), None);
    }

    #[test]
    fn the_own_champion_loads_first_and_again_after_the_pause() {
        let mut s = with_stats(Some(74));
        let mut queue = VecDeque::from([5, 74, 6]);
        assert_eq!(s.next_fetch(&mut queue), Some(74));
        // The own champion left the queue. The others follow in order.
        assert_eq!(queue, VecDeque::from([5, 6]));
        // A failed try waits for `STATS_RETRY`. The bench champions go on meanwhile.
        s.failed.insert(74, (Instant::now(), NoStats::Transient));
        assert_eq!(s.next_fetch(&mut queue), Some(5));
        s.failed.insert(74, (ago(STATS_RETRY), NoStats::Transient));
        assert_eq!(s.next_fetch(&mut queue), Some(74));
        // A missing champion and a champion with details need no fetch, so they leave the queue.
        s.failed.insert(74, (ago(STATS_RETRY), NoStats::Missing));
        s.details.insert(6, Arc::new(ChampStats::default()));
        assert_eq!(s.next_fetch(&mut queue), None);
        assert!(queue.is_empty());
    }

    #[test]
    fn requests_wait_for_the_stats_index() {
        let mut s = Shared {
            my_champion: Some(74),
            ..Default::default()
        };
        let mut queue = VecDeque::from([5]);
        assert_eq!(s.next_fetch(&mut queue), None);
        assert_eq!(queue, VecDeque::from([5]));
        s.stats = Some(Arc::new(Stats::of_champions(HashMap::new())));
        assert_eq!(s.next_fetch(&mut queue), Some(74));
        // The own champion stays first until its try has a result.
        assert_eq!(s.next_fetch(&mut queue), Some(74));
        let index = s.stats.clone().unwrap();
        assert!(s.store_fetch(&index, 74, Ok(ChampStats::default())));
        assert_eq!(s.next_fetch(&mut queue), Some(5));
    }

    #[test]
    fn a_result_from_an_old_index_is_dropped_without_a_mark() {
        let mut s = with_stats(Some(74));
        let old = s.stats.clone().unwrap();
        // The stats refresh replaces the index during the download.
        s.stats = Some(Arc::new(Stats::of_champions(HashMap::new())));
        assert!(!s.store_fetch(&old, 74, Err(NoStats::Transient)));
        assert!(!s.store_fetch(&old, 5, Ok(ChampStats::default())));
        assert!(s.failed.is_empty() && s.details.is_empty());
        // The champion is still wanted, so the fetch thread asks again with the new index.
        let mut queue = VecDeque::from([5]);
        assert_eq!(s.next_fetch(&mut queue), Some(74));
        let new = s.stats.clone().unwrap();
        assert!(s.store_fetch(&new, 74, Err(NoStats::Transient)));
        assert_eq!(s.next_fetch(&mut queue), Some(5));
    }

    // ---- The saved files show first, and the load of the index follows.

    const V1: &str = "data/16.23-20261209-679f8ff296a6";
    const V2: &str = "data/16.24-20261225-eb63a9af5022";

    fn index(path: &str) -> Stats {
        Stats::of_champions(HashMap::new()).with_data_path(path)
    }

    /// The saved index of `V1`. The own champion 74 and the bench champion 5 have a saved
    /// file, the bench champion 6 has none.
    fn early_start(want: &Sender<i64>) -> Shared {
        let mut s = Shared {
            my_champion: Some(74),
            ..Default::default()
        };
        s.store_early_stats(index(V1), want);
        let mut queue = VecDeque::from([5, 6]);
        let from = s.stats.clone().unwrap();
        for (id, saved) in [(74, true), (5, true), (6, false)] {
            assert_eq!(s.next_fetch(&mut queue), Some(id));
            assert!(s.store_early_fetch(&from, id, saved.then(ChampStats::default)));
        }
        // Nothing is asked twice, also when the poll thread asks for the champion again.
        queue.extend([74, 5, 6]);
        assert_eq!(s.next_fetch(&mut queue), None);
        s
    }

    #[test]
    fn a_champion_without_a_saved_file_waits_for_the_index_without_a_mark() {
        let (want, asked) = channel();
        let mut s = early_start(&want);
        assert!(s.failed.is_empty() && s.no_stats(6).is_none());
        assert!(s.details.contains_key(&74) && s.details.contains_key(&5));
        // The own champion too: no request goes out for it before the index loads.
        s.my_champion = Some(6);
        assert_eq!(s.next_fetch(&mut VecDeque::new()), None);
        assert_eq!(asked.try_iter().collect::<Vec<_>>(), vec![74]);
    }

    #[test]
    fn the_same_version_keeps_the_details_and_loads_only_what_is_missing() {
        let (want, asked) = channel();
        let mut s = early_start(&want);
        asked.try_iter().for_each(drop);
        s.store_stats(Arc::new(index(V1)), &want);
        assert!(s.early.is_none() && s.old_details.is_empty());
        assert!(s.details.contains_key(&74) && s.details.contains_key(&5));
        let mut queue: VecDeque<i64> = asked.try_iter().collect();
        assert_eq!(s.next_fetch(&mut queue), Some(6));
        assert!(!s.wants_fetch(74) && !s.wants_fetch(5));
    }

    #[test]
    fn a_new_version_replaces_every_champion_and_the_old_ones_show_until_then() {
        let (want, asked) = channel();
        let mut s = early_start(&want);
        asked.try_iter().for_each(drop);
        let old = s.stats.clone().unwrap();
        s.shop_sets = ShopSets::Written(74);
        s.store_stats(Arc::new(index(V2)), &want);
        assert!(s.details.is_empty());
        assert!(s.old_details.contains_key(&74) && s.old_details.contains_key(&5));
        // A read of a saved file that ends now belongs to the old index.
        assert!(!s.store_early_fetch(&old, 74, Some(ChampStats::default())));
        assert!(s.details.is_empty());
        let mut queue: VecDeque<i64> = asked.try_iter().collect();
        let new = s.stats.clone().unwrap();
        for id in [74, 5, 6] {
            assert_eq!(s.next_fetch(&mut queue), Some(id));
            assert!(s.store_fetch(&new, id, Ok(ChampStats::default())));
        }
        assert!(s.old_details.is_empty() && s.details.len() == 3);
        // The item sets came from the old details, so the window writes them again.
        assert_eq!(s.shop_sets, ShopSets::None);
    }

    #[test]
    fn a_failed_load_of_the_index_leaves_the_saved_data_in_place() {
        let (want, _asked) = channel();
        let mut s = early_start(&want);
        // The error arm of `data_loop` sets only the error.
        s.error = Some(LoadError::Download(Key::FileAramkitIndex));
        assert!(s.stats.is_some() && s.early.is_some() && s.details.len() == 2);
        s.store_stats(Arc::new(index(V1)), &want);
        assert!(s.error.is_none() && s.details.len() == 2);
    }

    #[test]
    fn a_refresh_of_a_source_without_versions_loads_the_details_again() {
        let (want, _asked) = channel();
        let mut s = with_stats(Some(74));
        s.details.insert(74, Arc::new(ChampStats::default()));
        s.store_stats(Arc::new(Stats::of_champions(HashMap::new())), &want);
        assert!(s.wants_fetch(74) && s.old_details.contains_key(&74));
    }

    #[test]
    fn newer_stats_ask_for_the_item_sets_of_their_champion_only() {
        let asked = ShopSets::None.ask(74);
        assert_eq!(asked.outdated(74), ShopSets::None);
        assert_eq!(asked.outdated(5), asked);
        assert_eq!(ShopSets::Written(5).outdated(74), ShopSets::Written(5));
        assert_eq!(ShopSets::Cleared.outdated(74), ShopSets::Cleared);
    }

    #[test]
    fn a_load_that_works_lets_the_own_champion_try_again_at_once() {
        let mut s = with_stats(Some(74));
        let index = s.stats.clone().unwrap();
        assert!(s.store_fetch(&index, 74, Err(NoStats::Transient)));
        assert_eq!(s.no_stats(74), Some(NoStats::Transient));
        assert!(!s.wants_fetch(74));
        // A bench champion loads: the network can be back.
        assert!(s.store_fetch(&index, 5, Ok(ChampStats::default())));
        assert!(s.wants_fetch(74));
        assert_eq!(s.no_stats(74), None);
        // A missing own champion stays missing.
        assert!(s.store_fetch(&index, 74, Err(NoStats::Missing)));
        assert!(s.store_fetch(&index, 6, Ok(ChampStats::default())));
        assert_eq!(s.no_stats(74), Some(NoStats::Missing));
        // Its own details clear its mark and the old details.
        s.old_details.insert(74, Arc::new(ChampStats::default()));
        assert!(s.store_fetch(&index, 74, Ok(ChampStats::default())));
        assert!(s.failed.is_empty() && s.old_details.is_empty() && s.details.contains_key(&74));
    }

    #[test]
    fn the_own_stats_wait_only_until_they_show_for_the_first_time() {
        assert!(!with_stats(None).own_stats_wait(), "no own champion");
        let mut s = with_stats(Some(74));
        s.stats = None;
        assert!(s.own_stats_wait(), "before the index");
        s.stats = with_stats(None).stats;
        assert!(s.own_stats_wait(), "before the file");
        let index = s.stats.clone().unwrap();
        assert!(s.store_fetch(&index, 74, Err(NoStats::Transient)));
        assert!(s.own_stats_wait(), "a failed file is no file");
        assert!(s.store_fetch(&index, 74, Ok(ChampStats::default())));
        assert!(!s.own_stats_wait());
        // A refresh of the index keeps the old details on the screen.
        s.old_details = std::mem::take(&mut s.details);
        assert!(!s.own_stats_wait());
        // Another champion is new.
        s.my_champion = Some(5);
        assert!(s.own_stats_wait());
    }

    #[test]
    fn another_champion_that_failed_tries_again_a_few_times() {
        let mut s = with_stats(Some(74));
        let index = s.stats.clone().unwrap();
        let (mut again, mut now) = (Again::default(), Instant::now());
        for pause in FETCH_AGAIN {
            assert!(pause < STATS_RETRY.as_secs());
            assert!(s.store_fetch(&index, 5, Err(NoStats::Transient)));
            assert!(!s.wants_fetch(5));
            again.result(5, true, now);
            let at = now + Duration::from_secs(pause);
            assert!(again.due(at - Duration::from_millis(1)).is_empty());
            assert_eq!(again.due(at), [5]);
            assert!(again.due(at).is_empty(), "one try for each pause");
            s.end_pause(5);
            assert!(s.wants_fetch(5));
            now = at;
        }
        // The last try failed: the champion waits for a new request, which starts from the front.
        again.result(5, true, now);
        assert!(again.due.is_empty() && again.tries.is_empty());
        // A load that works, a missing file and the own champion need no try here.
        again.result(5, true, now);
        again.result(5, false, now + Duration::from_secs(5));
        assert!(again.tries.is_empty());
        s.failed.insert(6, (now, NoStats::Missing));
        s.end_pause(6);
        assert_eq!(s.no_stats(6), Some(NoStats::Missing));
    }

    #[test]
    fn the_champ_select_champion_stays_for_its_game() {
        // Champ select sets it, and a swap changes it. A pass without an answer keeps it.
        let mut picked = keep_picked(Phase::ChampSelect, Some(74), None);
        assert_eq!(picked, Some(74));
        picked = keep_picked(Phase::ChampSelect, Some(6), picked);
        assert_eq!(picked, Some(6));
        picked = keep_picked(Phase::ChampSelect, None, picked);
        assert_eq!(picked, Some(6));
        // The game keeps it, also while the client restarts.
        picked = keep_picked(Phase::InGame, None, picked);
        picked = keep_picked(Phase::Offline, None, picked);
        assert_eq!(picked, Some(6));
        // After the game, and in a lobby, it is gone.
        for phase in [Phase::PostGame, Phase::Lobby, Phase::Idle] {
            assert_eq!(keep_picked(phase, None, Some(6)), None);
        }
        // A game without a champ select (Hexsight started during it) has none.
        assert_eq!(keep_picked(Phase::InGame, None, None), None);
    }

    #[test]
    fn a_session_without_a_champion_clears_the_champion() {
        // The player has no champion yet (champion 0): none is picked, even with one in memory.
        assert_eq!(keep_picked(Phase::ChampSelect, Some(0), None), None);
        assert_eq!(keep_picked(Phase::ChampSelect, Some(0), Some(76)), None);
    }

    #[test]
    fn a_new_champ_select_forgets_the_champion_of_the_game_before() {
        // The last game was Swain (50). The lobby forgets the picked champion, and champ select starts.
        let swain = Some(50);
        // The first pass of the champ select: the session may not answer yet. The old champion goes at once.
        assert_eq!(
            next_champion(Phase::ChampSelect, true, false, None, swain),
            None
        );
        // The session answers in the same pass, with no champion.
        assert_eq!(
            next_champion(Phase::ChampSelect, true, true, None, swain),
            None
        );
        // The session answers with champion 0: none, and it stays none on the next passes.
        assert_eq!(
            next_champion(Phase::ChampSelect, false, true, None, swain),
            None
        );
        assert_eq!(
            next_champion(Phase::ChampSelect, false, true, None, None),
            None
        );
        // One failed read in the middle of the champ select keeps what is there.
        assert_eq!(
            next_champion(Phase::ChampSelect, false, false, None, Some(51)),
            Some(51)
        );
        // The player picks Camille (164): the new champion shows.
        assert_eq!(
            next_champion(Phase::ChampSelect, false, true, Some(164), None),
            Some(164)
        );
        assert_eq!(
            next_champion(Phase::ChampSelect, true, true, Some(164), swain),
            Some(164)
        );
        // Outside the champ select the last champion stays (the result card of the game, the live game).
        for phase in [
            Phase::InGame,
            Phase::PostGame,
            Phase::Lobby,
            Phase::Idle,
            Phase::Offline,
        ] {
            assert_eq!(
                next_champion(phase, false, false, None, swain),
                swain,
                "{phase:?}"
            );
        }
        assert_eq!(
            next_champion(Phase::InGame, false, false, Some(7), swain),
            Some(7)
        );
    }

    #[test]
    fn a_failed_session_read_keeps_the_queue_and_a_real_value_replaces_it() {
        // Each phase with a game: a failed read keeps the queue, a real value replaces it, and a first failed read stays unknown.
        for phase in [Phase::Lobby, Phase::ChampSelect, Phase::InGame] {
            assert_eq!(next_queue(phase, None, Some(420)), Some(420), "{phase:?}");
            assert_eq!(
                next_queue(phase, Some(2400), Some(420)),
                Some(2400),
                "{phase:?}"
            );
            assert_eq!(next_queue(phase, Some(2400), None), Some(2400), "{phase:?}");
            assert_eq!(next_queue(phase, None, None), None, "{phase:?}");
        }
    }

    #[test]
    fn the_queue_of_a_game_stays_through_the_end_of_the_game_and_goes_with_the_idle_client() {
        // A Ranked game ends: the end-of-game phase reads no session, and the window still knows the queue.
        // Else the result card waits for a result that never comes (only a Mayhem game is saved).
        let mut queue = next_queue(Phase::InGame, Some(420), None);
        queue = next_queue(Phase::PostGame, None, queue);
        assert_eq!(queue, Some(420));
        assert!(!is_mayhem(queue.unwrap()));
        // The end of a game that Hexsight did not see has no queue to keep.
        assert_eq!(next_queue(Phase::PostGame, None, None), None);
        // A client with no game (idle, closed) forgets the queue, whatever it holds or reads.
        for phase in [Phase::Idle, Phase::Offline] {
            assert_eq!(next_queue(phase, None, Some(420)), None, "{phase:?}");
            assert_eq!(next_queue(phase, Some(420), Some(420)), None, "{phase:?}");
        }
    }

    #[test]
    fn the_offered_champions_are_asked_for_only_in_the_first_step_of_a_mayhem_champ_select() {
        assert!(wants_choices(0, Some(2400)));
        assert!(wants_choices(0, Some(3270)));
        // A champion is picked: no request.
        assert!(!wants_choices(164, Some(2400)));
        // Another queue (draft, normal ARAM) has no such step: no extra request.
        assert!(!wants_choices(0, Some(450)));
        assert!(!wants_choices(0, Some(420)));
        assert!(!wants_choices(0, None));
    }

    #[test]
    fn the_retry_pauses_are_short_enough_for_a_game() {
        assert_eq!(STATS_RETRY, Duration::from_secs(60));
        // The own champion is looked at much more often than it is tried.
        assert!(FETCH_TICK * 10 <= STATS_RETRY);
    }

    /// The pick screens of `ocr_loop` without a screen: the level, the wait that
    /// gives up, and cards that show and close. It runs the same `PickState`.
    struct Game {
        level: i64,
        state: PickState,
        t0: Instant,
        offset: Duration,
    }

    impl Default for Game {
        fn default() -> Self {
            Game {
                level: 0,
                state: PickState::default(),
                t0: Instant::now(),
                offset: Duration::ZERO,
            }
        }
    }

    impl Game {
        fn due(&self) -> usize {
            Live {
                level: self.level,
                ..Default::default()
            }
            .picks_due()
        }

        fn done(&self) -> usize {
            self.state.done()
        }

        fn tick(&mut self) -> PickFx {
            let (next, fx) = self.state.step(PickEvent::Tick {
                due: self.due(),
                now: self.t0 + self.offset,
            });
            self.state = next;
            fx
        }

        /// `WAIT_GIVE_UP` passes without cards.
        fn wait(&mut self) {
            self.tick();
            self.offset += WAIT_GIVE_UP + Duration::from_secs(1);
            self.tick();
        }

        /// A scan reads these cards. Returns the screen number.
        fn show(&mut self, ids: [i64; 3]) -> usize {
            self.tick();
            let (next, _) = self.state.step(PickEvent::Cards {
                ids: &ids,
                due: self.due(),
            });
            self.state = next;
            self.state.screen().unwrap()
        }

        /// Two scans without cards.
        fn close(&mut self) {
            for _ in 0..2 {
                let (next, _) = self.state.step(PickEvent::NoCards);
                self.state = next;
            }
        }

        /// The cards show, then close. Returns the screen number.
        fn pick(&mut self, ids: [i64; 3]) -> usize {
            let screen = self.show(ids);
            self.close();
            screen
        }
    }

    #[test]
    fn a_normal_game_counts_four_screens() {
        let mut g = Game::default();
        let mut screens = Vec::new();
        for (level, ids) in [
            (3, [1, 2, 3]),
            (7, [4, 5, 6]),
            (11, [7, 8, 9]),
            (15, [10, 11, 12]),
        ] {
            g.level = level;
            screens.push(g.pick(ids));
        }
        assert_eq!(screens, vec![1, 2, 3, 4]);
        assert_eq!(g.done(), 4);
    }

    #[test]
    fn cards_opened_late_after_the_give_up_are_the_screen_that_was_given_up() {
        // The games of 24 October: at level 7 the cards open after 53 s, the wait gave up at 45 s.
        let mut g = Game {
            level: 3,
            ..Default::default()
        };
        assert_eq!(g.pick([1, 2, 3]), 1);
        g.level = 7;
        g.wait();
        assert_eq!(g.done(), 2);
        assert_eq!(g.pick([4, 5, 6]), 2);
        // The late screen does not count again.
        assert_eq!(g.done(), 2);
        g.level = 11;
        assert_eq!(g.pick([7, 8, 9]), 3);
        g.level = 15;
        assert_eq!(g.pick([10, 11, 12]), 4);
        assert_eq!(g.done(), 4);
    }

    #[test]
    fn a_screen_that_nobody_saw_still_moves_the_count() {
        let mut g = Game {
            level: 3,
            ..Default::default()
        };
        g.pick([1, 2, 3]);
        // Picked fast at level 7: no scan saw the cards.
        g.level = 7;
        g.wait();
        g.level = 11;
        assert_eq!(g.pick([7, 8, 9]), 3);
        g.level = 15;
        g.wait();
        assert_eq!(g.done(), 4);
    }

    #[test]
    fn cards_that_come_back_keep_their_screen() {
        // A reroll hides the cards for two scans. They come back with one new card.
        let mut g = Game {
            level: 3,
            ..Default::default()
        };
        g.pick([1, 2, 3]);
        g.level = 7;
        assert_eq!(g.pick([4, 5, 6]), 2);
        assert_eq!(g.pick([4, 5, 13]), 2);
        assert_eq!(g.done(), 2);
        g.level = 11;
        assert_eq!(g.pick([7, 8, 9]), 3);
        // The same after a give-up: the late cards come back as the same screen.
        let mut g = Game {
            level: 3,
            ..Default::default()
        };
        g.pick([1, 2, 3]);
        g.level = 7;
        g.wait();
        assert_eq!(g.pick([4, 5, 6]), 2);
        assert_eq!(g.pick([4, 5, 6]), 2);
        assert_eq!(g.done(), 2);
        g.level = 11;
        assert_eq!(g.pick([7, 8, 9]), 3);
    }

    #[test]
    fn a_screen_keeps_its_number_while_the_level_goes_up() {
        let mut g = Game {
            level: 3,
            ..Default::default()
        };
        g.pick([1, 2, 3]);
        g.level = 7;
        g.wait();
        g.level = 10;
        assert_eq!(g.show([4, 5, 6]), 2);
        g.level = 11;
        assert_eq!(g.show([4, 5, 6]), 2);
        g.close();
        assert_eq!(g.done(), 2);
    }

    #[test]
    fn cards_of_level_7_opened_at_level_11_cost_one_screen() {
        // Two screens wait at level 11. The first gets the next number, the
        // second the number of the level. The count is right again after them.
        let mut g = Game {
            level: 3,
            ..Default::default()
        };
        g.pick([1, 2, 3]);
        g.level = 7;
        g.wait();
        g.level = 11;
        assert_eq!(g.pick([4, 5, 6]), 3);
        assert_eq!(g.pick([7, 8, 9]), 3);
        assert_eq!(g.done(), 3);
        g.level = 15;
        assert_eq!(g.pick([10, 11, 12]), 4);
    }

    #[test]
    fn extra_screens_count_as_before_until_a_give_up() {
        // A screen at level 9 (a Headliner can add one): a game without a give-up counts it.
        let mut g = Game::default();
        let mut screens = Vec::new();
        for (level, ids) in [
            (3, [1, 2, 3]),
            (7, [4, 5, 6]),
            (9, [20, 21, 22]),
            (11, [7, 8, 9]),
            (15, [10, 11, 12]),
        ] {
            g.level = level;
            screens.push(g.pick(ids));
        }
        assert_eq!(screens, vec![1, 2, 3, 4, 5]);
        // After a give-up the count is a guess: the extra screen shares the number of the level.
        let mut g = Game {
            level: 3,
            ..Default::default()
        };
        g.pick([1, 2, 3]);
        g.level = 7;
        g.wait();
        g.level = 9;
        assert_eq!(g.pick([20, 21, 22]), 2);
        g.level = 11;
        assert_eq!(g.pick([7, 8, 9]), 3);
    }

    #[test]
    fn a_late_start_counts_the_screens_before_it() {
        // Hexsight starts at level 12. The level 11 cards still wait and open late.
        let mut g = Game {
            level: 12,
            ..Default::default()
        };
        g.wait();
        assert_eq!(g.done(), 3);
        assert_eq!(g.pick([7, 8, 9]), 3);
        g.level = 15;
        assert_eq!(g.pick([10, 11, 12]), 4);
    }

    #[test]
    fn offer_screen_edges() {
        let ids = [1, 2, 3];
        // No level from the game (due 0): no cap, the screen after the count.
        assert_eq!(offer_screen(None, &ids, 2, true, 0), 3);
        assert_eq!(offer_screen(None, &ids, 0, false, 0), 1);
        // One card in common is a new screen, not cards that came back.
        assert_eq!(offer_screen(Some((&[1, 8, 9], 2)), &ids, 2, false, 3), 3);
        assert_eq!(offer_screen(Some((&[1, 2, 9], 2)), &ids, 2, false, 3), 2);
        // Never more than `MAX_PICKS`.
        assert_eq!(offer_screen(None, &ids, MAX_PICKS, false, 4), MAX_PICKS);
        assert_eq!(count_closed(MAX_PICKS, MAX_PICKS), MAX_PICKS);
    }

    #[test]
    fn the_fix_reports_what_the_client_took_and_what_game_cfg_says_after() {
        let ok: Result<(), String> = Ok(());
        // Borderless in the file: done. Another mode: the client took it, but the file did not follow.
        assert_eq!(fix_outcome(&ok, Some(2)), FixOutcome::Done);
        assert_eq!(fix_outcome(&ok, Some(0)), FixOutcome::Still);
        assert_eq!(fix_outcome(&ok, Some(1)), FixOutcome::Still);
        // The file cannot be read: sent, not confirmed.
        assert_eq!(fix_outcome(&ok, None), FixOutcome::Sent);
        // A refused call is a failure whatever the file says (it may still hold an old Borderless).
        for raw in [
            crate::lcu::NOT_CONNECTED,
            "http status: 400",
            "timeout: global",
        ] {
            assert_eq!(
                fix_outcome(&Err(raw.to_string()), Some(2)),
                FixOutcome::Failed,
                "{raw}"
            );
        }
    }

    #[test]
    fn the_mode_after_a_save_is_read_from_the_file_again() {
        let dir = testkit::temp_dir("fix");
        std::fs::create_dir_all(dir.join("Config")).unwrap();
        std::fs::write(
            dir.join("Config").join("game.cfg"),
            "[General]
WindowMode=2
",
        )
        .unwrap();
        assert_eq!(mode_after_save(&dir), Some(2));
        // No file: nothing to confirm.
        std::fs::remove_file(dir.join("Config").join("game.cfg")).unwrap();
        assert_eq!(mode_after_save(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- The suggestions: the player list, the advice, and the end of the game.

    #[test]
    fn the_roster_is_asked_every_four_seconds_and_at_once_after_a_purchase() {
        let secs = |s: u64| Some(Duration::from_secs(s));
        // The first pass of a game asks.
        assert!(roster_due(true, None, None, Some(500), false));
        // After it, every four seconds.
        assert!(!roster_due(true, secs(3), Some(500), Some(520), false));
        assert!(roster_due(true, secs(4), Some(500), Some(520), false));
        // A fall of 100 gold or more between two passes is a purchase: ask at once. A 150-gold part
        // counts, also with some gold that came in during the pass.
        assert!(roster_due(true, secs(1), Some(1300), Some(1200), false));
        assert!(!roster_due(true, secs(1), Some(1300), Some(1201), false));
        assert!(roster_due(
            true,
            secs(1),
            Some(1000),
            Some(1000 - 150 + 3),
            false
        ));
        // Gold that rises, or gold that is not known, is no purchase.
        assert!(!roster_due(true, secs(1), Some(100), Some(900), false));
        assert!(!roster_due(true, secs(1), None, Some(10), false));
        assert!(!roster_due(true, secs(1), Some(1000), None, false));
    }

    #[test]
    fn the_roster_is_asked_each_second_while_dead_or_right_after_a_purchase() {
        let secs = |s: u64| Some(Duration::from_secs(s));
        let ms = |m: u64| Some(Duration::from_millis(m));
        // Fast: each pass of a game, about one second apart. A pass a bit early still asks.
        assert!(roster_due(true, secs(1), Some(500), Some(520), true));
        assert!(roster_due(true, ms(950), Some(500), Some(520), true));
        assert!(!roster_due(true, ms(500), Some(500), Some(520), true));
        assert!(!roster_due(true, secs(1), Some(500), Some(520), false));
        // Off is off, fast or not.
        assert!(!roster_due(false, secs(60), Some(500), Some(520), true));
        // Fast while the last list says dead, and for ten seconds after a purchase.
        assert!(roster_fast(true, None));
        assert!(roster_fast(false, secs(0)));
        assert!(roster_fast(false, secs(9)));
        assert!(!roster_fast(false, secs(10)));
        assert!(!roster_fast(false, None));
        // A purchase is a fall of gold, not a rise.
        assert!(bought(Some(900), Some(750)));
        assert!(!bought(Some(750), Some(900)));
        assert!(!bought(None, Some(10)));
    }

    #[test]
    fn no_roster_is_asked_when_the_suggestions_are_off() {
        // With every suggestion setting off, no pass asks, whatever the time and the gold say.
        for since in [None, Some(Duration::from_secs(60))] {
            assert!(!roster_due(false, since, Some(2000), Some(10), false));
        }
        assert!(!suggest_runs(Phase::InGame, Some(2400), false));
    }

    #[test]
    fn suggestions_run_only_in_a_mayhem_game() {
        for queue in [2400, 2401, 2403, 2405, 2410, 2450, 3240, 3270, 3280] {
            assert!(suggest_runs(Phase::InGame, Some(queue), true), "{queue}");
        }
        // Another queue, an unknown queue, and the other phases.
        assert!(!suggest_runs(Phase::InGame, Some(450), true));
        assert!(!suggest_runs(Phase::InGame, None, true));
        for phase in [
            Phase::Offline,
            Phase::Idle,
            Phase::Lobby,
            Phase::ChampSelect,
            Phase::PostGame,
        ] {
            assert!(!suggest_runs(phase, Some(2400), true), "{phase:?}");
        }
    }

    #[test]
    fn end_game_clears_the_roster_and_the_advice() {
        let mut s = Shared {
            roster: Some(Roster {
                players: vec![suggest::Player::default()],
                me: 0,
            }),
            ..Default::default()
        };
        assert!(s.store_advice(Some(Advice {
            style: "ap".into(),
            ..Default::default()
        })));
        s.live = Live {
            level: 9,
            gold: Some(1200),
            stats: Some(MyStats::default()),
        };
        s.prefetched.insert(51);
        s.end_game();
        assert!(s.roster.is_none() && s.advice.is_none());
        // The gold and the own stats go with the level.
        assert_eq!((s.live.level, s.live.gold, s.live.stats), (0, None, None));
        // The prefetched enemies go too, so the next game asks for its own.
        assert!(s.prefetched.is_empty());
    }

    // ---- v0.1.3: the enemy prefetch, the shares, the own stats and the death recap.

    #[test]
    fn the_champ_select_prefetch_asks_for_you_the_bench_and_the_team() {
        let c = ChampSelect {
            my_champion: 1,
            team: vec![
                lcu::Mate {
                    cell: 1,
                    champion: 20,
                },
                lcu::Mate {
                    cell: 3,
                    champion: 21,
                },
            ],
            bench: vec![5, 6],
            ..Default::default()
        };
        assert_eq!(select_prefetch(&c), vec![1, 5, 6, 20, 21]);
    }

    #[test]
    fn enemy_prefetch_sends_each_enemy_once_and_no_ally() {
        let mut r = testkit::roster(vec![
            testkit::enemy(51, &[]),
            testkit::enemy(32, &[]),
            testkit::enemy(0, &[]),
            testkit::enemy(51, &[]),
        ]);
        // An ally is never sent.
        r.players.push(suggest::Player {
            champion: 7,
            ..testkit::me(&[])
        });
        let mut sent = HashSet::new();
        let first = enemy_prefetch(&r, &sent);
        assert_eq!(first, vec![51, 32]);
        sent.extend(first);
        // A second roster sends none.
        assert!(enemy_prefetch(&r, &sent).is_empty());
        // At most 5 in a game.
        let many = testkit::roster((1..=8).map(|c| testkit::enemy(c, &[])).collect());
        let ids = enemy_prefetch(&many, &HashSet::new());
        assert_eq!(ids, vec![1, 2, 3, 4, 5]);
        assert_eq!(enemy_prefetch(&many, &sent).len(), 3);
        // Without a known side there are no enemies.
        let mut blind = many.clone();
        blind.players[0].side = suggest::Side::Unknown;
        assert!(enemy_prefetch(&blind, &HashSet::new()).is_empty());
    }

    #[test]
    fn a_new_roster_asks_for_the_enemies_once_and_end_game_clears_them() {
        let (want, rx) = channel();
        let mut s = with_stats(Some(74));
        let r = testkit::roster(vec![testkit::enemy(51, &[]), testkit::enemy(32, &[])]);
        store_roster(&mut s, &want, r.clone());
        store_roster(&mut s, &want, r.clone());
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![51, 32]);
        assert_eq!(s.roster.as_ref(), Some(&r));
        s.end_game();
        store_roster(&mut s, &want, r);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![51, 32]);
    }

    #[test]
    fn the_shares_come_from_the_enemy_data_and_lift_kayle_to_ap() {
        let sd = testkit::sd();
        let mut s = Shared::default();
        let r = testkit::roster(vec![testkit::enemy(1010, &[]), testkit::enemy(51, &[])]);
        assert!(enemy_shares(&s, &r).is_empty());
        let kayle = ChampStats {
            magic_share: Some(0.7),
            ..Default::default()
        };
        s.old_details.insert(1010, Arc::new(kayle));
        // Caitlyn has data without a share: she keeps her role.
        s.details.insert(51, Arc::new(ChampStats::default()));
        // My own champion is no enemy.
        s.details.insert(
            74,
            Arc::new(ChampStats {
                magic_share: Some(1.0),
                ..Default::default()
            }),
        );
        assert_eq!(enemy_shares(&s, &r), HashMap::from([(1010, 0.7)]));
        // Kayle, Akali, Katarina, Evelynn and Caitlyn. By role (marksman, assassins) the team reads
        // as AD; by their own data (Kayle 70 % magic damage) it reads as AP.
        let team = testkit::roster(
            [1010, 84, 55, 28, 51]
                .iter()
                .map(|&c| testkit::enemy(c, &[]))
                .collect(),
        );
        for (c, m) in [(84, 0.8), (55, 0.85), (28, 0.85)] {
            s.details.insert(
                c,
                Arc::new(ChampStats {
                    magic_share: Some(m),
                    ..Default::default()
                }),
            );
        }
        let today = suggest::context(&team, &sd, &HashMap::new());
        let now = suggest::context(&team, &sd, &enemy_shares(&s, &team));
        assert!(today.ap_pct.is_some_and(|p| p < 50), "{:?}", today.ap_pct);
        assert!(now.ap_pct.is_some_and(|p| p >= 60), "{:?}", now.ap_pct);
    }

    /// A shared state in a Mayhem game that is ready for a pass, with the Heimerdinger fixture.
    fn ready_for_a_pass(r: Roster) -> Mutex<Shared> {
        let mut s = with_stats(Some(74));
        s.suggest_on = true;
        s.static_data = Some(Arc::new(testkit::sd()));
        s.details.insert(74, Arc::new(testkit::heimer()));
        s.roster = Some(r);
        Mutex::new(s)
    }

    #[test]
    fn the_pass_wires_the_own_stats_and_the_recap() {
        let ctx = egui::Context::default();
        let alive = testkit::roster(vec![testkit::enemy(51, &[]), testkit::enemy(32, &[])]);
        let shared = ready_for_a_pass(alive.clone());
        shared.lock().unwrap().live.stats = Some(MyStats {
            armor: Some(171.6),
            mr: Some(48.2),
        });
        suggest_pass(&shared, &ctx, Phase::InGame, Some(2400));
        let a = shared.lock().unwrap().advice.clone().expect("advice");
        assert_eq!(a.my_stats, Some((172, 48)));
        assert_eq!(a.recap, None);
        // You die to Caitlyn: the recap reaches the advice.
        let mut dead = alive.clone();
        dead.players[1].kills += 1;
        dead.players[0].dead = true;
        dead.players[0].deaths += 1;
        {
            let (want, _rx) = channel();
            let mut s = shared.lock().unwrap();
            store_roster(&mut s, &want, alive.clone());
            store_roster(&mut s, &want, dead);
        }
        suggest_pass(&shared, &ctx, Phase::InGame, Some(2400));
        let a = shared.lock().unwrap().advice.clone().expect("advice");
        assert_eq!(a.recap.as_ref().map(|r| r.killer), Some(51));
        assert_eq!(
            shared.lock().unwrap().recap.killer(),
            Some(suggest::Killer {
                champion: 51,
                times: 1
            })
        );
    }

    #[test]
    fn the_last_advice_gives_the_previous_path_fed_and_rules() {
        let last = Advice {
            path: None,
            path_state: Some(3),
            fed_rule: Some(51),
            rules: suggest::RuleState {
                vs_ap: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let p = prev_of(Some(&last));
        assert_eq!((p.path, p.fed), (Some(3), Some(51)));
        assert!(p.rules.is_some_and(|r| r.vs_ap));
        let none = prev_of(None);
        assert_eq!((none.path, none.fed, none.rules), (None, None, None));
    }

    #[test]
    fn advice_is_stored_only_when_it_changes() {
        let mut s = Shared::default();
        let a = || Advice {
            style: "ap".into(),
            ..Default::default()
        };
        // Nothing to clear.
        assert!(!s.store_advice(None));
        assert!(s.store_advice(Some(a())));
        // The same advice again: no change, so no new drawing.
        let first = s.advice.clone().unwrap();
        assert!(!s.store_advice(Some(a())));
        assert!(Arc::ptr_eq(&first, s.advice.as_ref().unwrap()));
        // A change of the items, of a ready flag, or of the summary is stored.
        let other = Advice {
            me_dead: true,
            ..a()
        };
        assert!(s.store_advice(Some(other)));
        assert!(!Arc::ptr_eq(&first, s.advice.as_ref().unwrap()));
        // Clearing is a change once.
        assert!(s.store_advice(None));
        assert!(!s.store_advice(None));
    }

    #[test]
    fn the_summary_does_not_wait_for_the_stats_of_the_champion() {
        let ctx = egui::Context::default();
        let s = Shared {
            suggest_on: true,
            static_data: Some(Arc::new(StaticData::default())),
            roster: Some(Roster {
                players: vec![suggest::Player::default()],
                me: 0,
            }),
            my_champion: Some(74),
            ..Default::default()
        };
        let shared = Mutex::new(s);
        // The stats are still loading: no advice yet, so the window says that the data arrives.
        suggest_pass(&shared, &ctx, Phase::InGame, Some(2400));
        assert!(shared.lock().unwrap().advice.is_none());
        // The stats are not there (the load failed): the advice has the summary and says that there is no build.
        shared
            .lock()
            .unwrap()
            .failed
            .insert(74, (Instant::now(), NoStats::Missing));
        suggest_pass(&shared, &ctx, Phase::InGame, Some(2400));
        let a = shared
            .lock()
            .unwrap()
            .advice
            .clone()
            .expect("advice without stats");
        assert!(a.no_build && a.items.is_empty() && a.ctx.is_some());
        // The champion is not known either: the same.
        {
            let mut s = shared.lock().unwrap();
            s.failed.clear();
            s.my_champion = None;
        }
        suggest_pass(&shared, &ctx, Phase::InGame, Some(2400));
        assert!(
            shared
                .lock()
                .unwrap()
                .advice
                .as_ref()
                .is_some_and(|a| a.no_build && a.ctx.is_some())
        );
        // The stats arrive: the advice has a build again (an empty one is still no build, and the items follow the data).
        shared.lock().unwrap().my_champion = Some(74);
        shared
            .lock()
            .unwrap()
            .details
            .insert(74, Arc::new(ChampStats::default()));
        suggest_pass(&shared, &ctx, Phase::InGame, Some(2400));
        assert!(shared.lock().unwrap().advice.is_some());
        // Outside a Mayhem game the advice goes.
        suggest_pass(&shared, &ctx, Phase::InGame, Some(450));
        assert!(shared.lock().unwrap().advice.is_none());
    }

    // ---- The one-click update

    /// Shared data with a newer version and the setting on.
    fn update_shared(phase: Phase) -> Mutex<Shared> {
        Mutex::new(Shared {
            phase,
            update_check: true,
            update: update::Update::Available("v0.2.0".into()),
            ..Default::default()
        })
    }

    /// The failure of an update at `at`, with the tag of the shared data above.
    fn failed(error: update::UpdateError, at: Instant) -> update::Update {
        update::Update::Failed {
            error,
            at,
            tag: Some("v0.2.0".into()),
        }
    }

    /// What `start_update` does for this shared data: the state after the click, and the
    /// number of commands that the data thread got.
    fn click_update(shared: &Mutex<Shared>) -> (update::UpdateState, usize) {
        let (tx, rx) = channel();
        start_update_with(shared, &tx, &egui::Context::default(), || false);
        let state = shared.lock().unwrap().update.view();
        (
            state,
            rx.try_iter()
                .filter(|c| matches!(c, DataCmd::Update))
                .count(),
        )
    }

    #[test]
    fn a_click_starts_the_update_once_in_a_calm_phase() {
        for phase in [Phase::Offline, Phase::Idle, Phase::Lobby, Phase::PostGame] {
            let shared = update_shared(phase);
            let (state, sent) = click_update(&shared);
            assert_eq!(
                state,
                update::UpdateState::Downloading { done: 0, total: 0 },
                "{phase:?}"
            );
            assert_eq!(sent, 1, "{phase:?}");
            // A second click while it runs sends nothing.
            let (_, sent) = click_update(&shared);
            assert_eq!(sent, 0, "{phase:?}");
        }
    }

    #[test]
    fn a_click_does_nothing_in_a_champ_select_or_a_game() {
        for phase in [Phase::ChampSelect, Phase::InGame] {
            let shared = update_shared(phase);
            assert_eq!(
                click_update(&shared),
                (update::UpdateState::Idle, 0),
                "{phase:?}"
            );
        }
        // A game window or a level above 0 blocks in any phase.
        let shared = update_shared(Phase::Idle);
        shared.lock().unwrap().game_window = Some(true);
        assert_eq!(click_update(&shared), (update::UpdateState::Idle, 0));
        let shared = update_shared(Phase::Idle);
        shared.lock().unwrap().live.level = 4;
        assert_eq!(click_update(&shared), (update::UpdateState::Idle, 0));
    }

    #[test]
    fn a_click_sends_nothing_with_the_setting_off_or_without_a_newer_version() {
        let shared = update_shared(Phase::Idle);
        shared.lock().unwrap().update_check = false;
        assert_eq!(click_update(&shared), (update::UpdateState::Idle, 0));
        let shared = update_shared(Phase::Idle);
        shared.lock().unwrap().update = update::Update::Current;
        assert_eq!(click_update(&shared), (update::UpdateState::Idle, 0));
    }

    #[test]
    fn a_failed_update_can_be_tried_again() {
        let shared = update_shared(Phase::Idle);
        shared.lock().unwrap().update = failed(update::UpdateError::Net, Instant::now());
        let (state, sent) = click_update(&shared);
        assert_eq!(
            state,
            update::UpdateState::Downloading { done: 0, total: 0 }
        );
        assert_eq!(sent, 1);
    }

    #[test]
    fn an_open_live_port_stops_the_click_before_any_download() {
        let shared = update_shared(Phase::Idle);
        let (tx, rx) = channel();
        start_update_with(&shared, &tx, &egui::Context::default(), || true);
        let s = shared.lock().unwrap();
        // No download state, no command: only the reason shows, and it goes away soon.
        assert_eq!(
            s.update.view(),
            update::UpdateState::Failed(update::UpdateError::Busy)
        );
        assert_eq!(s.update.tag(), Some("v0.2.0"));
        assert_eq!(rx.try_iter().count(), 0);
    }

    #[test]
    fn a_failure_goes_away_after_its_time_and_the_button_comes_back() {
        use update::{UpdateError as E, UpdateState as S};
        let t0 = Instant::now();
        let shared = update_shared(Phase::Idle);
        let fail = |e: E| shared.lock().unwrap().update = failed(e, t0);
        let tick = |secs: u64| {
            expire_failed_update(&mut shared.lock().unwrap(), t0 + Duration::from_secs(secs))
        };
        let state = || shared.lock().unwrap().update.view();
        // A network error: the footer shows the page link for a few minutes, then the button.
        fail(E::Net);
        assert!(!tick(299) && state() == S::Failed(E::Net));
        assert!(tick(300) && state() == S::Idle);
        // Other states are never touched.
        shared.lock().unwrap().update = update::Update::Running {
            tag: Some("v0.2.0".into()),
            step: S::Downloading { done: 1, total: 2 },
        };
        assert!(!tick(100_000));
    }

    #[test]
    fn the_guard_stops_the_swap_in_a_game_and_with_the_setting_off() {
        let shared = update_shared(Phase::InGame);
        assert_eq!(update_guard(&shared), Err(update::UpdateError::Busy));
        let shared = update_shared(Phase::ChampSelect);
        assert_eq!(update_guard(&shared), Err(update::UpdateError::Busy));
        // The setting off means no request: the update ends without an error.
        let shared = update_shared(Phase::Idle);
        shared.lock().unwrap().update_check = false;
        assert_eq!(update_guard(&shared), Err(update::UpdateError::Disabled));
    }

    /// A saved game with this id. A larger id is a newer game.
    fn saved_game(id: i64) -> history::Game {
        serde_json::from_value(serde_json::json!({
            "id": id, "date": format!("2026-10-{id:02}T10:00:00Z"), "queue": 2400, "champion": 1,
            "augments": [], "win": true, "kills": 1, "deaths": 2, "assists": 3,
        }))
        .unwrap()
    }

    /// A new folder with the path of its `history.json`.
    fn history_file(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hexsight-test-unread-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("history.json")
    }

    /// Open the file so that no other handle can read it.
    fn hold(path: &Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap()
    }

    fn ids(games: &[history::Game]) -> Vec<i64> {
        games.iter().map(|g| g.id).collect()
    }

    /// The shared data as `start` makes it, after its first read of the file.
    fn started(path: &Path) -> Arc<Mutex<Shared>> {
        let shared = Arc::new(Mutex::new(Shared {
            history_unread: true,
            ..Default::default()
        }));
        let _ = reread_history(path, &shared);
        shared
    }

    #[test]
    fn a_locked_history_file_is_never_overwritten_and_gets_the_new_games_later() {
        let path = history_file("locked");
        let ctx = egui::Context::default();
        history::save(&path, &[saved_game(2), saved_game(1)]).unwrap();
        let before = std::fs::read(&path).unwrap();
        let lock = hold(&path);
        let shared = started(&path);
        // A game ends and a sync finds nothing: the game is in memory, and no file is written.
        save_games(
            &path,
            &shared,
            &ctx,
            vec![saved_game(3)],
            Some(Key::GameSaved),
        );
        save_games(&path, &shared, &ctx, Vec::new(), None);
        assert_eq!(ids(&shared.lock().unwrap().history), [3]);
        assert!(shared.lock().unwrap().history_unread);
        assert!(!path.with_extension("tmp").exists());
        drop(lock);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // The next game reads the file first, so all games are in it.
        save_games(&path, &shared, &ctx, vec![saved_game(4)], None);
        assert_eq!(ids(&shared.lock().unwrap().history), [4, 3, 2, 1]);
        assert_eq!(ids(&history::load(&path).unwrap().unwrap()), [4, 3, 2, 1]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn the_history_thread_reads_a_locked_file_again_without_a_new_game() {
        let path = history_file("again");
        history::save(&path, &[saved_game(1)]).unwrap();
        let lock = hold(&path);
        let shared = started(&path);
        save_games(
            &path,
            &shared,
            &egui::Context::default(),
            vec![saved_game(2)],
            None,
        );
        let (tx, rx) = channel();
        let (s, p) = (shared.clone(), path.clone());
        let thread = std::thread::spawn(move || history_loop(s, egui::Context::default(), rx, &p));
        std::thread::sleep(HISTORY_REREAD * 4);
        assert!(shared.lock().unwrap().history_unread);
        drop(lock);
        let end = Instant::now() + Duration::from_secs(10);
        while shared.lock().unwrap().history_unread && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        // The thread ends when no job can come any more, and its write is done then.
        drop(tx);
        thread.join().unwrap();
        assert_eq!(ids(&shared.lock().unwrap().history), [2, 1]);
        assert_eq!(ids(&history::load(&path).unwrap().unwrap()), [2, 1]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_missing_and_a_broken_history_file_start_a_new_one() {
        let ctx = egui::Context::default();
        for broken in [false, true] {
            let path = history_file(if broken { "broken" } else { "missing" });
            if broken {
                std::fs::write(&path, "{ not json").unwrap();
            }
            let shared = started(&path);
            {
                let s = shared.lock().unwrap();
                assert!(!s.history_unread && !s.history_ready && s.history.is_empty());
            }
            // The first sync writes the file, also with no game.
            save_games(&path, &shared, &ctx, Vec::new(), None);
            assert_eq!(history::load(&path), Ok(Some(Vec::new())));
            save_games(&path, &shared, &ctx, vec![saved_game(1)], None);
            assert_eq!(ids(&history::load(&path).unwrap().unwrap()), [1]);
            // The broken file is still there under its other name.
            let bad = std::fs::read_to_string(path.with_extension("bad.json")).ok();
            assert_eq!(bad.as_deref(), broken.then_some("{ not json"));
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
    }

    #[test]
    fn the_daily_check_keeps_the_state_of_the_update() {
        use update::{CheckAnswer as A, UpdateError as E, UpdateState as S};
        let shared = Mutex::new(Shared::default());
        let newer = || A::Newer("v0.2.0".into());
        let view = || shared.lock().unwrap().update.view();
        let tag = || shared.lock().unwrap().update.tag().map(str::to_string);
        // A newer version in a folder that is read-only: only the download page helps.
        store_found_update(&shared, newer(), false);
        assert_eq!(view(), S::Failed(E::NotWritable));
        assert_eq!(tag().as_deref(), Some("v0.2.0"));
        // The folder is writable again: the button comes back.
        store_found_update(&shared, newer(), true);
        assert_eq!(view(), S::Idle);
    }

    #[test]
    fn a_failed_daily_check_keeps_a_known_update() {
        // Bug C11: a failed request used to clear the update.
        use update::{CheckAnswer as A, UpdateState as S};
        let shared = update_shared(Phase::Idle);
        store_found_update(&shared, A::Failed, true);
        assert_eq!(shared.lock().unwrap().update.tag(), Some("v0.2.0"));
        assert_eq!(shared.lock().unwrap().update.view(), S::Idle);
        // The click still works on the kept tag.
        assert_eq!(click_update(&shared).1, 1);
    }

    #[test]
    fn the_update_agent_follows_no_redirect_and_waits_long_enough_for_a_download() {
        let agent = update_agent();
        let config = agent.config();
        assert_eq!(config.max_redirects(), 0);
        assert_eq!(config.timeouts().global, Some(Duration::from_secs(600)));
        assert_eq!(config.timeout_per_read(), Some(Duration::from_secs(30)));
    }

    #[test]
    fn an_address_outside_the_allow_list_gets_no_connection() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let url = format!(
            "http://{}/bard58/hexsight/releases/download/v1/a.exe",
            server.local_addr().unwrap()
        );
        // A short limit, so the test ends soon if a request goes out.
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(1)))
            .build()
            .into();
        assert!(matches!(
            get_checked(&agent, &url),
            Err(update::UpdateError::Net)
        ));
        assert!(server.accept().is_err(), "a request went out");
    }

    /// One pass of the lifecycle with only a phase: no session answer, no queue.
    fn pass(game: GameState, phase: Phase) -> (GameState, Vec<Effect>) {
        game.step(&PollInput {
            phase,
            session_id: None,
            session_answered: false,
            queue: None,
        })
    }

    /// A pass of the lifecycle with a session answer that names a game id and a queue.
    fn pass_with(game: GameState, phase: Phase, id: i64, queue: i64) -> (GameState, Vec<Effect>) {
        game.step(&PollInput {
            phase,
            session_id: Some(id),
            session_answered: true,
            queue: Some(queue),
        })
    }

    /// The effects of the end of a game that saves nothing.
    fn end_fx() -> Vec<Effect> {
        vec![Effect::EndGame, Effect::TrimIn(Duration::from_secs(5))]
    }

    /// Plays a list of phases through `GameState::step`, as the poll loop does. Gives the pass numbers
    /// where a game started and where it ended.
    fn play(phases: &[Phase]) -> (Vec<usize>, Vec<usize>) {
        let (mut game, mut starts, mut ends) = (GameState::None, vec![], vec![]);
        for (i, &p) in phases.iter().enumerate() {
            let was_open = game.open();
            let (next, fx) = pass(game, p);
            if !was_open && next.open() {
                starts.push(i);
            }
            if was_open && !next.open() {
                ends.push(i);
                assert!(fx.contains(&Effect::EndGame), "pass {i}");
            }
            game = next;
        }
        (starts, ends)
    }

    #[test]
    fn a_game_ends_once_at_the_first_phase_after_it() {
        use Phase::*;
        let (starts, ends) = play(&[Lobby, InGame, InGame, PostGame, PostGame, Lobby]);
        assert_eq!((starts, ends), (vec![1], vec![3]));
    }

    #[test]
    fn a_game_ends_at_the_phase_after_an_offline_gap() {
        use Phase::*;
        for after in [PostGame, Lobby, Idle, ChampSelect] {
            let (starts, ends) = play(&[InGame, InGame, Offline, Offline, after, after]);
            assert_eq!((starts, ends), (vec![0], vec![4]), "{after:?}");
        }
    }

    #[test]
    fn an_offline_blip_in_a_game_does_not_end_it() {
        use Phase::*;
        let (starts, ends) = play(&[InGame, Offline, Offline, InGame, InGame]);
        assert_eq!((starts, ends), (vec![0], vec![]));
    }

    #[test]
    fn offline_to_lobby_without_a_game_ends_nothing() {
        use Phase::*;
        let (starts, ends) = play(&[Offline, Offline, Lobby, ChampSelect, PostGame, Idle]);
        assert_eq!((starts, ends), (vec![], vec![]));
    }

    #[test]
    fn two_games_in_a_row_end_twice() {
        use Phase::*;
        let (starts, ends) = play(&[InGame, PostGame, Lobby, InGame, Offline, PostGame]);
        assert_eq!((starts, ends), (vec![0, 3], vec![1, 5]));
    }

    #[test]
    fn game_step_single_cases() {
        use Phase::*;
        let playing = pass(GameState::None, InGame).0;
        assert!(playing.open());
        assert_eq!(pass(GameState::None, InGame).1, vec![Effect::EndGame]);
        assert_eq!(pass(playing, InGame), (playing, vec![]));
        assert_eq!(pass(playing, Offline), (playing, vec![]));
        assert_eq!(pass(GameState::None, Offline), (GameState::None, vec![]));
        assert_eq!(pass(GameState::None, PostGame), (GameState::None, vec![]));
        assert_eq!(pass(playing, PostGame), (GameState::None, end_fx()));
    }

    #[test]
    fn a_mayhem_game_is_saved_once_when_it_ends() {
        use Phase::*;
        let (g, _) = pass_with(GameState::None, InGame, 77, MAYHEM_QUEUE);
        let (g, fx) = pass(g, InGame);
        assert!(fx.is_empty());
        let (g, fx) = pass(g, Offline);
        assert!(fx.is_empty());
        let (g, fx) = pass(g, PostGame);
        let mut want = vec![Effect::SaveGame(77)];
        want.extend(end_fx());
        assert_eq!(fx, want);
        // The next passes of the same end save nothing again.
        assert!(pass(g, PostGame).1.is_empty());
        assert!(pass(g, Lobby).1.is_empty());
    }

    #[test]
    fn a_game_of_another_queue_or_without_an_id_is_not_saved() {
        use Phase::*;
        let (g, _) = pass_with(GameState::None, InGame, 5, 450);
        assert_eq!(pass(g, PostGame).1, end_fx());
        // The id never came in: nothing to save, but the game still ends.
        let (g, _) = pass(GameState::None, InGame);
        assert_eq!(pass(g, PostGame).1, end_fx());
    }

    #[test]
    fn a_lost_client_after_a_mayhem_game_still_saves_it() {
        // Bad sequence 3 of M1: InGame, Offline, then the client is back in the lobby.
        use Phase::*;
        let (g, _) = pass_with(GameState::None, InGame, 9, MAYHEM_QUEUE);
        let (g, _) = pass(g, Offline);
        let (_, fx) = pass(g, Lobby);
        assert_eq!(fx[0], Effect::SaveGame(9));
    }

    #[test]
    fn an_offline_blip_keeps_the_id_the_queue_and_the_champion() {
        use Phase::*;
        let (g, _) = pass_with(GameState::None, InGame, 9, MAYHEM_QUEUE);
        let g = g.with_champ_known();
        let (g, fx) = pass(g, Offline);
        assert!(fx.is_empty());
        let (g, fx) = pass(g, InGame);
        assert!(fx.is_empty());
        assert!(g.champ_known());
        assert!(g.id_settled());
        let (_, fx) = pass(g, PostGame);
        assert_eq!(fx[0], Effect::SaveGame(9));
    }

    #[test]
    fn the_same_id_again_in_a_game_is_not_a_new_game() {
        use Phase::*;
        let (g, _) = pass_with(GameState::None, InGame, 9, MAYHEM_QUEUE);
        let (same, fx) = pass_with(g, InGame, 9, MAYHEM_QUEUE);
        assert!(fx.is_empty());
        assert!(same.open() && same.id_settled());
    }

    #[test]
    fn a_new_game_id_in_a_game_ends_it_and_starts_a_new_one() {
        use Phase::*;
        let (g, _) = pass_with(GameState::None, InGame, 9, MAYHEM_QUEUE);
        let g = g.with_champ_known();
        let (g, fx) = pass_with(g, InGame, 10, MAYHEM_QUEUE);
        let mut want = vec![Effect::SaveGame(9)];
        want.extend(end_fx());
        assert_eq!(fx, want);
        // The new game is clean: it has the new id and does not know the champion yet.
        assert!(g.open() && !g.champ_known());
        let (_, fx) = pass(g, PostGame);
        assert_eq!(fx[0], Effect::SaveGame(10));
    }

    #[test]
    fn the_first_id_of_a_game_is_not_a_new_game() {
        use Phase::*;
        let (g, _) = pass(GameState::None, InGame);
        assert!(!g.id_settled());
        let (g, fx) = pass_with(g, InGame, 9, MAYHEM_QUEUE);
        assert!(fx.is_empty() && g.id_settled());
    }

    #[test]
    fn the_id_read_gives_up_after_a_few_answers_without_an_id() {
        let answer = |g: GameState| {
            g.step(&PollInput {
                phase: Phase::InGame,
                session_id: None,
                session_answered: true,
                queue: Some(450),
            })
            .0
        };
        let mut g = GameState::None;
        for _ in 0..GAME_ID_TRIES - 1 {
            g = answer(g);
            assert!(!g.id_settled());
        }
        assert!(answer(g).id_settled());
    }

    #[test]
    fn a_new_game_starts_with_a_clean_state() {
        use Phase::*;
        let (g, _) = pass_with(GameState::None, InGame, 9, MAYHEM_QUEUE);
        let g = g.with_champ_known();
        let (g, _) = pass(g, PostGame);
        let (g, fx) = pass(g, InGame);
        assert_eq!(fx, vec![Effect::EndGame]);
        assert!(g.open() && !g.champ_known() && !g.id_settled());
    }

    #[test]
    fn a_champion_that_the_live_game_named_is_known_only_in_a_game() {
        assert_eq!(GameState::None.with_champ_known(), GameState::None);
        assert!(!GameState::None.champ_known());
    }

    #[test]
    fn a_client_that_crashes_in_the_loading_screen_keeps_the_game_for_a_while() {
        let s = Duration::from_secs;
        // Outside a game, four misses are enough. One slow answer is not.
        assert!(!client_gone(Phase::Lobby, 3, s(60)));
        assert!(client_gone(Phase::Lobby, 4, s(4)));
        // In a game, the misses of a dead port come fast: the time counts too.
        assert!(!client_gone(Phase::InGame, 9, s(11)));
        assert!(client_gone(Phase::InGame, 9, s(12)));
        assert!(!client_gone(Phase::InGame, 3, s(60)));
    }

    const TEST_WAIT: Duration = Duration::from_millis(400);

    #[test]
    fn wait_cmds_waits_for_the_deadline_when_nothing_comes() {
        let (tx, rx) = channel::<u32>();
        let start = Instant::now();
        let mut got = vec![];
        wait_cmds(&rx, start + TEST_WAIT, |m| got.push(m));
        assert!(got.is_empty());
        assert!(start.elapsed() >= TEST_WAIT);
        drop(tx);
    }

    #[test]
    fn wait_cmds_handles_waiting_messages_in_order_even_after_the_deadline() {
        let (tx, rx) = channel();
        for i in 0..3 {
            tx.send(i).unwrap();
        }
        let start = Instant::now();
        let mut got = vec![];
        wait_cmds(&rx, start, |m| got.push(m));
        assert_eq!(got, vec![0, 1, 2]);
        assert!(start.elapsed() < TEST_WAIT);
    }

    #[test]
    fn wait_cmds_handles_a_message_at_once_and_keeps_the_deadline() {
        let (tx, rx) = channel();
        // A busy PC can delay a thread by some hundred milliseconds, so the deadline is far away.
        let wait = TEST_WAIT * 5;
        let start = Instant::now();
        let mut at = vec![];
        std::thread::scope(|sc| {
            sc.spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                tx.send(7).unwrap();
                // Keep the sender alive: a closed channel is another case.
                std::thread::sleep(wait + TEST_WAIT);
            });
            wait_cmds(&rx, start + wait, |m: i32| at.push((m, start.elapsed())));
        });
        assert_eq!(at.len(), 1);
        assert!(at[0].1 < wait / 2, "{:?}", at[0].1);
        assert!(start.elapsed() >= wait);
    }

    #[test]
    fn wait_cmds_with_a_closed_channel_sleeps_until_the_deadline() {
        let (tx, rx) = channel();
        tx.send(1).unwrap();
        drop(tx);
        let start = Instant::now();
        let mut got = vec![];
        wait_cmds(&rx, start + TEST_WAIT, |m| got.push(m));
        // The message in the channel is still handled, then the wait lasts to the deadline.
        assert_eq!(got, vec![1]);
        assert!(start.elapsed() >= TEST_WAIT);
        assert!(start.elapsed() < TEST_WAIT * 3);
    }

    #[test]
    fn wait_cmds_with_a_closed_channel_and_a_past_deadline_returns_at_once() {
        let (tx, rx) = channel::<u8>();
        drop(tx);
        let start = Instant::now();
        wait_cmds(&rx, start, |_| {});
        assert!(start.elapsed() < TEST_WAIT);
    }

    // ---- The shop item sets.

    #[test]
    fn shop_sets_write_once_per_champion() {
        let t = Instant::now();
        let s = ShopSets::None;
        assert!(s.due(7, t));
        let s = s.ask(7);
        assert_eq!(
            s,
            ShopSets::Asked {
                champion: 7,
                tries: 1
            }
        );
        // While the write runs, and after it worked: not again. A new champion: again.
        assert!(!s.due(7, t));
        assert!(s.due(3, t));
        let s = s.write_done(7, true, t);
        assert_eq!(s, ShopSets::Written(7));
        assert_eq!(s.written(), Some(7));
        assert!(!s.due(7, t));
        assert!(s.due(3, t));
        assert_eq!(s.retry_at(7), None);
    }

    #[test]
    fn shop_sets_try_again_after_a_failed_write() {
        let t = Instant::now();
        let s = ShopSets::None.ask(7).write_done(7, false, t);
        assert_eq!(
            s,
            ShopSets::Failed {
                champion: 7,
                tries: 1,
                at: t
            }
        );
        assert_eq!(s.written(), None);
        // The pause first, then the same champion is due again.
        assert!(!s.due(7, t));
        assert!(!s.due(7, t + SETS_RETRY - Duration::from_millis(1)));
        assert_eq!(s.retry_at(7), Some(t + SETS_RETRY));
        // A retry waits for its own champion only.
        assert_eq!(s.retry_at(3), None);
        assert!(s.due(7, t + SETS_RETRY));
    }

    #[test]
    fn shop_sets_stop_after_the_cap() {
        let mut t = Instant::now();
        let mut s = ShopSets::None;
        for n in 1..=SETS_MAX_TRIES {
            assert!(s.due(7, t));
            s = s.ask(7).write_done(7, false, t);
            assert_eq!(
                s,
                ShopSets::Failed {
                    champion: 7,
                    tries: n,
                    at: t
                }
            );
            t += SETS_RETRY;
        }
        // No more tries, and no wake-up for one, however long the wait.
        assert!(!s.due(7, t + Duration::from_secs(3600)));
        assert_eq!(s.retry_at(7), None);
        // Another champion in the same champ select starts new.
        assert!(s.due(8, t));
        assert_eq!(
            s.ask(8),
            ShopSets::Asked {
                champion: 8,
                tries: 1
            }
        );
        // A new champ select starts new for the same champion.
        let s = s.new_champ_select();
        assert_eq!(s, ShopSets::None);
    }

    #[test]
    fn shop_sets_ignore_a_stale_answer() {
        let t = Instant::now();
        // The answer for another champion, or after a new champ select or a clear, changes nothing.
        let asked = ShopSets::None.ask(7);
        assert_eq!(asked.write_done(3, true, t), asked);
        assert_eq!(ShopSets::None.write_done(7, true, t), ShopSets::None);
        assert_eq!(ShopSets::Cleared.write_done(7, true, t), ShopSets::Cleared);
        assert_eq!(
            ShopSets::Clearing.write_done(7, false, t),
            ShopSets::Clearing
        );
        let written = ShopSets::Written(7);
        assert_eq!(written.write_done(7, false, t), written);
    }

    #[test]
    fn shop_sets_clear_when_the_setting_is_off() {
        let t = Instant::now();
        // The switch clears at once; the sets leave the shop view.
        let s = ShopSets::Written(7).switch_off();
        assert_eq!(s, ShopSets::Clearing);
        assert_eq!(s.written(), None);
        assert!(!s.clear_due());
        // A late write answer does not bring the sets back.
        assert_eq!(s.write_done(7, true, t), ShopSets::Clearing);
        // Cleared: no second clear, also not in the next champ select.
        let s = s.clear_done(true);
        assert_eq!(s, ShopSets::Cleared);
        assert!(!s.clear_due());
        assert_eq!(s.new_champ_select(), ShopSets::Cleared);
        // The switch back on writes again in the next champ select.
        let s = s.switch_on();
        assert_eq!(s, ShopSets::None);
        assert!(s.due(7, t));
        // An answer of the old clear after the switch on changes nothing.
        assert_eq!(s.clear_done(true), ShopSets::None);
    }

    #[test]
    fn shop_sets_retry_a_failed_clear_in_the_next_champ_select() {
        // Files of an older run: the first champ select sends one clear.
        let s = ShopSets::None;
        assert!(s.clear_due());
        let s = s.switch_off();
        assert_eq!(s, ShopSets::Clearing);
        // It failed (or the folder is unknown): no new clear in this champ select.
        let s = s.clear_done(false);
        assert_eq!(s, ShopSets::ClearFailed);
        assert!(!s.clear_due());
        // The next champ select tries once more.
        let s = s.new_champ_select();
        assert_eq!(s, ShopSets::None);
        assert!(s.clear_due());
        // A clear that still runs is not sent twice.
        assert_eq!(ShopSets::Clearing.new_champ_select(), ShopSets::Clearing);
    }
}
