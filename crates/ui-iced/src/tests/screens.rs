//! Exercise the actual Tiny Skia display lists, including Iced overlays.
use super::*;
use iced::{mouse::Cursor, Rectangle};
use iced_widget::graphics::{damage, text::Text, Viewport};

#[tokio::test]
async fn scrolling_long_chat_keeps_damage_bounded() -> AppResult<()> {
    let (e, mut sel) = fixture().await?;
    sel.split = None;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let mut data = Data::load(&e, sel).await?;
    let sample = concat!(
        "## Компоненти\n\n",
        "1. **Виберіть** `Desktop Build Support` у переліку платформ і підтвердьте, ",
        "що зміни успішно застосовані для кожного проєкту.\n",
        "2. Увімкніть `Universal Platform` для тестування. Перегляньте журнал, ",
        "щоб переконатися, що залежності встановлено.\n",
        "3. Збережіть налаштування для всіх цільових платформ.\n\n"
    );
    let history = (0..19)
        .map(|i| {
            let mut m = message(100 + i, CHAT, "");
            if i % 2 == 1 {
                m.role = MessageRole::User;
                m.content = "Як перевірити налаштування?".into()
            } else {
                m.content = sample.repeat(if i == 16 { 25 } else { 8 })
            }
            Arc::new(m)
        })
        .collect();
    data.history.insert(CHAT, history);
    app.feed.replace(data);
    for scale in [1., 1.5, 1.75] {
        check_scroll(&app, scale)?;
    }
    Ok(())
}

fn check_scroll(app: &App, scale: f32) -> AppResult<()> {
    let theme = view::theme(app.settings.values.theme_preset);
    let (w, h) = ((1320. * scale) as u32, (844. * scale) as u32);
    let viewport = Viewport::with_physical_size(Size::new(w, h), scale);
    let bounds = Rectangle::with_size(viewport.logical_size());
    let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
    let mut pix =
        tiny_skia::Pixmap::new(w, h).ok_or_else(|| AppError::Validation("pixels".into()))?;
    let mut mask = tiny_skia::Mask::new(w, h).ok_or_else(|| AppError::Validation("mask".into()))?;
    let mut ui = UserInterface::build(
        app.view(),
        viewport.logical_size(),
        Default::default(),
        &mut renderer,
    );
    let cursor = Cursor::Available(Point::new(830., 410.));
    let mut previous = Vec::new();
    for y in [0., 1., 3., 1., -1., -4.] {
        let events = [
            iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
                delta: iced::mouse::ScrollDelta::Lines { x: 0., y },
            }),
            iced::Event::Window(iced::window::Event::RedrawRequested(
                iced::time::Instant::now(),
            )),
        ];
        let _ = ui.update(
            &events,
            cursor,
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut Vec::new(),
        );
        ui.draw(
            &mut renderer,
            &theme,
            &iced_widget::core::renderer::Style {
                text_color: theme.palette().text,
            },
            cursor,
        );
        let current = renderer.layers();
        let rects = damage::group(
            damage::diff(
                &previous,
                current,
                |l| vec![l.bounds],
                iced_tiny_skia::Layer::damage,
            ),
            bounds,
        );
        previous = current.to_vec();
        renderer.draw(
            &mut pix.as_mut(),
            &mut mask,
            &viewport,
            &rects,
            theme.palette().background,
        );
        if y == 0. {
            continue;
        }
        // Bound repaint passes instead of timing the CI runner. Allow extra
        // regions for the scrollbar and action buttons entering the viewport.
        assert!(
            (1..=8).contains(&rects.len()),
            "scale {scale}, delta {y}: {rects:?}"
        );
        let mut full = pix.clone();
        renderer.draw(
            &mut full.as_mut(),
            &mut mask,
            &viewport,
            &[bounds],
            theme.palette().background,
        );
        let stale = pix
            .data()
            .iter()
            .zip(full.data())
            .position(|(a, b)| a.abs_diff(*b) > 2);
        assert!(
            stale.is_none(),
            "stale channel {stale:?}, scale {scale}, delta {y}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn structured_reply_with_code_math_and_table() -> AppResult<()> {
    let (e, mut selection) = fixture().await?;
    selection.split = None;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    app.settings.values.ui_language = UiLanguage::Ukrainian;
    let mut data = Data::load(&e, selection).await?;
    let answer = r#"# Огляд результатів

Використаємо **дані** з таблиці для $\alpha_i$ і \(x^2\).

| Етап | Стан | Кількість |
| :--- | :---: | ---: |
| Аналіз | **Готово** | 42 |
| Перевірка | ~~Чекає~~ | 8 |

> - [x] Зібрати дані
> - [ ] Перевірити результат

$$\frac{1}{n}\sum_{i=1}^{n} \sqrt{x_i^2 + 1} \Rightarrow \begin{pmatrix}a&b\\c&d\end{pmatrix}$$

~~~rust
fn total(items: &[u32]) -> u32 {
    items.iter().sum()
}
~~~"#;
    data.history
        .insert(CHAT, vec![Arc::new(message(55, CHAT, answer))]);
    app.feed.replace(data);
    capture(&app, 1320, 950, "ux5")?;
    check_selection(&app)?;
    check_multi_block_copy(&app)?;
    let labels = check_frame(&app, "ux5-hover", &[(288., 178.), (26., 76.)], 1.5, None)?;
    assert!(labels.iter().any(|s| s == "Копіювати LaTeX"));
    Ok(())
}

