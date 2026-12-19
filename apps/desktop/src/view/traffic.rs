use rune::{Color, LineCap, Shape};
pub fn graph(
    [w, h]: [f32; 2],
    samples: &[(f32, u64, u64)],
    colors: [Color; 2],
    grid: Color,
) -> Shape {
    let mut plot = Shape::new();
    for i in 0..=4 {
        let y = 1. + (h - 2.) * i as f32 / 4.;
        plot = plot.line([0., y], [w, y], 0.65, LineCap::Butt, grid);
    }
    if samples.len() < 2 {
        return plot;
    }
    let peak = samples
        .iter()
        .map(|&(_, a, b)| a.max(b))
        .max()
        .unwrap_or(0)
        .max(1024) as f32;
    for (index, c) in colors.into_iter().enumerate() {
        let points: Vec<_> = samples
            .iter()
            .map(|&(age, d, u)| {
                let v = if index == 0 { d } else { u };
                [w * (1. - age), h - 2. - (h - 8.) * v as f32 / peak]
            })
            .collect();
        let mut area = points.clone();
        area.extend([[w, h], [points[0][0], h]]);
        plot = plot
            .fill(area, Color { a: 0.12, ..c })
            .stroke(points, 1.8, c);
    }
    plot
}
