//! Badges on the game cards (beta). While an offer shows in a Mayhem game, a
//! second window that covers the game draws a badge with the Hexsight letter above
//! each offered card. The badge shows no win rate. With "Highlight top-tier cards"
//! on (the default; the player can turn it off), a card with the letter S also gets
//! a green edge.
//!
//! The window is transparent and lets every mouse click pass. It never takes the
//! focus. It is hidden from screen captures, so the card reader never reads it.
//! It exists only while the cards show. Everything that places a badge is a pure
//! function with a unit test. The window itself needs a screen.

use crate::app::offer_stats;
use crate::i18n::Lang;
use crate::kit;
use crate::ocr::Geometry;
use crate::suggest::kiwi_coach::{Coaching, Grade};
use crate::theme::*;
use crate::worker::Offer;
use egui::epaint::Shadow;
use egui::{Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2, vec2};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Title of the badge window. The app finds the native window by this title.
const TITLE: &str = "Hexsight badges";

/// The window needs a few frames to get ready: Hexsight finds it, moves it over the
/// game, and hides it from captures. It draws nothing meanwhile. After this many
/// frames it draws anyway.
const SETUP_FRAMES: u32 = 6;

/// How many times Hexsight looks for the native window before it gives up.
const FIND_TRIES: u32 = 100;

/// One badge: where the title line of the card sits, and what to show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Badge {
    /// Center of the title line (fractions of the capture). The badge sits at
    /// the top edge of the card, which is `CARD_TOP` above the title line.
    pub x: f32,
    pub y: f32,
    /// The card has the letter S, and the player turned the
    /// highlight on: it gets the green edge. Always `false` with the highlight off.
    pub top: bool,
    /// The Hexsight letter of the card. `None` for a card that Hexsight has no rule for (a dash
    /// shows then).
    pub grade: Option<Grade>,
}

/// Everything that the badge window draws in one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub geometry: Geometry,
    pub badges: Vec<Badge>,
    /// The language of the interface.
    pub lang: Lang,
}

/// The badges for an offer, in screen order. `None` when the scan did not read
/// the game window, because then the position of a card on the screen is not
/// known. A badge carries the Hexsight grade of its card (`grades`), and never a win rate.
/// A card with the letter S gets the green edge, as on the pick card, but only with
/// `highlight` on (the setting "Highlight top-tier cards").
pub fn layer(
    lang: Lang,
    offer: &Offer,
    highlight: bool,
    grades: Option<&Coaching>,
) -> Option<Layer> {
    let geometry = offer.geometry?;
    let badges = offer_stats(&offer.cards)
        .iter()
        .map(|r| {
            let grade = grades
                .and_then(|g| g.cards.iter().find(|c| c.id == r.id))
                .and_then(|c| c.grade);
            Badge {
                x: r.x,
                y: r.y,
                top: highlight && grade == Some(Grade::S),
                grade,
            }
        })
        .collect();
    Some(Layer {
        geometry,
        badges,
        lang,
    })
}

// ---------------------------------------------------------------------------
// Where a badge goes. Pure functions, unit tested below.

/// How far the top edge of a card sits above its title line, as a share of the
/// height of the capture. The augment icon sits between the two, so a badge that
/// sits on the title line covers the icon. The badge goes to the top edge of the
/// card instead. This is an estimate from the layout of the pick screen (the
/// preview in the main window draws its fake cards with the same number).
pub const CARD_TOP: f32 = 0.30;

/// The point in the badge window at the middle of the top edge of a card.
/// `x` and `y` are the center of the title line, as fractions of the capture.
/// `origin` is the screen pixel of the top left corner of the window. `ppp` is
/// the number of pixels in one point (the scale of the monitor).
pub fn card_top(g: &Geometry, x: f32, y: f32, origin: (i32, i32), ppp: f32) -> Pos2 {
    let (px, py) = g.crop.at(x, y - CARD_TOP);
    pos2((px - origin.0 as f32) / ppp, (py - origin.1 as f32) / ppp)
}