pub(super) fn paragraph_origin(renderer: &mut iced::Renderer, prefix: &str) -> AppResult<Point> {
    paragraph_in_region(renderer, prefix, f32::NEG_INFINITY)
}

pub(super) fn paragraph_in_region(
    renderer: &mut iced::Renderer,
    prefix: &str,
    min_x: f32,
) -> AppResult<Point> {
    renderer
        .layers()
        .iter()
        .flat_map(|layer| layer.text.iter().flat_map(|batch| batch.as_slice()))
        .find_map(|text| {
            let Text::Paragraph {
                paragraph,
                position,
                transformation,
                ..
            } = text
            else {
                return None;
            };
            paragraph
                .upgrade()?
                .buffer()
                .lines
                .first()?
                .text()
                .starts_with(prefix)
                .then_some(*position * *transformation)
                .filter(|p| p.x >= min_x)
        })
        .ok_or_else(|| AppError::Validation("missing selectable paragraph".into()))
}
#[derive(Default)]
struct TestClipboard(Vec<String>);
impl iced::advanced::Clipboard for TestClipboard {
    fn read(&self, _: iced::advanced::clipboard::Kind) -> Option<String> {
        None
    }
    fn write(&mut self, _: iced::advanced::clipboard::Kind, value: String) {
        self.0.push(value);
    }
}

fn copy_event() -> iced::Event {
    use iced::keyboard::{
        self,
        key::{Code, Physical},
    };
    iced::Event::Keyboard(keyboard::Event::KeyPressed {
        repeat: false,
        key: keyboard::Key::Character("с".into()),
        modified_key: keyboard::Key::Character("С".into()),
        physical_key: Physical::Code(Code::KeyC),
        modifiers: keyboard::Modifiers::CTRL,
        location: keyboard::Location::Standard,
        text: None,
    })
}

fn check_selection(app: &App) -> AppResult<()> {
    use iced::mouse::{Button, Event};
    let viewport = Viewport::with_physical_size(Size::new(1320, 950), 1.);
    let theme = view::theme(app.settings.values.theme_preset);
    let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
    let mut ui = UserInterface::build(
        app.view(),
        viewport.logical_size(),
        Default::default(),
        &mut renderer,
    );
    let before = render_surface(&mut ui, &mut renderer, &theme, &viewport)?;
    let origin = paragraph_origin(&mut renderer, "Використаємо")?;
    let start = Point::new(origin.x + 1., origin.y + 10.);
    let end = Point::new(origin.x + 170., start.y);
    for (point, event) in [
        (start, Event::ButtonPressed(Button::Left)),
        (end, Event::CursorMoved { position: end }),
        (end, Event::ButtonReleased(Button::Left)),
    ] {
        let _ = ui.update(
            &[iced::Event::Mouse(event)],
            Cursor::Available(point),
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut Vec::new(),
        );
    }
    let selected = render_surface(&mut ui, &mut renderer, &theme, &viewport)?;
    let changed = before
        .pixels()
        .iter()
        .zip(selected.pixels())
        .filter(|(a, b)| a != b)
        .count();
    assert!(changed > 1000, "missing selection highlight");
    snapshot("selection", 1., selected)?;
    let _ = ui.update(
        &[iced::Event::Mouse(Event::ButtonPressed(Button::Left))],
        Cursor::Available(Point::new(900., 720.)),
        &mut renderer,
        &mut iced::advanced::clipboard::Null,
        &mut Vec::new(),
    );
    let after = render_surface(&mut ui, &mut renderer, &theme, &viewport)?;
    assert!(
        before.data() == after.data(),
        "selection remained after outside click"
    );
    Ok(())
}

fn check_multi_block_copy(app: &App) -> AppResult<()> {
    use iced::mouse::{Button, Event};
    let viewport = Viewport::with_physical_size(Size::new(1320, 950), 1.);
    let theme = view::theme(app.settings.values.theme_preset);
    let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
    let mut ui = UserInterface::build(
        app.view(),
        viewport.logical_size(),
        Default::default(),
        &mut renderer,
    );
    let _ = render_surface(&mut ui, &mut renderer, &theme, &viewport)?;
    let first = paragraph_origin(&mut renderer, "Використаємо")?;
    let code = paragraph_origin(&mut renderer, "fn total")?;
    let start = Point::new(first.x + 1., first.y + 9.);
    let end = Point::new(code.x + 1., code.y + 2. * 21. + 8.);
    let expected = concat!(
        "Використаємо дані з таблиці для $\\alpha_i$ і $x^2$.\n\n",
        "Етап\tСтан\tКількість\nАналіз\tГотово\t42\nПеревірка\tЧекає\t8\n",
        "☑ Зібрати дані\n☐ Перевірити результат\n\n",
        r"$$\frac{1}{n}\sum_{i=1}^{n} \sqrt{x_i^2 + 1} \Rightarrow \begin{pmatrix}a&b\\c&d\end{pmatrix}$$",
        "\n\nfn total(items: &[u32]) -> u32 {\n    items.iter().sum()\n"
    );
    for (from, to) in [(start, end), (end, start)] {
        let mut clip = TestClipboard::default();
        for (point, event) in [
            (from, iced::Event::Mouse(Event::ButtonPressed(Button::Left))),
            (to, iced::Event::Mouse(Event::CursorMoved { position: to })),
            (to, iced::Event::Mouse(Event::ButtonReleased(Button::Left))),
            (to, copy_event()),
        ] {
            let _ = ui.update(
                &[event],
                Cursor::Available(point),
                &mut renderer,
                &mut clip,
                &mut Vec::new(),
            );
        }
        let selected = render_surface(&mut ui, &mut renderer, &theme, &viewport)?;
        snapshot("multi-block", 1., selected)?;
        assert_eq!(clip.0, [expected]);
    }
    Ok(())
}

