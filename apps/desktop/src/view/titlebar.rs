use super::*;
use rune::Tx;

pub(crate) const TITLE_HEIGHT: f32 = 38.;

glyph!(MINIMIZE, "M5 12h14");
glyph!(MAXIMIZE, "M5 5h14v14H5z");
glyph!(RESTORE, "M5 9h10v10H5z M9 9V5h10v10h-4");
glyph!(CLOSE, "M5 5l14 14M19 5L5 19");

pub(super) fn render(t: Theme, maximized: bool, fullscreen: bool) -> El {
    let control = |key: &'static str, name: &'static str, glyph: &'static Icon, hover: Color| {
        row()
            .key(key)
            .role("button")
            .label(name)
            .help(name)
            .w(38.)
            .h(28.)
            .radius(6.)
            .center()
            .hover_fill(hover)
            .press(hover.alpha(0.36))
            .child(icon(glyph, 16.).color(t.text))
    };
    let hover = t.text.alpha(0.1);
    let (name, glyph) = if fullscreen {
        ("退出全屏", &RESTORE)
    } else if maximized {
        ("还原", &RESTORE)
    } else {
        ("最大化", &MAXIMIZE)
    };
    row()
        .key("titlebar")
        .w_full()
        .h(TITLE_HEIGHT)
        .center_y()
        .window_drag()
        .pl(14.)
        .pr(6.)
        .gap(3.)
        .fill(t.bg)
        .child(
            row()
                .w(21.)
                .h(21.)
                .radius(6.)
                .center()
                .fill(blue())
                .child(icon(&WAVE, 16.).color(Color::WHITE)),
        )
        .child(row().w(4.))
        .child(
            text("Clash Native")
                .font(ui_font(14., 600.))
                .color(t.text)
                .w(0.)
                .grow(1.)
                .elide_middle(),
        )
        .child(
            control("window-minimize", "最小化", &MINIMIZE, hover)
                .on_press(|_: &mut State, tx: &mut Tx| tx.minimize()),
        )
        .child(control("window-maximize", name, glyph, hover).on_press(
            move |_: &mut State, tx: &mut Tx| {
                if fullscreen {
                    tx.set_full_screen(false);
                } else {
                    tx.toggle_maximized();
                }
            },
        ))
        .child(
            control(
                "window-close",
                "关闭",
                &CLOSE,
                oklch(0.63, 0.21, 25.).alpha(0.26),
            )
            .on_press(|_: &mut State, tx: &mut Tx| tx.request_user_close()),
        )
}

#[test]
fn titlebar_buttons_keep_their_clicks() {
    for width in [420., 736.] {
        let mut rt = rune::Runtime::new(
            State::default(),
            super::render,
            (width, 548.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        let elements = rt.elements();
        let rect = |key| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .rect
        };
        assert_eq!(rect("titlebar"), [0., 0., width, TITLE_HEIGHT]);
        let mut right = 0.;
        for key in ["window-minimize", "window-maximize", "window-close"] {
            let [x, y, w, h] = rect(key);
            assert!(x >= right && x + w <= width && y >= 0. && y + h <= TITLE_HEIGHT);
            right = x + w;
            rt.pointer_down(x + w / 2., y + h / 2.);
            rt.pointer_up(x + w / 2., y + h / 2.);
            rt.frame(1. / 60.);
            if key == "window-minimize" {
                assert!(rt.host.minimize.field());
            }
        }
        assert!(rt.take_toggle_maximized());
        assert!(rt.take_user_close_request());
    }
}