/// The size factor of the badges. They follow the size of the game: 1.0 for a
/// game that is 1080 pixels high. With this factor, the badge has the same share
/// of the card on each screen.
pub fn badge_scale(game_height: i32, ppp: f32) -> f32 {
    (game_height as f32 / 1080.0 / ppp).clamp(0.4, 4.0)
}

/// The size of a badge at scale 1, in points: the pill height, the room at its
/// ends, and the tier square. The tier is what the player reads first, so the square
/// is big (36, before 31, and 24 before the 1.3 times growth) and its letter is 18
/// points. The pill is 5 points higher than before (44, before 39), so the square keeps
/// its 4 points of room above and below.
const PILL_H: f32 = 44.0;
const PILL_PAD: f32 = 6.5;
const PILL_SQUARE: f32 = 36.0;

/// The rects of one badge at scale `k`, in points: the pill, and the square for
/// the tier inside it. The pill sits on the top edge of the card: it is centered
/// on `top.x`, and the edge runs through the middle of its height. So half of
/// the pill is outside the card, and the augment icon stays free.
fn pill_rects(top: Pos2, k: f32) -> (Rect, Rect) {
    let (h, pad, square) = (PILL_H * k, PILL_PAD * k, PILL_SQUARE * k);
    let w = pad + square + pad;
    let pill = Rect::from_min_size(pos2(top.x - w / 2.0, top.y - h / 2.0), vec2(w, h));
    let tier = Rect::from_min_size(
        pos2(pill.left() + pad, pill.center().y - square / 2.0),
        Vec2::splat(square),
    );
    (pill, tier)
}

/// The shift that brings `rect` inside `area`, with a small margin. Zero when it
/// sits inside already. A rect that is larger than the area aligns to the top left.
fn fit_in(rect: Rect, area: Rect) -> Vec2 {
    let area = area.shrink(4.0);
    let dx = if rect.left() < area.left() {
        area.left() - rect.left()
    } else {
        (area.right() - rect.right()).min(0.0)
    };
    let dy = if rect.top() < area.top() {
        area.top() - rect.top()
    } else {
        (area.bottom() - rect.bottom()).min(0.0)
    };
    vec2(dx, dy)
}

// ---------------------------------------------------------------------------
// Painting

/// The outline of a plate (before: 1 point, white at 50 of 255).
fn plate_edge(k: f32) -> Stroke {
    Stroke::new((1.25 * k).max(1.0), Color32::from_white_alpha(PLATE_EDGE_A))
}

fn paint_badge(p: &egui::Painter, area: Rect, top: Pos2, k: f32, b: &Badge) {
    let (pill, tier) = pill_rects(top, k);
    let shift = fit_in(pill, area);
    let (pill, tier) = (pill.translate(shift), tier.translate(shift));
    if b.top {
        // A green glow around the pill (before: 55 % of the green).
        let glow = Shadow {
            offset: [0, 0],
            blur: (26.0 * k).min(255.0) as u8,
            spread: (2.0 * k).min(255.0) as u8,
            color: GREEN.gamma_multiply(0.8),
        };
        p.add(glow.as_shape(pill, CornerRadius::same(255)));
    }
    p.rect_filled(
        pill.translate(vec2(0.0, 3.0 * k)),
        CornerRadius::same(255),
        Color32::from_black_alpha(150),
    );
    p.rect_filled(pill, CornerRadius::same(255), PLATE);
    if b.top {
        p.rect_stroke(
            pill,
            CornerRadius::same(255),
            Stroke::new((2.5 * k).max(1.0), GREEN),
            StrokeKind::Inside,
        );
    } else {
        p.rect_stroke(
            pill,
            CornerRadius::same(255),
            plate_edge(k),
            StrokeKind::Inside,
        );
    }
    kit::paint_grade(p, tier, b.grade);
}