fn labels(renderer: &mut iced::Renderer) -> Vec<String> {
    let mut values = Vec::new();
    for layer in renderer.layers() {
        for text in layer.text.iter().flat_map(|item| item.as_slice()) {
            match text {
                Text::Paragraph { paragraph, .. } => {
                    if let Some(p) = paragraph.upgrade() {
                        values.extend(p.buffer().lines.iter().map(|line| line.text().to_owned()));
                    }
                }
                Text::Cached { content, .. } => values.push(content.clone()),
                _ => {}
            }
        }
    }
    values
}

fn draw_screen(app: &App, name: &str, points: &[(f32, f32)]) -> AppResult<Vec<String>> {
    check_scales(app, name, points, None)
}

fn check_scales(
    app: &App,
    name: &str,
    points: &[(f32, f32)],
    click: Option<Point>,
) -> AppResult<Vec<String>> {
    let baseline = check_frame(app, name, points, 1.0, click)?;
    for scale in [1.5, 1.75] {
        check_frame(app, name, points, scale, click)?;
    }
    Ok(baseline)
}

fn snapshot(name: &str, scale: f32, mut frame: tiny_skia::Pixmap) -> AppResult<()> {
    if let Some(dir) = std::env::var_os("MESH_UI_SNAPSHOTS") {
        for px in frame.data_mut().as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let prefix = if scale > 1.25 {
            format!("{:.0}-", scale * 100.)
        } else {
            String::new()
        };
        frame
            .save_png(PathBuf::from(dir).join(format!("{prefix}{name}.png")))
            .map_err(|err| AppError::Validation(err.to_string()))?;
    }
    Ok(())
}

fn check_frame(
    app: &App,
    name: &str,
    points: &[(f32, f32)],
    scale: f32,
    click: Option<Point>,
) -> AppResult<Vec<String>> {
    let w = (1060. * scale).round() as u32;
    let h = (690. * scale).round() as u32;
    let viewport = Viewport::with_physical_size(Size::new(w, h), scale);
    let size = viewport.logical_size();
    let bounds = Rectangle::with_size(size);
    let theme = view::theme(app.settings.values.theme_preset);
    let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
    let mut ui = UserInterface::build(app.view(), size, Default::default(), &mut renderer);
    let mut pix =
        tiny_skia::Pixmap::new(w, h).ok_or_else(|| AppError::Validation("pixmap".into()))?;
    let mut mask = tiny_skia::Mask::new(w, h).ok_or_else(|| AppError::Validation("mask".into()))?;
    if let Some(p) = click {
        use iced::mouse::{Button, Event};
        let _ = ui.update(
            &[
                iced::Event::Mouse(Event::CursorMoved { position: p }),
                iced::Event::Mouse(Event::ButtonPressed(Button::Left)),
                iced::Event::Mouse(Event::ButtonReleased(Button::Left)),
            ],
            Cursor::Available(p),
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut Vec::new(),
        );
    }
    let mut previous = Vec::new();
    let mut seen = Vec::new();
    for &(x, y) in [(0., 0.)].iter().chain(points).chain(&[(0., 0.)]) {
        let position = Point::new(x, y);
        let cursor = Cursor::Available(position);
        let _ = ui.update(
            &[iced::Event::Mouse(iced::mouse::Event::CursorMoved {
                position,
            })],
            cursor,
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut Vec::new(),
        );
        ui.draw(
            &mut renderer,
            &theme,
            &iced_widget::core::renderer::Style {
                text_color: theme.palette().text,
            },
            cursor,
        );
        let current = renderer.layers();
        let rects = if previous.is_empty() {
            vec![bounds]
        } else {
            damage::group(
                damage::diff(
                    &previous,
                    current,
                    |l| vec![l.bounds],
                    iced_tiny_skia::Layer::damage,
                ),
                bounds,
            )
        };
        previous = current.to_vec();
        seen.extend(labels(&mut renderer));
        renderer.draw(
            &mut pix.as_mut(),
            &mut mask,
            &viewport,
            &rects,
            theme.palette().background,
        );
        let mut full = pix.clone();
        renderer.draw(
            &mut full.as_mut(),
            &mut mask,
            &viewport,
            &[bounds],
            theme.palette().background,
        );
        let max = pix
            .data()
            .iter()
            .zip(full.data())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or_default();
        // Integer compositing may round antialiased edges by 1–2 channel
        // levels. Stale strokes and pixels bleeding through a popup exceed this.
        assert!(
            max <= 2,
            "{name} at ({x}, {y}), scale {scale}: channel error {max}"
        );
        if points.first() == Some(&(x, y)) {
            if matches!(name, "tooltips" | "scaled-tooltips") {
                // A full and incremental frame can agree but both draw
                // a glyph outside its control when DPI scales only the path.
                // Check the bright attachment cross inside the composer.
                let cx = (362. * scale).round() as u32;
                let cy = (645. * scale).round() as u32;
                let lit = (cy - 3..=cy + 3)
                    .flat_map(|y| (cx - 3..=cx + 3).map(move |x| (x, y)))
                    .filter_map(|(x, y)| full.pixel(x, y))
                    .filter(|pixel| pixel.green() > 145)
                    .count();
                assert!(lit >= 6, "Missing attachment icon at scale {scale}");
            }
            snapshot(name, scale, full)?;
        }
    }
    seen.sort();
    seen.dedup();

    Ok(seen)
}

