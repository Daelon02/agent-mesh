//! Iced Tiny Skia 0.13 sends physical bounds AND a scale transform to
//! its SVG blitter. Keep SVGs as paths until the final viewport transform
//! instead. This also gives the compositor a single damage rectangle per icon.
use super::svg;
use iced::Rectangle;
use iced_tiny_skia::{geometry::Cache, Primitive};
use resvg::{tiny_skia as sk, usvg};

pub struct Asset {
    handle: svg::Handle,
    side: f32,
    pub(super) paths: Vec<(sk::Path, sk::Shader<'static>)>,
}

impl Asset {
    pub(super) fn new(bytes: &'static [u8]) -> Self {
        let mut asset = Self {
            handle: svg::Handle::from_memory(bytes),
            side: 1.,
            paths: Vec::new(),
        };
        if let Ok(tree) = usvg::Tree::from_data(bytes, &usvg::Options::default()) {
            asset.side = tree.size().width();
            asset.collect(tree.root());
        }
        asset
    }

    pub fn id(&self) -> u64 {
        self.handle.id()
    }

    // usvg resolves circles, rounded rectangles and inherited stroke styles.
    // Expand strokes once so even a horizontal line has non-empty bounds.
    fn collect(&mut self, group: &usvg::Group) {
        for node in group.children() {
            match node {
                usvg::Node::Group(group) => self.collect(group),
                usvg::Node::Path(path) => {
                    let mut add = |shape: sk::Path, paint: &usvg::Paint| {
                        let transform = path.abs_transform();
                        if let (Some(shape), Some(mut shader)) =
                            (shape.transform(transform), shader(paint))
                        {
                            shader.transform(transform);
                            self.paths.push((shape, shader));
                        }
                    };
                    if let Some(fill) = path.fill() {
                        add(path.data().clone(), fill.paint());
                    }
                    if let Some(stroke) = path.stroke() {
                        if let Some(outline) = path.data().stroke(&stroke.to_tiny_skia(), 4.) {
                            add(outline, stroke.paint());
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub fn geometry(&self, bounds: Rectangle, style: svg::Style) -> Cache {
        let scale = bounds.width.min(bounds.height) / self.side;
        let transform = sk::Transform::from_row(scale, 0., 0., scale, bounds.x, bounds.y);
        let primitives = self
            .paths
            .iter()
            .filter_map(|(path, source)| {
                let mut shader = match style.color {
                    Some(color) => {
                        let [r, g, b, a] = color.into_rgba8();
                        sk::Shader::SolidColor(sk::Color::from_rgba8(b, g, r, a))
                    }
                    None => source.clone(),
                };
                shader.transform(transform);
                Some(Primitive::Fill {
                    path: path.clone().transform(transform)?,
                    paint: sk::Paint {
                        shader,
                        ..Default::default()
                    },
                    rule: sk::FillRule::Winding,
                })
            })
            .collect();
        Cache {
            primitives,
            images: Default::default(),
            text: Default::default(),
            clip_bounds: bounds,
        }
    }
}

// Like iced_tiny_skia's own paints, native softbuffer pixels are BGRA.
fn shader(paint: &usvg::Paint) -> Option<sk::Shader<'static>> {
    let color = |c: usvg::Color| sk::Color::from_rgba8(c.blue, c.green, c.red, 255);
    match paint {
        usvg::Paint::Color(c) => Some(sk::Shader::SolidColor(color(*c))),
        usvg::Paint::LinearGradient(g) => sk::LinearGradient::new(
            sk::Point::from_xy(g.x1(), g.y1()),
            sk::Point::from_xy(g.x2(), g.y2()),
            g.stops()
                .iter()
                .map(|s| sk::GradientStop::new(s.offset().get(), color(s.color())))
                .collect(),
            sk::SpreadMode::Pad,
            g.transform(),
        ),
        _ => None,
    }
}