/// Draw the badges of a layer. `area` is the room in points (the whole window).
/// `origin` is the screen pixel of the top left corner of the window, and `ppp`
/// is its scale. The window over the game and the preview in the main window
/// both call this.
pub fn paint(p: &egui::Painter, area: Rect, layer: &Layer, origin: (i32, i32), ppp: f32) {
    let k = badge_scale(layer.geometry.game.h, ppp);
    let tops: Vec<(Pos2, &Badge)> = layer
        .badges
        .iter()
        .map(|b| (card_top(&layer.geometry, b.x, b.y, origin, ppp), b))
        .collect();
    // The top cards come last, so their glow lies over the others.
    for (top, b) in tops.iter().filter(|(_, b)| !b.top) {
        paint_badge(p, area, *top, k, b);
    }
    for (top, b) in tops.iter().filter(|(_, b)| b.top) {
        paint_badge(p, area, *top, k, b);
    }
}

// ---------------------------------------------------------------------------
// The window

/// What the badge window knows from one frame to the next. The callback of the window and the app share it.
#[derive(Default)]
struct Win {
    /// The native window. 0 until Hexsight finds it.
    hwnd: AtomicIsize,
    find_tries: AtomicU32,
    setup_tries: AtomicU32,
    /// The window is on the game, and hidden from captures.
    settled: AtomicBool,
    /// The game rect that the window was placed on last.
    placed: Mutex<Option<[i32; 4]>>,
    /// The test hook HEXSIGHT_BADGE_SHOT: when the window drew first, and whether it asked for its picture.
    first_draw: Mutex<Option<std::time::Instant>>,
    shot_asked: AtomicBool,
}

/// The badge window, seen from the app. Call `update` in each frame of the app.
#[derive(Default)]
pub struct Window {
    win: Arc<Win>,
    open: bool,
    last: Option<Arc<Layer>>,
}

fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("hexsight-badges")
}

impl Window {
    /// Show the window with this layer, or close it (`None`). egui closes a
    /// window that the app does not show in a frame.
    pub fn update(&mut self, ctx: &egui::Context, layer: Option<Layer>) {
        let Some(layer) = layer else {
            self.open = false;
            self.last = None;
            return;
        };
        if !self.open {
            // A new window: it has to find its native window again.
            self.open = true;
            self.win = Arc::new(Win::default());
        }
        let changed = self.last.as_deref() != Some(&layer);
        let layer = match (&self.last, changed) {
            (Some(old), false) => old.clone(),
            _ => Arc::new(layer),
        };
        // The first size and place. The window moves to the exact pixels when it
        // exists (`draw`), so the monitor scale cannot make it miss the game.
        let (ppp, g) = (ctx.pixels_per_point(), layer.geometry.game);
        let builder = egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_always_on_top()
            .with_mouse_passthrough(true)
            .with_active(false)
            .with_taskbar(false)
            .with_position(pos2(g.x as f32 / ppp, g.y as f32 / ppp))
            .with_inner_size(vec2(g.w as f32 / ppp, g.h as f32 / ppp));
        let (shown, win) = (layer.clone(), self.win.clone());
        ctx.show_viewport_deferred(viewport_id(), builder, move |ui, _| draw(ui, &shown, &win));
        if changed {
            ctx.request_repaint_of(viewport_id());
        }
        self.last = Some(layer);
    }
}