// Tiny Skia resets its damage history when the backing surface changes size,
// but Iced keeps the widget tree and canvas caches across a relayout.
fn render_surface(
    ui: &mut UserInterface<'_, Msg, iced::Theme, iced::Renderer>,
    renderer: &mut iced::Renderer,
    theme: &iced::Theme,
    viewport: &Viewport,
) -> AppResult<tiny_skia::Pixmap> {
    let Size { width, height } = viewport.physical_size();
    let mut frame = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| AppError::Validation("pixmap".into()))?;
    let mut mask =
        tiny_skia::Mask::new(width, height).ok_or_else(|| AppError::Validation("mask".into()))?;
    ui.draw(
        renderer,
        theme,
        &iced_widget::core::renderer::Style {
            text_color: theme.palette().text,
        },
        Cursor::Unavailable,
    );
    renderer.draw(
        &mut frame.as_mut(),
        &mut mask,
        viewport,
        &[Rectangle::with_size(viewport.logical_size())],
        theme.palette().background,
    );
    Ok(frame)
}

fn resize_sequence(app: &App, name: &str) -> AppResult<()> {
    let steps = [1.5_f32, 1.75].into_iter().flat_map(|scale| {
        let min_w = (1060. * scale).round() as u32;
        let min_h = (690. * scale).round() as u32;
        let wide = (1320. * scale) as u32;
        let tall = (840. * scale) as u32;
        [
            (wide, tall),
            // Full HD can leave less than the requested logical minimum
            // when the window is maximized on a high-DPI display.
            (1920, 1080),
            (min_w, tall),
            (min_w, min_h),
            (min_w + 1, min_h + 1),
            (wide, min_h),
            (wide, tall),
        ]
        .map(|(w, h)| (Viewport::with_physical_size(Size::new(w, h), scale), None))
    });
    check_sequence(app, name, steps, |_, size| {
        format!("resize-{name}-{}x{}", size.width, size.height)
    })
}

fn monitor_sequence(app: &App, name: &str) -> AppResult<()> {
    // Visit every directed pair, including immediate returns across the seam.
    // Winit can deliver ScaleFactorChanged before the physical resize.
    let scales = [
        100, 125, 150, 175, 100, 150, 100, 175, 125, 175, 150, 125, 100,
    ];
    let physical = |percent: u32| Size::new(1320 * percent / 100, 840 * percent / 100);
    let initial = (Viewport::with_physical_size(physical(100), 1.), None);
    let crossings = scales.windows(2).enumerate().flat_map(|(index, pair)| {
        let scale = pair[1] as f32 / 100.;
        let position = Point::new(if index % 2 == 0 { -1200. } else { 50. }, 40.);
        [
            (
                Viewport::with_physical_size(physical(pair[0]), scale),
                Some(position),
            ),
            (Viewport::with_physical_size(physical(pair[1]), scale), None),
        ]
    });
    check_sequence(
        app,
        name,
        std::iter::once(initial).chain(crossings),
        |step, _| format!("monitor-{name}-{step:02}"),
    )
}

fn check_sequence(
    app: &App,
    name: &str,
    steps: impl IntoIterator<Item = (Viewport, Option<Point>)>,
    frame_name: impl Fn(usize, Size<u32>) -> String,
) -> AppResult<()> {
    let theme = view::theme(app.settings.values.theme_preset);
    let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
    let mut ui = UserInterface::build(
        app.view(),
        Size::new(1320., 840.),
        Default::default(),
        &mut renderer,
    );
    for (step, (viewport, movement)) in steps.into_iter().enumerate() {
        let scale = viewport.scale_factor();
        let Size {
            width: w,
            height: h,
        } = viewport.physical_size();
        let size = viewport.logical_size();
        ui = ui.relayout(size, &mut renderer);
        let event = match movement {
            Some(position) => iced::window::Event::Moved(position),
            None => iced::window::Event::Resized(size),
        };
        let _ = ui.update(
            &[iced::Event::Window(event)],
            Cursor::Unavailable,
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut Vec::new(),
        );
        let resized = render_surface(&mut ui, &mut renderer, &theme, &viewport)?;
        let label = frame_name(step, viewport.physical_size());
        // A fresh layout can have the same clipping bug as a reused one.
        // Check the controls themselves in the intermediate DPI frame.
        if movement.is_some() {
            let layers = renderer.layers();
            match name {
                "graph" => assert!(
                    layers.iter().any(|layer| !layer.primitives.is_empty()
                        && layer.bounds.width > 200.
                        && layer.bounds.y < 80.),
                    "{label}: toolbar pushed graph down"
                ),
                "chat" | "split" => {
                    let icons = layers
                        .iter()
                        .filter(|layer| {
                            let b = layer.bounds;
                            !layer.primitives.is_empty()
                                && b.x > 316.
                                && b.y < 44.
                                && b.width >= 18.
                                && b.height >= 18.
                        })
                        .count();
                    // Pin and inspector per pane plus one split toggle.
                    assert_eq!(icons, if name == "split" { 5 } else { 3 }, "{label}");
                }
                _ => {}
            }
        }
        let mut fresh = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
        let mut reference = UserInterface::build(app.view(), size, Default::default(), &mut fresh);
        let expected = render_surface(&mut reference, &mut fresh, &theme, &viewport)?;
        let difference = resized
            .data()
            .iter()
            .zip(expected.data())
            .filter(|(a, b)| a.abs_diff(**b) > 2)
            .count();
        if difference > 0 {
            snapshot(&format!("reference-{label}"), scale, expected)?;
        }
        snapshot(&label, scale, resized)?;
        assert_eq!(difference, 0, "{label} at {w}x{h}, scale {scale}");
    }
    Ok(())
}

