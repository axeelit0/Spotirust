use super::*;

/// A short tour for new profiles. All previews are drawn locally, without
/// fetching a track, starting playback or initializing the AutoMix models.
pub(super) fn slide(ui: &mut Ui, a: Rect, page: usize, since: f64) {
    let cx = a.center().x;
    let moving = !ui.ctx.theme.reduce_motion && ui.ctx.input.focused;
    let elapsed = (ui.ctx.time - since).max(0.) as f32;
    let phase = if moving {
        (elapsed / 3.2).fract()
    } else {
        0.53
    };
    let lift = if moving {
        9. * (1. - elapsed * 5.).max(0.).powi(2)
    } else {
        0.
    };
    if moving && (page != 0 || lift > 0.) {
        ui.ctx.request_repaint_after(Duration::from_millis(40));
    }
    let mint = Color::hex(0x7ae1cc);
    let lilac = Color::hex(0xc5acff);
    let mid = a.top() + 94. + lift;
    center(
        ui,
        sub(a, 0., 0., a.width(), 20.),
        tr("Discover Spotirust"),
        14.,
        Weight::Semibold,
        MUTED,
    );
    let (title, body) = match page {
        0 => {
            for (dx, skin) in [(-100., Skin::Glass), (100., Skin::Spotify)] {
                let r = Rect::from_center_size(vec2(cx + dx, mid), vec2(178., 107.));
                crate::skin::preview(ui, r, skin);
                ui.painter().stroke(r, 7., 1., Color::white(0.18));
            }
            (
                tr("Appearance"),
                tr("Switch between Glass and the classic look whenever you like in Settings."),
            )
        }
        1 => {
            let word = "SpotiRust";
            let mut x = cx - ui.ctx.measure(word, 42., Weight::Bold).x * 0.5;
            for (i, ch) in word.char_indices() {
                let label = ch.to_string();
                let w = ui.ctx.measure(&label, 42., Weight::Bold).x;
                let lit = (phase * 12. - i as f32).clamp(0., 1.);
                let y = mid - (lit * std::f32::consts::PI).sin() * 5.;
                center(
                    ui,
                    Rect::from_center_size(vec2(x + w * 0.5, y), vec2(w + 4., 60.)),
                    &label,
                    42.,
                    Weight::Bold,
                    Color::white(0.28).lerp(WHITE, lit),
                );
                x += w;
            }
            ui.painter().fill(
                rect(cx - 118., mid + 39., 236., 3.),
                1.5,
                Color::white(0.13),
            );
            ui.painter()
                .fill(rect(cx - 118., mid + 39., 236. * phase, 3.), 1.5, lilac);
            (
                tr("Lyrics"),
                tr("Follow synced lyrics, even in the mini player"),
            )
        }
        _ => {
            let mut p = ui.painter();
            for i in 0..53 {
                let x = i as f32 / 52.;
                let mix = (x * 2. - 0.5).clamp(0., 1.);
                let wave = (i as f32 * 0.78 + phase * std::f32::consts::TAU)
                    .sin()
                    .abs();
                let h = 9. + (12. + 70. * wave) * (x * std::f32::consts::PI).sin();
                let r = Rect::from_center_size(vec2(cx - 182. + 364. * x, mid), vec2(4., h));
                p.fill(
                    r,
                    2.,
                    lilac
                        .lerp(mint, mix)
                        .fade(if x > phase { 0.48 } else { 1. }),
                );
            }
            (tr("AutoMix · Beta"), tr("Blend the end of one song into the next. Preview the transition in Playback settings."))
        }
    };
    center(
        ui,
        sub(a, 0., 160., a.width(), 38.),
        title,
        26.,
        Weight::Bold,
        WHITE,
    );
    let desc = clamp(ui, body, 15., Weight::Medium, a.width() - 42., 3);
    ui.painter().text(
        vec2(cx - desc.size.x * 0.5, a.top() + 208.),
        &desc,
        Color::hex(0xd0d3d8),
    );
    for n in 0..3 {
        let active = n == page;
        let r = Rect::from_center_size(
            vec2(cx + (n as f32 - 1.) * 23., a.top() + 281.),
            vec2(if active { 22. } else { 7. }, 7.),
        );
        ui.painter()
            .fill(r, 3.5, if active { lilac } else { Color::white(0.25) });
    }
}