/// One frame of the badge window.
fn draw(ui: &mut egui::Ui, layer: &Layer, win: &Win) {
    let ctx = ui.ctx().clone();
    let g = layer.geometry.game;
    let want = [g.x, g.y, g.x + g.w, g.y + g.h];
    let mut hwnd = win.hwnd.load(Ordering::Relaxed);
    if hwnd == 0 {
        // The first frame. Find the native window by its title before anything shows on it.
        if let Some(h) = crate::win::find_window(TITLE) {
            hwnd = h;
            win.hwnd.store(h, Ordering::Relaxed);
        }
    }
    if hwnd == 0 {
        // Without the native window, the window cannot hide from captures. It draws nothing.
        if win.find_tries.fetch_add(1, Ordering::Relaxed) < FIND_TRIES {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        return;
    }
    if !win.settled.load(Ordering::Relaxed) {
        // Move it over the game and hide it from captures. A frame without
        // drawing comes first, so nothing shows before the window is hidden.
        let changed = crate::win::fix_layer(hwnd, want);
        if changed && win.setup_tries.fetch_add(1, Ordering::Relaxed) + 1 < SETUP_FRAMES {
            ctx.request_repaint();
            return;
        }
        win.settled.store(true, Ordering::Relaxed);
        *win.placed.lock().unwrap() = Some(want);
    } else if win.placed.lock().unwrap().replace(want) != Some(want) {
        // The game moved. Follow it once.
        crate::win::fix_layer(hwnd, want);
        ctx.request_repaint();
    }
    // The real corner of the window gives the origin, so a small miss of the move does no harm.
    let origin = crate::win::window_rect(hwnd).map_or((g.x, g.y), |r| (r[0], r[1]));
    paint(
        ui.painter(),
        ui.max_rect(),
        layer,
        origin,
        ctx.pixels_per_point(),
    );
    // Test hook: HEXSIGHT_BADGE_SHOT=<png> saves what this window drew, once, after
    // HEXSIGHT_BADGE_SHOT_DELAY seconds (the stats need time to load). A screenshot
    // of the real window does not work on a locked PC.
    if let Some(path) = std::env::var_os("HEXSIGHT_BADGE_SHOT") {
        let delay: f32 = std::env::var("HEXSIGHT_BADGE_SHOT_DELAY")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0);
        let since = win
            .first_draw
            .lock()
            .unwrap()
            .get_or_insert_with(std::time::Instant::now)
            .elapsed()
            .as_secs_f32();
        if since < delay {
            ctx.request_repaint_after(Duration::from_secs_f32(delay - since));
        } else if !win.shot_asked.swap(true, Ordering::Relaxed) {
            ctx.request_screenshot(move |img| save_shot(&img, std::path::Path::new(&path)));
        }
    }
}