#[tokio::test]
async fn resizing_keeps_canvas_and_overlays_aligned() -> AppResult<()> {
    exercise_window(resize_sequence).await
}

#[tokio::test]
async fn moving_between_monitors_keeps_canvas_and_overlays_aligned() -> AppResult<()> {
    exercise_window(monitor_sequence).await
}

async fn exercise_window(check: fn(&App, &str) -> AppResult<()>) -> AppResult<()> {
    let (engine, mut selection) = fixture().await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(engine.clone());
    app.settings.values.ui_language = UiLanguage::Ukrainian;
    let _ = app.update(Msg::Loaded(Ok(Arc::new(
        Data::load(&engine, selection).await?,
    ))));
    check(&app, "split")?;
    selection.split = None;
    let _ = app.update(Msg::Loaded(Ok(Arc::new(
        Data::load(&engine, selection).await?,
    ))));
    check(&app, "chat")?;
    let _ = app.update(Msg::Palette(palette::Input::Toggle));
    check(&app, "palette")?;
    let _ = app.update(Msg::Palette(palette::Input::Close));
    let _ = app.update(Msg::Tab(Tab::Graph));
    check(&app, "graph")?;
    let _ = app.update(Msg::Tab(Tab::Settings));
    check(&app, "settings")
}

#[tokio::test]
async fn ukrainian_screens_and_hover_repaints() -> AppResult<()> {
    let (e, mut s) = fixture().await?;
    s.split = None;
    let ws = e.get_agent(A).await?.workspace_id;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    app.settings.values.ui_language = UiLanguage::Ukrainian;
    for source in [
        limits::Source::Codex,
        limits::Source::Antigravity,
        limits::Source::Claude,
    ] {
        let key = app.limits.request_id(source)?;
        let _ = app.update(Msg::Limits(limits::Input::Loaded(
            source,
            key,
            Ok(Arc::new(e.agent_usage(A).await?)),
        )));
    }
    let hover = draw_screen(
        &app,
        "tooltips",
        &[
            (286., 244.),
            (288., 178.),
            (26., 76.),
            (26., 122.),
            (26., 166.),
            (27., 615.),
            (26., 656.),
            (235., 29.),
            (281., 31.),
            (292., 67.),
            (1033., 22.),
            (567., 21.),
            (866., 22.),
            (966., 21.),
            (358., 645.),
            (1018., 646.),
        ],
    )?;
    for phrase in [
        "Чати",
        "Вхідні",
        "Граф",
        "Журнали",
        "Налаштування · Ctrl+,",
        "Параметри чату",
        "Параметри проєкту",
        "Меню агента",
        "Палітра команд",
        "Імпортувати чати",
        "Пошук чатів · Ctrl+F",
        "Інспектор",
        "Додати файли чи зображення",
        "Надіслати",
    ] {
        assert!(
            hover.iter().any(|label| label == phrase),
            "Missing tooltip {phrase}"
        );
    }
    let models = check_scales(
        &app,
        "model-picker",
        &[(428., 614.), (432., 581.), (420., 649.)],
        Some(Point::new(433., 651.)),
    )?;
    assert!(models.iter().any(|label| label == "Типова модель"));
    check_scales(
        &app,
        "provider-picker",
        &[(130., 97.), (152., 145.), (240., 181.)],
        Some(Point::new(188., 66.)),
    )?;
    check_frame(
        &app,
        "scaled-tooltips",
        &[
            (287., 244.),
            (288., 178.),
            (26., 76.),
            (235., 29.),
            (1033., 22.),
        ],
        1.25,
        None,
    )?;
    let anchor = Rectangle {
        x: 273.,
        y: 230.,
        width: 30.,
        height: 30.,
    };
    let group = ChatGroup::Project(ws);
    let dialogs = [
        ("chat-menu", Dialog::Organize(CHAT, anchor)),
        ("project-menu", Dialog::GroupOptions(group.clone(), anchor)),
        ("rename-group", Dialog::RenameGroup(group)),
        ("new-project", Dialog::Project),
        ("new-agent", Dialog::Agent(None)),
        ("edit-agent", Dialog::Agent(Some(B))),
        ("new-chat", Dialog::Chat(None)),
        ("rename-chat", Dialog::Chat(Some(CHAT))),
        ("delete", Dialog::Remove(Entity::Chat(CHAT))),
        ("delete-agent", Dialog::Remove(Entity::Agent(B))),
        ("delete-project", Dialog::Remove(Entity::Workspace(ws))),
        ("discard", Dialog::DiscardDraft(CHAT)),
        (
            "clear-all",
            Dialog::DiscardDrafts(drafts::Scope::All, Arc::from([CHAT, PEER])),
        ),
        (
            "clear-some",
            Dialog::DiscardDrafts(drafts::Scope::Selected, Arc::from([CHAT])),
        ),
    ];
    let samples = [
        (402., 335.),
        (577., 315.),
        (669., 404.),
        (718., 466.),
        (288., 243.),
    ];
    for (name, dialog) in dialogs {
        let _ = app.update(Msg::Open(dialog));
        let menu = draw_screen(&app, name, &samples)?;
        assert!(menu.iter().any(|line| line
            == if matches!(name, "chat-menu" | "project-menu") {
                "Перейменувати"
            } else {
                "Скасувати"
            }));
        if name == "project-menu" {
            assert!(menu.iter().any(|line| line == "Закріпити проєкт"));
        }
        if name == "chat-menu" {
            assert!(menu.iter().any(|line| line == "Видалити чат"));
            let groups = check_scales(
                &app,
                "group-picker",
                &[(402., 480.), (401., 523.), (404., 566.)],
                Some(Point::new(410., 441.)),
            )?;
            assert!(groups.iter().any(|line| line == "+ Нова папка"));
        }
        check_frame(&app, &format!("scaled-{name}"), &samples[..2], 1.25, None)?;
        let _ = app.update(Msg::Close);
    }
    for (name, id) in [
        ("import-chatgpt", B),
        ("import-claude", C),
        ("import-agy", A),
    ] {
        let _ = app.update(Msg::Import(import::Input::Open(id)));
        draw_screen(&app, name, &samples)?;
        let _ = app.update(Msg::Import(import::Input::Close));
    }
    let _ = app.update(Msg::ShowAgent(
        B,
        Rectangle {
            x: 1018.,
            y: 8.,
            ..anchor
        },
    ));
    let agent = draw_screen(
        &app,
        "agent-menu",
        &[
            (875., 65.),
            (885., 105.),
            (894., 138.),
            (910., 180.),
            (1033., 22.),
        ],
    )?;
    let _ = app.update(Msg::Close);
    for item in ["Оновити моделі", "Перевірити", "Увійти", "Вийти"]
    {
        assert!(agent.iter().any(|line| line == item));
    }
    let _ = app.update(Msg::Palette(palette::Input::Toggle));
    draw_screen(&app, "palette", &samples)?;
    let _ = app.update(Msg::Palette(palette::Input::Close));
    let _ = app.update(Msg::Limits(limits::Input::Open(limits::Source::Codex)));
    let usage = draw_screen(
        &app,
        "limits",
        &[(130., 360.), (160., 460.), (270., 560.), (103., 657.)],
    )?;
    for item in [
        "Тижневий ліміт",
        "5 год",
        "Оновлення через 1 год 24 хв",
        "Оновлення через 3 дн. 4 год",
    ] {
        assert!(usage.iter().any(|line| line == item));
    }
    let _ = app.update(Msg::Limits(limits::Input::Close));
    for (name, page) in [
        ("artifacts", view::InspectorTab::Artifacts),
        ("lineage", view::InspectorTab::Lineage),
    ] {
        let _ = app.update(Msg::Inspect(CHAT, page));
        draw_screen(&app, name, &[(1033., 22.), (895., 70.), (940., 251.)])?;
    }
    app.inspector = None;
    let _ = app.update(Msg::Artifact(artifact::Input::Open(
        artifact::Source::Code {
            label: "Code".into(),
            body: "let x = 1;".into(),
        },
    )));
    draw_screen(&app, "code", &samples)?;
    let _ = app.update(Msg::Close);
    let id = app.feed.data.history[&CHAT][0].id;
    let preview = AttachmentPreview {
        name: "old.png".into(),
        size: 8,
        thumbnail: Some(vec![255; (4 * PREVIEW_SIDE * PREVIEW_SIDE) as usize].into()),
    };
    app.feed
        .data
        .attachments
        .insert(id, vec![(&preview).into()]);
    let _ = app.update(Msg::Viewer(viewer::Input::Open(viewer::Target::Sent(
        id, 0,
    ))));
    if let Some(v) = app.viewer.as_mut() {
        v.display = viewer::Display::Preview("Preview only · original was not saved");
    }
    draw_screen(&app, "viewer", &[(1030., 25.), (480., 316.)])?;
    let _ = app.update(Msg::Viewer(viewer::Input::Close));
    let _ = app.update(Msg::Artifact(artifact::Input::Open(
        artifact::Source::File {
            message: id,
            ordinal: 0,
            name: "example.docx".into(),
        },
    )));
    if let Some(p) = app.artifact.as_mut() {
        p.content = artifact::Content::Text("Приклад документа".into());
    }
    draw_screen(&app, "document", &samples)?;
    let _ = app.update(Msg::Close);
    s.split = Some(PEER);
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    draw_screen(&app, "split", &samples)?;
    app.feed.data.graph.pending_approvals.push(approval());
    for (tab, name) in [
        (Tab::Inbox, "inbox"),
        (Tab::Graph, "graph"),
        (Tab::Logs, "logs"),
    ] {
        let _ = app.update(Msg::Tab(tab));
        if tab == Tab::Graph {
            check_frame(&app, "scaled-graph", &samples, 1.25, None)?;
        }
        draw_screen(
            &app,
            name,
            &[(335., 113.), (420., 113.), (865., 215.), (66., 33.)],
        )?;
    }
    let _ = app.update(Msg::Tab(Tab::Chats));
    let _ = app.update(Msg::Paste(CHAT, "Текст чернетки".into()));
    let _ = app.update(Msg::ChatFilter(ChatFilter::Drafts));
    let _ = app.update(Msg::CheckDraft(CHAT, true));
    let drafts = draw_screen(&app, "draft-list", &[(151., 146.), (239., 147.)])?;
    assert!(drafts.iter().any(|line| line == "Очистити всі"));
    let _ = app.update(Msg::Tab(Tab::Settings));
    use settings::Section::*;
    for (section, name) in [
        (General, "general"),
        (Appearance, "appearance"),
        (Accounts, "accounts"),
        (Routing, "routing"),
        (Agents, "agents"),
        (Storage, "storage"),
        (Updates, "updates"),
    ] {
        let _ = app.update(Msg::Settings(settings::Input::Section(section)));
        let screen = draw_screen(
            &app,
            name,
            &[
                (120., 90.),
                (426., 183.),
                (501., 236.),
                (766., 168.),
                (926., 202.),
            ],
        )?;
        assert!(screen.iter().any(|label| label == "Налаштування"));
        if section == Appearance {
            assert!(screen.iter().any(|label| label == "Графіт і м’ята"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn context_meter_summary_editor_and_tool_artifacts_in_both_languages() -> AppResult<()> {
    use crate::context::Input;
    let (e, mut selection) = fixture().await?;
    selection.split = None;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let mut data = Data::load(&e, selection).await?;
    assert!(data.budgets.contains_key(&CHAT));
    data.budgets.insert(
        CHAT,
        ContextBreakdown {
            history_tokens: 17_000,
            ..Default::default()
        },
    );
    data.summaries.insert(
        CHAT,
        ChatSummary {
            chat_id: CHAT,
            through_message_id: MessageId(CHAT.0),
            summary_text: "Goal / Мета".into(),
            token_estimate: 4,
            updated_at: 1,
        },
    );
    data.outputs.insert(
        CHAT,
        vec![ToolArtifact {
            chat_id: CHAT,
            run_id: RunId(CHAT.0),
            call_id: ToolCallId(CHAT.0),
            label: "docs.search".into(),
        }],
    );
    app.feed.replace(data);
    app.selection = selection;
    for (lang, suffix) in [(UiLanguage::English, "en"), (UiLanguage::Ukrainian, "uk")] {
        app.settings.values.ui_language = lang;
        app.inspector = Some((CHAT, view::InspectorTab::Lineage));
        capture(&app, 1320, 900, &format!("context-{suffix}"))?;
        let _ = app.update(Msg::Context(Input::Edit(CHAT)));
        assert!(app.context.editors.contains_key(&CHAT));
        capture(&app, 1060, 690, "")?;
        let _ = app.update(Msg::Context(Input::Discard(CHAT)));
        app.inspector = Some((CHAT, view::InspectorTab::Artifacts));
        capture(&app, 1320, 900, &format!("outputs-{suffix}"))?;
    }
    Ok(())
}

#[tokio::test]
async fn decision_quality_graph_memory_pin_and_budget_bilingual() -> AppResult<()> {
    use crate::memory::Input;
    let (e, mut sel) = fixture().await?;
    sel.split = None;
    let ws = e.get_agent(A).await?.workspace_id;
    e.set_fan_in_policy(C, FanInPolicy::WaitForAllUpstream)
        .await?;
    let link = e
        .create_edge_with_format(
            A,
            C,
            EdgeMode::Auto { max_hops: 3 },
            None,
            HandoffFormat::StructuredBrief,
        )
        .await?;
    let source = MessageId(uuid::Uuid::from_u128(10));
    e.pin_message_as_decision(ws, source, MemoryKind::Decision, "Pilot")
        .await?;
    let mut d = Data::load(&e, sel).await?;
    d.graph.fan_in_waiting.push(orchestrator::FanInWaiting {
        target_agent_id: C,
        received: 1,
        expected: 2,
    });
    let tokens = d.budgets[&CHAT].memory_tokens;
    assert!(tokens > 0);
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    app.selection = sel;
    app.feed.replace(d);
    for (lang, suffix) in [(UiLanguage::English, "en"), (UiLanguage::Ukrainian, "uk")] {
        app.settings.values.ui_language = lang;
        app.tab = Tab::Graph;
        app.graph.edit(&app.feed.data, Some(link.id));
        assert_eq!(app.graph.editor.format, HandoffFormat::StructuredBrief);
        capture(&app, 1320, 840, &format!("council-{suffix}"))?;
        let graph = check_frame(&app, "graph-wait", &[], 1., None)?;
        assert!(graph.iter().any(|s| s.contains(lang.tr("Run now"))));
        app.tab = Tab::Inbox;
        capture(&app, 1060, 690, &format!("waiting-{suffix}"))?;
        app.tab = Tab::Chats;
        app.inspector = None;
        let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
        let mut ui = UserInterface::build(
            app.view(),
            Size::new(1060., 690.),
            Default::default(),
            &mut renderer,
        );
        ui.draw(
            &mut renderer,
            &view::theme(app.settings.values.theme_preset),
            &Default::default(),
            Cursor::Unavailable,
        );
        let p = paragraph_origin(&mut renderer, "~")?;
        let pin = paragraph_origin(&mut renderer, lang.tr("Pin decision"))?;
        drop(ui);
        let tooltip = check_frame(
            &app,
            &format!("meter-{suffix}"),
            &[(p.x + 3., p.y + 3.)],
            1.,
            None,
        )?;
        let expected = format!("{} {tokens}", lang.tr("Memory"));
        assert!(tooltip.iter().any(|line| line.contains(&expected)));
        let at = Point::new(pin.x + 3., pin.y + 3.);
        assert!(
            matches!(gesture(&app,at,at).as_slice(),[Msg::Memory(Input::New(CHAT,Some(id)))] if *id==source)
        );
        let _ = app.update(Msg::Memory(Input::New(CHAT, Some(source))));
        assert!(app
            .memory
            .as_ref()
            .is_some_and(|ed| ed.body.text().contains("customer cohort")));
        capture(&app, 1320, 900, &format!("pin-{suffix}"))?;
        let _ = app.update(Msg::Memory(Input::Cancel));
        capture(&app, 1060, 690, &format!("memory-{suffix}"))?;
    }
    Ok(())
}

#[tokio::test]
async fn execution_guardrails_bilingual_gate_inbox_replay_and_budget() -> AppResult<()> {
    let (e, mut sel) = fixture().await?;
    sel.split = None;
    let mut a = e.get_agent(A).await?;
    let dir = std::env::current_dir()?.display().to_string();
    a.verification_gate = Some(VerificationGateConfig {
        rule: VerificationRule::Command {
            program: "cargo".into(),
            args: vec!["check".into()],
            working_dir: dir.clone(),
            approval: GateApprovalPolicy::AskInInbox,
        },
        max_retries: 2,
    });
    e.update_agent(&a).await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    app.selection = sel;
    app.feed.replace(Data::load(&e, sel).await?);
    let request = orchestrator::VerificationApproval {
        id: VerificationId(Uuid::now_v7()),
        agent_id: A,
        chat_id: CHAT,
        run_id: RUN,
        program: "cargo".into(),
        args: vec!["check".into()],
        working_dir: dir,
    };
    let n = app
        .mission
        .count(&app.feed.data.graph, mission::Filter::All);
    app.feed.apply(Some(Event::VerificationApprovalRequested {
        request: request.clone(),
    }));
    assert_eq!(
        app.mission
            .count(&app.feed.data.graph, mission::Filter::All),
        n + 1
    );
    let service_id = ApiServiceId(Uuid::now_v7());
    let model = ModelId("gpt-4o-mini".into());
    app.api.profiles.push(orchestrator::ApiServiceStatus {
        config: ApiServiceConfig {
            id: service_id,
            vendor: ApiVendor::OpenAi,
            name: "Shared".into(),
            base_url: None,
            created_at: 1,
        },
        configured: true,
        spending: Default::default(),
        models: vec![ModelDescriptor {
            provider_kind: ProviderKind::ChatGpt,
            auth_channel: AuthChannel::ApiKey,
            model_id: model.clone(),
            display_name: model.0.clone(),
            tier_hint: None,
        }],
    });
    app.api.today = Some(1_250_000_000);
    app.settings = settings::State::new(AppSettings {
        utility_model: Some(UtilityModelConfig { service_id, model }),
        api_budget: ApiBudgetSettings {
            daily_warn_cents: Some(100),
            daily_limit_cents: Some(500),
            chat_limit_cents: Some(200),
        },
        ..Default::default()
    });
    for (lang, suffix) in [(UiLanguage::English, "en"), (UiLanguage::Ukrainian, "uk")] {
        app.settings.values.ui_language = lang;
        app.tab = Tab::Graph;
        app.graph.editor.target = Some(A);
        capture(&app, 1320, 850, &format!("replay-{suffix}"))?;
        let frame = check_frame(&app, "replay", &[], 1., None)?;
        assert!(frame
            .iter()
            .any(|s| s.contains(lang.tr("Re-run from node"))));
        let form = Form::new(Dialog::Agent(Some(A)), &app.feed.data);
        assert_eq!(form.gate.config()?, a.verification_gate);
        app.form = Some(form);
        capture(&app, 1190, 810, &format!("gate-{suffix}"))?;
        app.form = None;
        app.tab = Tab::Inbox;
        capture(&app, 1090, 750, &format!("checks-{suffix}"))?;
        let frame = check_frame(&app, "checks", &[], 1., None)?;
        for label in ["Approve Check", "Reject Check"] {
            assert!(frame.iter().any(|s| s.contains(lang.tr(label))));
        }
        app.tab = Tab::Settings;
        app.settings.section = settings::Section::Api;
        capture(&app, 1260, 860, &format!("guardrails-{suffix}"))?;
        let frame = check_frame(&app, "budget", &[], 1., None)?;
        for label in ["API budget guardrails", "Utility model", "Warning"] {
            assert!(frame.iter().any(|s| s.contains(lang.tr(label))));
        }
    }
    app.feed
        .apply(Some(Event::VerificationApprovalClosed { id: request.id }));
    assert_eq!(
        app.mission
            .count(&app.feed.data.graph, mission::Filter::All),
        n
    );
    Ok(())
}
#[test]
fn guardrail_decimal_limits_do_not_round_or_overflow() -> AppResult<()> {
    assert_eq!(settings::cents("")?, None);
    assert_eq!(settings::cents("0")?, Some(0));
    assert_eq!(settings::cents("0.01")?, Some(1));
    assert_eq!(settings::cents("11,9")?, Some(1190));
    assert!(settings::cents("0.001").is_err());
    assert!(settings::cents("42949672.96").is_err());
    assert!(settings::cents("-2").is_err());
    Ok(())
}
