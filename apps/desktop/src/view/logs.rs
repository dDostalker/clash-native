use super::{
    Color, El, State, Theme, action, divider, label, oklch, row, section, spacer, text, ui_font,
};
use core_model::LogLevel::{self, *};

fn badge(level: LogLevel, dark: bool) -> (&'static str, Color) {
    let lightness = if dark { 0.81 } else { 0.47 };
    let (name, chroma, hue) = match level {
        Trace => ("TRACE", 0.12, 305.),
        Debug => ("DEBUG", 0.10, 185.),
        Info => ("INFO", 0.15, 255.),
        Warning => ("WARN", 0.14, 70.),
        Error => ("ERROR", 0.18, 25.),
        Silent => ("SILENT", 0.02, 255.),
    };
    (name, oklch(lightness, chroma, hue))
}

pub(super) fn render(s: &State, t: Theme, dark: bool) -> El {
    let mut filters = row().w_full().gap(4.);
    for (name, level) in [
        ("全部", None),
        ("错误", Some(Error)),
        ("警告", Some(Warning)),
        ("信息", Some(Info)),
        ("调试", Some(Debug)),
        ("跟踪", Some(Trace)),
    ] {
        let color = level.map_or(t.text, |l| badge(l, dark).1);
        let mut tab = row()
            .w(0.)
            .grow(1.)
            .key(name)
            .role("button")
            .label(name)
            .center()
            .h(30.)
            .radius(6.)
            .on_press(move |s: &mut State| s.log_filter = level)
            .child(label(name, 14., color));
        if s.log_filter == level {
            tab = tab.fill(t.bg).border(1., color);
        }
        filters = filters.child(tab);
    }

    let mut entries = section().gap(10.);
    let mut count = 0;
    for entry in &s.logs {
        if s.log_filter.is_some_and(|l| l != entry.level) {
            continue;
        }
        count += 1;
        let (name, color) = badge(entry.level, dark);
        let line = format!("[{name}] {}", entry.payload);
        entries = entries.child(
            row()
                .key(format!("log-{count}"))
                .role("button")
                .label("复制此条日志")
                .help("点击复制此条日志")
                .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                    tx.copy_then(line.clone(), |s: &mut State, result, _| {
                        if result.is_ok() {
                            s.log_copied = Some(std::time::Instant::now());
                        } else {
                            s.log_copied = None;
                            s.error = Some("日志复制失败，请检查剪贴板权限".into());
                        }
                    });
                })
                .w_full()
                .gap(10.)
                .child(
                    row()
                        .w(64.)
                        .h(22.)
                        .center()
                        .radius(5.)
                        .border(1., color)
                        .child(text(name).font(ui_font(12., 600.)).color(color)),
                )
                .child(
                    label(&entry.payload, 14., t.text)
                        .w(0.)
                        .grow(1.)
                        .min_w(0.)
                        .wrap_anywhere(),
                ),
        );
    }
    if count == 0 {
        entries = entries.child(label("暂无该级别的日志", 14., t.text_secondary));
    }
    section()
        .child(filters)
        .child(
            row()
                .w_full()
                .center_y()
                .child(label(
                    if s.log_copied.is_some_and(|at| at.elapsed().as_millis() < 1800) {
                        "✓ 已复制日志".to_owned()
                    } else {
                        format!("显示 {count} / {} 条", s.logs.len())
                    },
                    14.,
                    t.text_secondary,
                ))
                .child(spacer())
                .child(action("清空全部日志", t, |s| {
                    s.logs.clear();
                    s.log_filter = None;
                })),
        )
        .child(divider(t))
        .child(entries)
}
