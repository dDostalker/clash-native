use super::*;
use rune::{FileDialogOptions, Tx};

glyph!(
    LINK,
    "M10 13a5 5 0 0 0 7 0l4-4a5 5 0 0 0-7-7l-2 2 M14 11a5 5 0 0 0-7 0l-4 4a5 5 0 0 0 7 7l2-2"
);

fn switch_source(s: &mut State, online: bool) {
    if s.online != online {
        std::mem::swap(&mut s.input, &mut s.other_input);
        s.online = online;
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
                    s.error = None;
                }
                Ok(_) => {}
                Err(_) => s.error = Some("无法打开文件选择器，请直接粘贴文件路径".into()),
            });
        })
}

pub(super) fn render(s: &State, t: Theme) -> El {
    let mut title = row()
        .w_full()
        .center_y()
        .child(heading("导入配置", t))
        .child(spacer());
    if let Ok(root) = config_store::config_dir() {
        let path = root.join("profiles");
        title = title.child(
            row()
                .key("profiles-folder")
                .role("button")
                .label("打开订阅保存位置")
                .help(format!("打开订阅保存位置  {}", path.display()))
                .center()
                .w(34.)
                .h(34.)
                .radius(6.)
                .fill(t.bg)
                .child(icon(&FOLDER, 19.).color(blue()))
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if tx.open_path(path.clone()).is_err() {
                        s.error = Some("无法打开订阅保存目录".into());
                    }
                }),
        );
    }
    let mut panel = section().gap(12.).child(title);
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
    let input = rune::text_input(&s.input, ui_font(14., 400.))
        .key(if s.online { "url" } else { "path" })
        .label(hint)
        .placeholder(hint, t.text_secondary)
        .w(0.)
        .grow(1.)
        .min_w(0.)
        .color(t.text)
        .on_edit(|s: &mut State| &mut s.input);
    let mut field = row()
        .w_full()
        .center_y()
        .gap(8.)
        .h(44.)
        .px(6.)
        .radius(8.)
        .fill(t.bg)
        .border(1., t.card_border)
        .child(input);
    if !s.online {
        field = field.child(browse(t));
    }
    panel = panel.child(tabs).child(field);
    let apply = "保存并应用";
    let enabled = !s.input.text.trim().is_empty();
    let mut submit = row()
        .key(apply)
        .help("链接和节点凭据将以明文保存在本机")
        .label(apply)
        .role("button")
        .center()
        .h(34.)
        .px(10.)
        .radius(6.)
        .fill(oklch(0.53, 0.19, 256.))
        .gap(5.)
        .child(icon(&SAVED, 16.).color(oklch(1., 0., 0.)))
        .child(label(apply, 14., oklch(1., 0., 0.)));
    if enabled {
        submit = submit.on_press(move |s: &mut State| {
            dispatch(s, apply, &Command::Import(s.input.text.clone()))
        });
    } else {
        submit = submit.disabled(true).opacity(0.45);
    }
    panel.child(submit.w_full())
}

#[test]
fn tabs_keep_file_and_url_drafts() {
    let mut s = State {
        input: rune::TextEdit::new("/tmp/test.yaml"),
        ..Default::default()
    };
    switch_source(&mut s, true);
    s.input = rune::TextEdit::new("https://example.org");
    switch_source(&mut s, false);
    assert_eq!(s.input.text, "/tmp/test.yaml");
    switch_source(&mut s, true);
    assert_eq!(s.input.text, "https://example.org");
}
