//! The desktop app's executable. As yet it only opens the window the UI will
//! live in: nothing here talks to the core.
//!
//! `cargo run -p clash-native-desktop` opens it; a debug build also renders
//! it without a window: `-- --snap out.png`.

#![forbid(unsafe_code)]

use rune::tok::{self, type_};
use rune::{AppSpec, Cx, El, col, text};

#[derive(Default)]
struct State {}

/// The window: its name and where things stand, in the system's appearance.
fn view(_: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    col()
        .w_full()
        .h_full()
        .center()
        .gap(8.0)
        .fill(t.bg)
        .child(text("clash-native").font(type_::TITLE).color(t.text))
        .child(
            text("内核尚未接入")
                .font(type_::BODY)
                .color(t.text_secondary),
        )
}

fn main() {
    rune::run(AppSpec::<State> {
        ..AppSpec::new("clash-native", (480.0, 320.0), State::default, view)
    });
}
