//! Checks the pinned CPUI host contract that the transparent render path relies on.

use bevy_cpui::cpui;

struct Widgets;

impl cpui::App for Widgets {
    fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
        ui.button("Hello");
    }
}

fn session() -> (cpui::Offscreen, cpui::Context, Widgets) {
    let target = cpui::Offscreen::new_transparent(200.0, 100.0, 1.0).expect("a transparent target");
    let ctx = cpui::Context::new(cpui::Theme::dark());
    (target, ctx, Widgets)
}

#[test]
fn an_unchanged_transparent_frame_reports_no_damage() {
    let (mut target, mut ctx, mut app) = session();
    let first = ctx.frame(&mut target, &mut app);
    assert!(first.drawn);
    assert!(first.damaged > 0.0, "the first frame paints the button");

    // The host skips its snapshot diff and upload when `damaged` is zero.
    let second = ctx.frame(&mut target, &mut app);
    assert!(second.drawn);
    assert_eq!(
        second.damaged, 0.0,
        "an unchanged frame keeps the previous image"
    );
}

#[test]
fn a_transparent_snapshot_keeps_premultiplied_alpha() {
    let (mut target, mut ctx, mut app) = session();
    ctx.frame(&mut target, &mut app);
    let snapshot = target.snapshot();
    assert_eq!((snapshot.width, snapshot.height), (200, 100));

    assert!(
        snapshot.pixels.iter().any(|pixel| pixel >> 24 == 0),
        "the surface has transparent pixels"
    );
    assert!(
        snapshot.pixels.iter().any(|pixel| pixel >> 24 == 0xff),
        "the button paints opaque pixels"
    );
    for &pixel in &snapshot.pixels {
        let (a, r, g, b) = (
            pixel >> 24,
            (pixel >> 16) & 0xff,
            (pixel >> 8) & 0xff,
            pixel & 0xff,
        );
        assert!(
            r <= a && g <= a && b <= a,
            "{pixel:#010x} is not premultiplied"
        );
    }
}