/// Save a picture of the badge window as a PNG with a transparent background
/// (a test hook).
fn save_shot(img: &egui::ColorImage, path: &std::path::Path) {
    let [w, h] = img.size;
    let mut buf = Vec::with_capacity(w * h * 4);
    for c in &img.pixels {
        buf.extend_from_slice(&c.to_srgba_unmultiplied());
    }
    if let Some(shot) = image::RgbaImage::from_raw(w as u32, h as u32, buf) {
        let _ = shot.save(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::{Card, Crop, crop_of};

    /// A 1920x1080 game at the screen origin, with the usual capture area.
    fn full_hd() -> Geometry {
        Geometry {
            game: Crop {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            },
            crop: crop_of(0, 0, 1920, 1080),
        }
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn a_title_maps_from_the_capture_to_the_top_edge_of_its_card() {
        let g = full_hd();
        assert_eq!(
            g.crop,
            Crop {
                x: 192,
                y: 129,
                w: 1536,
                h: 712
            }
        );
        // x 0.5 is the middle of the capture: 192 + 768 = 960 pixels. The title
        // line at y 0.48 has its card top 0.30 higher, at 0.18: 129 + 128.16 pixels.
        let p = card_top(&g, 0.5, 0.48, (0, 0), 1.0);
        assert!(near(p.x, 960.0) && near(p.y, 257.16), "{p:?}");
        // Windows at 150 %: one point is 1.5 pixels.
        let p = card_top(&g, 0.5, 0.48, (0, 0), 1.5);
        assert!(near(p.x, 640.0) && near(p.y, 171.44), "{p:?}");
        // The window starts at the pixel (100, 50): everything moves by that.
        let p = card_top(&g, 0.5, 0.48, (100, 50), 1.0);
        assert!(near(p.x, 860.0) && near(p.y, 207.16), "{p:?}");
    }

    #[test]
    fn the_badge_sits_above_the_icon_and_not_on_the_title() {
        let g = full_hd();
        // The title line at y 0.48 is at pixel 129 + 0.48 * 712 = 470.8. The top edge of the
        // card is 0.30 * 712 = 213.6 pixels above it.
        let title = g.crop.at(0.5, 0.48).1;
        let top = card_top(&g, 0.5, 0.48, (0, 0), 1.0).y;
        assert!(near(title - top, CARD_TOP * 712.0), "{title} {top}");
        // The pill ends 22 pixels below the edge at scale 1 (it was 19.5, and 15 before): far above the title and its icon.
        let (pill, _) = pill_rects(pos2(960.0, top), 1.0);
        assert!(
            pill.bottom() < top + 23.0 && pill.bottom() < title - 150.0,
            "{pill:?}"
        );
    }

    #[test]
    fn the_same_pixel_has_fewer_points_on_a_sharper_screen() {
        let g = full_hd();
        for ppp in [1.0, 1.25, 1.5, 1.75, 2.0, 3.0] {
            let p = card_top(&g, 0.2, 0.48, (0, 0), ppp);
            // Back to pixels: the scale gives the same pixel on every screen.
            assert!(near(p.x * ppp, 192.0 + 0.2 * 1536.0), "ppp {ppp}: {p:?}");
            assert!(near(p.y * ppp, 257.16), "ppp {ppp}: {p:?}");
        }
    }

    #[test]
    fn a_game_on_the_second_monitor_maps_to_its_own_window() {
        // A 2560x1440 game on a monitor to the right of the first one (1920 pixels wide).
        let game = Crop {
            x: 1920,
            y: 0,
            w: 2560,
            h: 1440,
        };
        let g = Geometry {
            game,
            crop: crop_of(1920, 0, 2560, 1440),
        };
        assert_eq!(
            g.crop,
            Crop {
                x: 2176,
                y: 172,
                w: 2048,
                h: 950
            }
        );
        // The window sits on the game, so its corner is the corner of the game.
        let p = card_top(&g, 0.2, 0.48, (1920, 0), 1.0);
        assert!(near(p.x, 256.0 + 0.2 * 2048.0), "{p:?}");
        assert!(near(p.y, 172.0 + 0.18 * 950.0), "{p:?}");
        // The same game, with the window 2 pixels off: the badge follows the real corner.
        let q = card_top(&g, 0.2, 0.48, (1922, 0), 1.0);
        assert!(near(q.x, p.x - 2.0), "{q:?}");
    }

    #[test]
    fn badges_grow_with_the_game_and_not_with_the_scale() {
        assert!(near(badge_scale(1080, 1.0), 1.0));
        // A 1440p game at 100 % has bigger cards than 1080p: bigger badges.
        assert!(near(badge_scale(1440, 1.0), 1.3333));
        // 4K at 150 %: the card is twice as high in pixels, a point is 1.5 pixels.
        assert!(near(badge_scale(2160, 1.5), 1.3333));
        // The badge in pixels is the same share of the game for every scale.
        for (h, ppp) in [
            (1080, 1.0f32),
            (1080, 1.25),
            (1440, 1.0),
            (1440, 1.5),
            (2160, 2.0),
            (2160, 1.5),
        ] {
            let pixels = badge_scale(h, ppp) * ppp;
            assert!(near(pixels, h as f32 / 1080.0), "{h} at {ppp}");
        }
        // A wild value stays in a sane range.
        assert_eq!(badge_scale(10, 1.0), 0.4);
        assert_eq!(badge_scale(100_000, 1.0), 4.0);
    }

    #[test]
    fn the_pill_sits_on_the_top_edge_of_the_card_and_centers_on_it() {
        let top = pos2(960.0, 460.0);
        let (pill, tier) = pill_rects(top, 1.0);
        // The edge of the card runs through the middle of the pill.
        assert!(near(pill.center().y, top.y), "{pill:?}");
        assert!(near(pill.center().x, 960.0));
        // The tier square sits inside the pill, at its left end.
        assert!(pill.contains_rect(tier));
        assert!(tier.left() < pill.center().x);
        // At scale 2 the pill is twice as big, and it still sits on the same edge.
        let (big, _) = pill_rects(top, 2.0);
        assert!(near(big.height(), pill.height() * 2.0));
        assert!(near(big.center().y, top.y));
    }

    #[test]
    fn the_tier_square_is_the_big_mark_of_the_badge() {
        // Before: a pill of 39 points with a square of 31 (and 30 and 24 before that).
        let (pill, tier) = pill_rects(pos2(500.0, 300.0), 1.0);
        assert!(
            near(pill.height(), 44.0)
                && near(tier.width(), 36.0)
                && near(tier.left() - pill.left(), 6.5),
            "{pill:?} {tier:?}"
        );
        // The square keeps 4 points of room above and below, as before.
        assert!(
            near(tier.top() - pill.top(), 4.0) && near(pill.bottom() - tier.bottom(), 4.0),
            "{pill:?} {tier:?}"
        );
    }

    fn advice(cards: &[(i64, Option<Grade>)]) -> Coaching {
        Coaching {
            cards: cards
                .iter()
                .map(|&(id, grade)| crate::suggest::kiwi_coach::CardCoach {
                    id,
                    grade,
                    reasons: Vec::new(),
                    score: 0,
                })
                .collect(),
            verdict: None,
        }
    }

    fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_layer_carries_the_grade_of_each_card() {
        let g = advice(&[(3, Some(Grade::C)), (1, Some(Grade::A)), (2, None)]);
        let l = layer(Lang::En, &offer([3, 1, 2], Some(full_hd())), true, Some(&g)).unwrap();
        let seen: Vec<_> = l.badges.iter().map(|b| b.grade).collect();
        assert_eq!(seen, vec![Some(Grade::C), Some(Grade::A), None]);
    }

    #[test]
    fn a_badge_draws_only_its_letter() {
        let l = layer(
            Lang::En,
            &offer([1, 2, 3], Some(full_hd())),
            false,
            Some(&grades()),
        )
        .unwrap();
        // The shadow of a letter is one more text of the same words.
        let mut drawn = texts(&shapes_of(&l));
        drawn.dedup();
        assert_eq!(drawn, vec!["S", "B", "C"], "only the letters: {drawn:?}");
    }

    #[test]
    fn a_badge_near_the_edge_moves_inside_the_window() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 500.0));
        let inside = Rect::from_min_size(pos2(100.0, 100.0), vec2(80.0, 26.0));
        assert_eq!(fit_in(inside, area), Vec2::ZERO);
        // Past the left and the top edge.
        let r = Rect::from_min_size(pos2(-30.0, -10.0), vec2(80.0, 26.0));
        let moved = r.translate(fit_in(r, area));
        assert!(
            near(moved.left(), 4.0) && near(moved.top(), 4.0),
            "{moved:?}"
        );
        // Past the right and the bottom edge.
        let r = Rect::from_min_size(pos2(950.0, 490.0), vec2(80.0, 26.0));
        let moved = r.translate(fit_in(r, area));
        assert!(
            near(moved.right(), 996.0) && near(moved.bottom(), 496.0),
            "{moved:?}"
        );
    }

    fn offer(ids: [i64; 3], geometry: Option<Geometry>) -> Offer {
        let cards = ids
            .iter()
            .zip([0.2, 0.5, 0.8])
            .map(|(&id, x)| Card {
                id,
                x,
                y: 0.48,
                h: 0.03,
            })
            .collect();
        Offer {
            cards,
            screen: 1,
            geometry,
        }
    }

    /// Card 1 has the letter S, card 2 a B and card 3 a C.
    fn grades() -> Coaching {
        advice(&[
            (1, Some(Grade::S)),
            (2, Some(Grade::B)),
            (3, Some(Grade::C)),
        ])
    }

    #[test]
    fn the_layer_marks_the_top_card_and_keeps_every_position() {
        let l = layer(
            Lang::En,
            &offer([3, 1, 2], Some(full_hd())),
            true,
            Some(&grades()),
        )
        .unwrap();
        assert_eq!(l.geometry, full_hd());
        // Screen order, as on the pick card. Only the S card is on top.
        let order: Vec<(f32, Option<Grade>, bool)> =
            l.badges.iter().map(|b| (b.x, b.grade, b.top)).collect();
        assert_eq!(
            order,
            vec![
                (0.2, Some(Grade::C), false),
                (0.5, Some(Grade::S), true),
                (0.8, Some(Grade::B), false)
            ]
        );
        // Each badge keeps the title line of its card.
        assert!(l.badges.iter().all(|b| b.y == 0.48));
    }

    #[test]
    fn the_green_edge_needs_the_highlight_setting() {
        // Off (the player turned the setting off): no card is on top. The letters stay.
        let l = layer(
            Lang::En,
            &offer([1, 2, 3], Some(full_hd())),
            false,
            Some(&grades()),
        )
        .unwrap();
        assert!(l.badges.iter().all(|b| !b.top));
        assert_eq!(
            l.badges.iter().map(|b| b.grade).collect::<Vec<_>>(),
            vec![Some(Grade::S), Some(Grade::B), Some(Grade::C)]
        );
        // On: the S card is on top.
        let l = layer(
            Lang::En,
            &offer([1, 2, 3], Some(full_hd())),
            true,
            Some(&grades()),
        )
        .unwrap();
        assert_eq!(l.badges.iter().filter(|b| b.top).count(), 1);
    }

    #[test]
    fn a_badge_shows_no_win_rate_with_any_setting() {
        // The badge has no field for a win rate, and its text is the letter only.
        for (lang, highlight) in [
            (Lang::En, false),
            (Lang::En, true),
            (Lang::Tr, false),
            (Lang::Tr, true),
        ] {
            let l = layer(
                lang,
                &offer([1, 2, 3], Some(full_hd())),
                highlight,
                Some(&grades()),
            )
            .unwrap();
            let mut seen = texts(&shapes_of(&l));
            seen.sort();
            seen.dedup();
            assert_eq!(seen, ["B", "C", "S"], "{lang:?} {highlight}");
        }
    }

    #[test]
    fn a_card_without_a_letter_gets_no_edge() {
        // No coaching at all: nobody is on top, cards keep their screen order.
        let l = layer(Lang::En, &offer([7, 8, 9], Some(full_hd())), true, None).unwrap();
        assert_eq!(
            l.badges.iter().map(|b| b.x).collect::<Vec<_>>(),
            vec![0.2, 0.5, 0.8]
        );
        assert!(l.badges.iter().all(|b| b.grade.is_none() && !b.top));
        // One unknown card among known ones keeps its place and gets no edge.
        let l = layer(
            Lang::En,
            &offer([99, 2, 1], Some(full_hd())),
            true,
            Some(&grades()),
        )
        .unwrap();
        assert_eq!(
            l.badges.first().map(|b| (b.grade, b.top)),
            Some((None, false))
        );
        assert_eq!(
            l.badges.iter().map(|b| b.top).collect::<Vec<_>>(),
            vec![false, false, true]
        );
    }

    #[test]
    fn without_the_game_window_there_are_no_badges() {
        assert!(layer(Lang::En, &offer([1, 2, 3], None), false, Some(&grades()),).is_none());
    }

    #[test]
    fn the_layer_keeps_the_language() {
        // A new language is a new layer, so the badge window draws again.
        let en = layer(
            Lang::En,
            &offer([1, 2, 3], Some(full_hd())),
            false,
            Some(&grades()),
        )
        .unwrap();
        let tr = layer(
            Lang::Tr,
            &offer([1, 2, 3], Some(full_hd())),
            false,
            Some(&grades()),
        )
        .unwrap();
        assert_eq!((en.lang, tr.lang), (Lang::En, Lang::Tr));
        assert_ne!(en, tr);
        assert_eq!(en.badges, tr.badges);
    }

    #[test]
    fn the_layer_paints_into_a_bare_context() {
        // The paint code runs without a window: three badges, one of them on top with the highlight on.
        for (lang, highlight) in [(Lang::En, false), (Lang::Tr, true), (Lang::En, true)] {
            let l = layer(
                lang,
                &offer([1, 2, 3], Some(full_hd())),
                highlight,
                Some(&grades()),
            )
            .unwrap();
            let ctx = egui::Context::default();
            // The badges use the app fonts (semibold and bold).
            crate::theme::setup(&ctx);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1920.0, 1080.0))),
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| {
                paint(ui.painter(), ui.max_rect(), &l, (0, 0), 1.0)
            });
            // Each badge paints a shadow, a body, an edge, and its letter badge.
            assert!(out.shapes.len() >= 20, "{lang:?}: {}", out.shapes.len());
            out.drop_without_applying_deltas();
        }
    }

    /// Paint a layer into a bare context and give back the shapes.
    fn shapes_of(l: &Layer) -> Vec<egui::epaint::ClippedShape> {
        let ctx = egui::Context::default();
        crate::theme::setup(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1920.0, 1080.0))),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            paint(ui.painter(), ui.max_rect(), l, (0, 0), 1.0)
        });
        let shapes = out.shapes.clone();
        out.drop_without_applying_deltas();
        shapes
    }

    fn rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<&egui::epaint::RectShape> {
        shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Rect(r) => Some(r),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn every_badge_sits_on_an_opaque_plate_with_a_light_outline() {
        let l = layer(
            Lang::En,
            &offer([1, 2, 3], Some(full_hd())),
            false,
            Some(&grades()),
        )
        .unwrap();
        let shapes = shapes_of(&l);
        let all = rects(&shapes);
        // One opaque plate for each pill: the art never shows through.
        let plates: Vec<_> = all.iter().filter(|r| r.fill == PLATE).collect();
        assert_eq!(plates.len(), 3);
        assert!(plates.iter().all(|r| r.fill.a() == 255));
        // Each pill has a solid outline of white at 150 of 255 (before: 50).
        let edges = all
            .iter()
            .filter(|r| {
                r.stroke.color == Color32::from_white_alpha(PLATE_EDGE_A) && r.stroke.width >= 1.25
            })
            .count();
        assert_eq!(edges, 3);
    }

    #[test]
    fn the_top_card_keeps_its_solid_green_edge_and_a_stronger_glow() {
        let l = layer(
            Lang::En,
            &offer([1, 2, 3], Some(full_hd())),
            true,
            Some(&grades()),
        )
        .unwrap();
        let shapes = shapes_of(&l);
        let green = rects(&shapes)
            .iter()
            .filter(|r| r.stroke.color == GREEN && r.stroke.width >= 2.5)
            .count();
        assert_eq!(green, 1);
        // The glow is a shadow shape of green at 80 % (before 55 %).
        let glows = shapes.iter().filter(|c| matches!(&c.shape, egui::Shape::Rect(r) if r.fill == GREEN.gamma_multiply(0.8) && r.blur_width > 0.0)).count();
        assert_eq!(glows, 1);
    }
}
