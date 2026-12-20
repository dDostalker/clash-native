use super::*;
use rune::{FileDialogOptions, Tx};

glyph!(
    LINK,
    "M10 13a5 5 0 0 0 7 0l4-4a5 5 0 0 0-7-7l-2 2 M14 11a5 5 0 0 0-7 0l-4 4a5 5 0 0 0 7 7l2-2"
);
glyph!(CHECK, "M4 12l5 5L20 6");

fn switch_source(s: &mut State, online: bool) {
    if s.online != online {
        std::mem::swap(&mut s.input, &mut s.other_input);
        s.online = online;
        s.reveal_url = false;
        s.error = None;
    }
}

fn browse(t: Theme) -> El {
    row()
        .key("browse")
        .role("button")
        .label("选择配置文件")
        .center()
        .h(34.)
        .px(12.)
        .radius(6.)
        .fill(t.card)
        .border(1., t.card_border)
        .child(label("选择文件", 14., t.text))
        .on_press(|_: &mut State, tx: &mut Tx| {
            let options = FileDialogOptions {
                title: "选择 Clash 配置文件".into(),
                ..Default::default()
            }
            .filter("Clash YAML", &["yaml", "yml", "YAML", "YML"]);
            tx.open_file(options, |s: &mut State, result, _| match result {
                Ok(Some(path)) if !s.online && s.pending.is_none() => {
                    let Some(path) = path.to_str() else {
                        s.error = Some("文件路径无法显示，请重命名后重试".into());
                        return;
                    };
                    s.input = rune::TextEdit::new(path);
                    s.preview = None;
                    dispatch(s, "校验预览", &Command::Preview(String::new()));
                }
                Ok(_) => {}
                Err(_) => s.error = Some("无法打开文件选择器，请直接粘贴文件路径".into()),
            });
        })
}

fn stats(p: &crate::import::Preview, t: Theme, dark: bool, compact: bool) -> El {
    let light = if dark { 0.81 } else { 0.47 };
    let green = oklch(light, 0.11, 155.);
    let mut panel = col().w_full().gap(8.).child(
        row()
            .center_y()
            .gap(6.)
            .w_full()
            .child(icon(&CHECK, 16.).color(green))
            .child(label("校验通过", 14., green))
            .child(
                label(crate::saved::display_name(&p.source), 14., t.text)
                    .w(0.)
                    .grow(1.)
                    .elide_middle(),
            )
            .child(label("待应用", 14., t.text_secondary)),
    );
    let items = [
        ("静态节点", 255.),
        ("提供者", 184.),
        ("策略组", 303.),
        ("规则", 65.),
    ];
    let cols = if compact { 2 } else { 4 };
    for (labels, counts) in items.chunks(cols).zip(p.counts.chunks(cols)) {
        let mut line = row().w_full().gap(8.);
        for (&(name, hue), count) in labels.iter().zip(counts) {
            line = line.child(
                col()
                    .w(0.)
                    .grow(1.)
                    .center()
                    .py(8.)
                    .gap(3.)
                    .radius(7.)
                    .fill(oklch(if dark { 0.34 } else { 0.965 }, 0.018, hue))
                    .child(
                        text(count.to_string())
                            .font(ui_font(20., 600.))
                            .color(oklch(light, 0.13, hue)),
                    )
                    .child(label(name, 14., t.text_secondary)),
            );
        }
        panel = panel.child(line);
    }
    panel
}

pub(super) fn render(s: &State, t: Theme, dark: bool, compact: bool) -> El {
    let mut panel = section().gap(12.).child(heading("导入配置", t));
    if s.pending.is_some() {
        return panel;
    }
    let mut tabs = row().w_full().px(3.).py(3.).gap(4.).radius(8.).fill(t.bg);
    for (online, name, glyph) in [(false, "本地文件", &FILE), (true, "在线订阅", &LINK)] {
        let selected = s.online == online;
        let ink = if selected { t.text } else { t.text_secondary };
        let mut tab = row()
            .key(name)
            .role("button")
            .label(name)
            .w(0.)
            .grow(1.)
            .center()
            .h(32.)
            .gap(6.)
            .radius(6.)
            .on_press(move |s: &mut State| switch_source(s, online))
            .child(icon(glyph, 16.).color(if selected { blue() } else { ink }))
            .child(label(name, 14., ink));
        if selected {
            tab = tab.fill(t.card).border(1., t.card_border);
        }
        tabs = tabs.child(tab);
    }
    let hint = if s.online {
        "粘贴 HTTPS 订阅链接"
    } else {
        "输入文件路径"
    };
    let mut input = rune::text_input(&s.input, ui_font(14., 400.))
        .key(if s.online { "url" } else { "path" })
        .label(hint)
        .placeholder(hint, t.text_secondary)
        .w(0.)
        .grow(1.)
        .min_w(0.)
        .color(t.text)
        .on_edit(|s: &mut State| &mut s.input);
    let extra = if s.online {
        input = input.secure().revealed(s.reveal_url);
        action(if s.reveal_url { "隐藏" } else { "显示" }, t, |s| {
            s.reveal_url = !s.reveal_url
        })
    } else {
        browse(t)
    };
    panel = panel.child(tabs).child(
        row()
            .w_full()
            .center_y()
            .gap(8.)
            .h(44.)
            .px(6.)
            .radius(8.)
            .fill(t.bg)
            .border(1., t.card_border)
            .child(input)
            .child(extra),
    );
    let preview = s
        .preview
        .as_ref()
        .filter(|p| p.source == crate::import::normalize(&s.input.text));
    if let Some(p) = preview {
        panel = panel.child(stats(p, t, dark, compact));
    }
    let mut actions = row().w_full().gap(6.).center_y();
    if !s.input.text.is_empty() {
        actions = actions.child(
            action("清空", t, |s| {
                s.input = Default::default();
                s.preview = None;
                s.error = None;
                s.reveal_url = false;
            })
            .px(6.),
        );
    }
    let apply = if preview.is_some() {
        "应用预览"
    } else {
        "导入并应用"
    };
    actions = actions
        .child(spacer())
        .child(
            button(
                if preview.is_some() {
                    "重新校验"
                } else {
                    "校验预览"
                },
                Command::Preview(String::new()),
                t,
            )
            .px(8.)
            .h(34.),
        )
        .child(
            row()
                .key(apply)
                .label(apply)
                .role("button")
                .center()
                .h(34.)
                .px(10.)
                .radius(6.)
                .fill(oklch(0.53, 0.19, 256.))
                .on_press(move |s: &mut State| {
                    dispatch(s, apply, &Command::Import(String::new(), None))
                })
                .child(label(apply, 14., oklch(1., 0., 0.))),
        );
    panel.child(actions)
}

#[test]
fn tabs_keep_drafts_and_conceal_on_return() {
    let mut s = State::default();
    s.input = rune::TextEdit::new("/tmp/test.yaml");
    switch_source(&mut s, true);
    s.input = rune::TextEdit::new("https://example.org");
    s.reveal_url = true;
    switch_source(&mut s, false);
    assert_eq!(s.input.text, "/tmp/test.yaml");
    switch_source(&mut s, true);
    assert_eq!(s.input.text, "https://example.org");
    assert!(!s.reveal_url);
}
