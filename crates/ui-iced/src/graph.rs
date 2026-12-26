use super::*;
use crate::view::{agent_provider, short, status, ACCENT, AMBER, LINE, MUTED, PANEL, TEXT};
use iced::{
    mouse,
    widget::canvas::{self, Frame, Geometry, Path, Stroke, Text},
    Color, Rectangle, Renderer, Theme, Vector,
};

const W: f32 = 212.;
const H: f32 = 112.;
pub struct Editor {
    pub format: HandoffFormat,
    pub id: Option<EdgeId>,
    pub source: Option<AgentId>,
    pub target: Option<AgentId>,
    pub mode: EdgeMode,
    pub hops: String,
    pub template: String,
}
impl Default for Editor {
    fn default() -> Self {
        Self {
            id: None,
            source: None,
            target: None,
            format: HandoffFormat::FullText,
            mode: EdgeMode::Manual,
            hops: "3".into(),
            template: String::new(),
        }
    }
}
impl Editor {
    pub fn action(&self) -> AppResult<Action> {
        let (Some(source), Some(target)) = (self.source, self.target) else {
            return Err(AppError::Validation(
                "Choose a source and destination".into(),
            ));
        };
        let mode = match self.mode {
            EdgeMode::Auto { .. } => EdgeMode::Auto {
                max_hops: self
                    .hops
                    .parse::<u8>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| AppError::Validation("Max hops must be 1–255".into()))?,
            },
            other => other,
        };
        Ok(Action::Edge(
            self.id,
            source,
            target,
            mode,
            self.format,
            (!self.template.is_empty()).then(|| self.template.to_owned()),
        ))
    }
}
pub struct Graph {
    pub scope: GraphScope,
    pub editor: Editor,
    pub(super) default_mode: EdgeMode,
    pub camera: Option<Camera>,
}
impl Default for Graph {
    fn default() -> Self {
        Self {
            scope: GraphScope::AllProjects,
            editor: Editor::default(),
            default_mode: EdgeMode::Manual,
            camera: None,
        }
    }
}
impl Graph {
    pub fn set_default(&mut self, mode: EdgeMode) {
        self.default_mode = mode;
        if self.editor.id.is_none() {
            self.editor.mode = mode;
            if let EdgeMode::Auto { max_hops } = mode {
                self.editor.hops = max_hops.to_string();
            }
        }
    }
    pub fn reset_editor(&mut self) {
        self.editor = Editor::default();
        self.set_default(self.default_mode);
    }
    pub fn switch(&mut self, scope: GraphScope) {
        self.scope = scope;
        self.camera = None;
        self.reset_editor();
    }
    pub fn sync(&mut self, data: &Data) {
        if let GraphScope::Project(ws) = self.scope {
            if Some(ws) != data.selection.project {
                self.switch(
                    data.selection
                        .project
                        .map_or(GraphScope::AllProjects, GraphScope::Project),
                );
            }
        }
        if self
            .editor
            .id
            .is_some_and(|id| !data.graph.edges.iter().any(|e| e.id == id))
        {
            self.reset_editor();
        }
    }
    pub fn edit(&mut self, data: &Data, id: Option<EdgeId>) {
        self.editor = data
            .graph
            .edges
            .iter()
            .find(|e| Some(e.id) == id)
            .map(|e| Editor {
                id,
                source: Some(e.source_agent_id),
                target: Some(e.target_agent_id),
                mode: e.mode,
                format: e.handoff_format,
                hops: if let EdgeMode::Auto { max_hops } = e.mode {
                    max_hops.to_string()
                } else {
                    "3".into()
                },
                template: e.transform_template.clone().unwrap_or_default(),
            })
            .unwrap_or_default();
        if self.editor.id.is_none() {
            self.set_default(self.default_mode);
        }
    }
    pub fn visible(&self, ws: Option<WorkspaceId>) -> bool {
        self.scope == GraphScope::AllProjects
            || matches!(self.scope,GraphScope::Project(id) if Some(id)==ws)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub scale: f32,
    pub pan: Vector,
}
impl Camera {
    pub fn screen(self, p: Point) -> Point {
        Point::new(p.x * self.scale, p.y * self.scale) + self.pan
    }
    pub fn world(self, p: Point) -> Point {
        let v = p - self.pan;
        Point::new(v.x / self.scale, v.y / self.scale)
    }
    pub fn zoom(self, anchor: Point, factor: f32) -> Self {
        let world = self.world(anchor);
        let scale = (self.scale * factor).clamp(0.15, 2.6);
        let mut zoomed = Self { scale, ..self };
        zoomed.pan += anchor - zoomed.screen(world);
        zoomed
    }
}
fn rect(p: Point) -> Rectangle {
    Rectangle::new(p, Size::new(W, H))
}
// The path, tangent, label and pointer tests share the same cubic.
#[derive(Clone, Copy)]
struct Curve {
    start: Point,
    first: Point,
    last: Point,
    end: Point,
}

impl Curve {
    fn new(a: Point, b: Point) -> Self {
        let a = rect(a).center();
        let b = rect(b).center();
        let delta = b - a;
        let horizontal = delta.x.abs() - W >= delta.y.abs() - H;
        let (axis, normal, gap, cross, half) = if horizontal {
            (
                Vector::new(delta.x.signum(), 0.),
                Vector::new(0., -1.),
                delta.x.abs() - W,
                delta.y.abs(),
                W / 2.,
            )
        } else {
            (
                Vector::new(0., delta.y.signum()),
                Vector::new(1., 0.),
                delta.y.abs() - H,
                delta.x.abs(),
                H / 2.,
            )
        };
        let start = a + axis * half;
        let end = b - axis * half;
        // On long, nearly horizontal links the midpoint often crosses the
        // intermediate card. Lift the label and curve together so pointer
        // hit-testing and the drawn pill follow the same path.
        let arch = if horizontal && gap > W + 60. {
            (132. - cross).max(0.)
        } else {
            0.
        };
        let reach = (gap * 0.48).clamp(18., if arch > 32. { 48. } else { 220. });
        let bend = normal * (32. - cross * 0.35).max(arch);
        Self {
            start,
            end,
            first: start + axis * reach + bend,
            last: end - axis * reach + bend,
        }
    }
    fn at(self, t: f32) -> Point {
        let u = 1. - t;
        self.start
            + (self.first - self.start) * (3. * u * u * t)
            + (self.last - self.start) * (3. * u * t * t)
            + (self.end - self.start) * (t * t * t)
    }
    fn path(self) -> Path {
        Path::new(|p| {
            p.move_to(self.start);
            p.bezier_curve_to(self.first, self.last, self.end);
        })
    }
    fn hit(self, p: Point, scale: f32, tall: bool, width: f32) -> bool {
        let mid = self.at(0.5);
        if (mid.x - p.x).abs() < width / 2. + 2.
            && (mid.y - p.y).abs() < if tall { 20. } else { 13. }
        {
            return true;
        }
        let radius = 7. / scale;
        // Reject before flattening when the pointer is outside the control hull.
        let points = [self.start, self.first, self.last, self.end];
        if points.iter().all(|q| q.x < p.x - radius)
            || points.iter().all(|q| q.x > p.x + radius)
            || points.iter().all(|q| q.y < p.y - radius)
            || points.iter().all(|q| q.y > p.y + radius)
        {
            return false;
        }
        let mut a = self.start;
        let steps = (self.start.distance(self.end) * scale / 16.).clamp(20., 128.) as usize;
        for i in 1..=steps {
            let b = self.at(i as f32 / steps as f32);
            let v = p - a;
            let d = b - a;
            let t = ((v.x * d.x + v.y * d.y) / (d.x * d.x + d.y * d.y).max(0.0001)).clamp(0., 1.);
            if (a + d * t).distance(p) <= radius {
                return true;
            }
            a = b;
        }
        false
    }
}

fn pill_width(label: &str) -> f32 {
    (label.chars().count() as f32 * 7.5 + 16.).max(62.)
}

pub fn edge_label(lang: UiLanguage, edge: &AgentEdge) -> (String, Color) {
    let (mut name, c) = label(lang, edge.mode);
    if edge.handoff_format == HandoffFormat::StructuredBrief {
        name.push_str(" · ");
        name.push_str(lang.tr("Brief"));
    }
    (name, c)
}

pub fn label(lang: UiLanguage, mode: EdgeMode) -> (String, Color) {
    match mode {
        EdgeMode::Auto { max_hops } => (
            localized!(lang, "Auto({max_hops})", "Авто({max_hops})"),
            ACCENT,
        ),
        EdgeMode::RequireApproval => (lang.tr("Approval").into(), AMBER),
        EdgeMode::Manual => (lang.tr("Manual").into(), view::MANUAL),
    }
}
pub struct Board<'a> {
    lang: UiLanguage,
    data: &'a Data,
    graph: &'a Graph,
    groups: Vec<(&'a str, Rectangle)>,
    pub positions: HashMap<AgentId, Point>,
    pub kb_positions: HashMap<KnowledgeBaseId, Point>,
    active: HashSet<EdgeId>,
    queued: HashSet<EdgeId>,
}
impl<'a> Board<'a> {
    pub fn new(lang: UiLanguage, data: &'a Data, graph: &'a Graph) -> Self {
        let mut positions = HashMap::new();
        let mut groups = vec![];
        let mut kb_positions = HashMap::new();
        let mut collections: HashMap<_, Vec<_>> = HashMap::new();
        for c in &data.graph.knowledge_bases {
            if let Some(ws) = c.workspace_id {
                collections.entry(ws).or_default().push(c);
            } else {
                kb_positions.insert(c.id, Point::new(c.canvas_x, c.canvas_y));
            }
        }
        let mut per_project: HashMap<_, Vec<_>> = HashMap::new();
        for node in &data.graph.nodes {
            per_project
                .entry(node.agent.workspace_id)
                .or_default()
                .push(&node.agent);
        }
        let mut offset = 0.;
        for ws in data
            .graph
            .workspaces
            .iter()
            .filter(|w| graph.visible(Some(w.id)))
        {
            let agents = per_project.remove(&ws.id).unwrap_or_default();
            let mut bounds = rect(Point::ORIGIN);
            for a in &agents {
                bounds = bounds.union(&rect(Point::new(a.canvas_x, a.canvas_y)));
            }
            let local = collections.remove(&ws.id).unwrap_or_default();
            for c in &local {
                bounds = bounds.union(&rect(Point::new(c.canvas_x, c.canvas_y)))
            }
            let shift = Vector::new(
                if groups.is_empty() {
                    0.
                } else {
                    offset - bounds.x
                },
                0.,
            );
            for c in local {
                kb_positions.insert(c.id, Point::new(c.canvas_x, c.canvas_y) + shift);
            }
            for a in agents {
                positions.insert(a.id, Point::new(a.canvas_x, a.canvas_y) + shift);
            }
            groups.push((
                ws.name.as_str(),
                Rectangle {
                    x: shift.x + bounds.x - 22.,
                    y: bounds.y - 51.,
                    width: bounds.width + 44.,
                    height: bounds.height + 74.,
                },
            ));
            offset = shift.x + bounds.x + bounds.width + 124.;
        }
        let active = data.graph.runs.iter().filter_map(|r| r.incoming).collect();
        let queued = data
            .graph
            .runs
            .iter()
            .flat_map(|r| r.queued.iter().copied())
            .chain(data.graph.pending_approvals.iter().map(|p| p.edge_id))
            .collect();
        Self {
            lang,
            data,
            graph,
            groups,
            positions,
            kb_positions,
            active,
            queued,
        }
    }
    fn camera(&self, size: Size) -> Camera {
        self.graph.camera.unwrap_or_else(|| {
            let bounds = self
                .groups
                .iter()
                .map(|(_, r)| *r)
                .chain(self.kb_positions.values().map(|p| rect(*p)))
                .reduce(|a, b| a.union(&b))
                .unwrap_or_else(|| rect(Point::ORIGIN));
            let scale = ((size.width - 50.) / bounds.width)
                .min((size.height - 50.) / bounds.height)
                .clamp(0.15, 1.1);
            let c = bounds.center();
            Camera {
                scale,
                pan: Vector::new(
                    size.width / 2. - c.x * scale,
                    size.height / 2. - c.y * scale,
                ),
            }
        })
    }
    pub fn kb_hit(&self, cam: Camera, p: Point) -> Option<KnowledgeBaseId> {
        self.data
            .graph
            .knowledge_bases
            .iter()
            .rev()
            .find(|c| {
                self.kb_positions
                    .get(&c.id)
                    .is_some_and(|pos| rect(*pos).contains(cam.world(p)))
            })
            .map(|c| c.id)
    }
    pub fn hit(&self, cam: Camera, p: Point) -> Option<AgentId> {
        let world = cam.world(p);
        self.data
            .graph
            .nodes
            .iter()
            .rev()
            .map(|n| n.agent.id)
            .find(|id| {
                self.positions
                    .get(id)
                    .is_some_and(|p| rect(*p).contains(world))
            })
    }
    pub fn edge_at(&self, cam: Camera, screen: Point) -> Option<EdgeId> {
        let p = cam.world(screen);
        self.data.graph.edges.iter().rev().find_map(|e| {
            let curve = Curve::new(
                *self.positions.get(&e.source_agent_id)?,
                *self.positions.get(&e.target_agent_id)?,
            );
            curve
                .hit(
                    p,
                    cam.scale,
                    self.active.contains(&e.id) || self.queued.contains(&e.id),
                    pill_width(&edge_label(self.lang, e).0),
                )
                .then_some(e.id)
        })
    }
}

#[derive(Default)]
pub enum Gesture {
    #[default]
    Idle,
    Pan(Point, Camera),
    Drag(AgentId, Point, Vector),
    Knowledge(KnowledgeBaseId, Point, Vector),
}
fn box_at(frame: &mut Frame, r: Rectangle, bg: Color, line: Color) {
    let path = Path::rounded_rectangle(r.position(), r.size(), 10.into());
    frame.fill(&path, bg);
    frame.stroke(&path, Stroke::default().with_width(1.).with_color(line));
}
fn write(frame: &mut Frame, p: Point, s: impl Into<String>, size: f32, c: Color) {
    frame.fill_text(Text {
        position: p,
        content: s.into(),
        color: c,
        size: size.into(),
        ..Default::default()
    });
}
impl canvas::Program<Msg> for Board<'_> {
    type State = Gesture;
    fn update(
        &self,
        state: &mut Gesture,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Msg>> {
        use mouse::Event::*;
        let ignored = None;
        let Some(p) = cursor.position_from(bounds.position()) else {
            if matches!(event, canvas::Event::Mouse(ButtonReleased(_))) {
                *state = Gesture::Idle;
            }
            return ignored;
        };
        if !cursor.is_over(bounds) && matches!(state, Gesture::Idle) {
            return ignored;
        }
        let cam = self.camera(bounds.size());
        let msg = match event {
            canvas::Event::Mouse(ButtonPressed(mouse::Button::Left)) => {
                if let Some(id) = self.kb_hit(cam, p) {
                    *state = Gesture::Knowledge(id, p, Vector::ZERO);
                } else if let Some(id) = self.hit(cam, p) {
                    *state = Gesture::Drag(id, p, Vector::ZERO);
                } else if let Some(id) = self.edge_at(cam, p) {
                    return Some(canvas::Action::publish(Msg::EditEdge(Some(id))).and_capture());
                } else {
                    *state = Gesture::Pan(p, cam);
                }
                None
            }
            canvas::Event::Mouse(CursorMoved { .. }) => match state {
                Gesture::Idle => return ignored,
                Gesture::Pan(start, initial) => Some(Msg::Camera(Some(Camera {
                    pan: initial.pan + (p - *start),
                    ..*initial
                }))),
                Gesture::Knowledge(_, start, delta) | Gesture::Drag(_, start, delta) => {
                    *delta = (p - *start) * (1. / cam.scale);
                    Some(Msg::Camera(Some(cam)))
                }
            },
            canvas::Event::Mouse(ButtonReleased(mouse::Button::Left)) => {
                match std::mem::take(state) {
                    Gesture::Knowledge(id, start, _) if start.distance(p) < 5. => {
                        Some(Msg::Kb(kb::Input::Graph(id)))
                    }
                    Gesture::Knowledge(id, start, _) => self
                        .data
                        .graph
                        .knowledge_bases
                        .iter()
                        .find(|c| c.id == id)
                        .map(|c| {
                            Msg::Kb(kb::Input::Move(
                                id,
                                Point::new(c.canvas_x, c.canvas_y) + (p - start) * (1. / cam.scale),
                            ))
                        }),
                    Gesture::Drag(id, start, _) if start.distance(p) < 5. => Some(Msg::Node(id)),
                    Gesture::Drag(id, start, _) => self.data.agent(id).map(|a| {
                        Msg::Move(
                            id,
                            Point::new(a.canvas_x, a.canvas_y) + (p - start) * (1. / cam.scale),
                        )
                    }),
                    _ => None,
                }
            }
            canvas::Event::Mouse(WheelScrolled { delta }) if matches!(state, Gesture::Idle) => {
                let amount = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => *y,
                    mouse::ScrollDelta::Pixels { y, .. } => y / 50.,
                };
                Some(Msg::Camera(Some(cam.zoom(p, 1.15_f32.powf(amount)))))
            }
            _ => return ignored,
        };
        Some(msg.map_or_else(canvas::Action::capture, |m| {
            canvas::Action::publish(m).and_capture()
        }))
    }
    fn mouse_interaction(
        &self,
        state: &Gesture,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if !matches!(state, Gesture::Idle) {
            return mouse::Interaction::Grabbing;
        }
        let Some(p) = cursor.position_in(bounds) else {
            return mouse::Interaction::default();
        };
        let cam = self.camera(bounds.size());
        if self.kb_hit(cam, p).is_some()
            || self.hit(cam, p).is_some()
            || self.edge_at(cam, p).is_some()
        {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::Grab
        }
    }

    fn draw(
        &self,
        state: &Gesture,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let lang = self.lang;
        let mut f = Frame::new(
            renderer,
            Size::new(bounds.x + bounds.width, bounds.y + bounds.height),
        );
        f.translate(bounds.position() - Point::ORIGIN);
        // Invalidate the full board, including antialiased strokes at the
        // edges of paths, when Tiny Skia recomputes canvas damage.
        f.fill_rectangle(Point::ORIGIN, bounds.size(), theme.palette().background);
        let cam = self.camera(bounds.size());
        let spacing = (26. * cam.scale).max(15.);
        let mut x = cam.pan.x.rem_euclid(spacing);
        while x < bounds.width {
            let mut y = cam.pan.y.rem_euclid(spacing);
            while y < bounds.height {
                f.fill(&Path::circle(Point::new(x, y), 1.), LINE);
                y += spacing;
            }
            x += spacing;
        }
        f.translate(cam.pan);
        f.scale(cam.scale);
        if self.graph.scope == GraphScope::AllProjects {
            for (name, r) in &self.groups {
                box_at(&mut f, *r, Color { a: 0.44, ..PANEL }, LINE);
                write(
                    &mut f,
                    r.position() + Vector::new(18., 12.),
                    short(name, 28),
                    15.,
                    MUTED,
                );
            }
        }
        let pos = |id: AgentId| {
            self.positions.get(&id).map(|p| match state {
                Gesture::Drag(d, _, delta) if *d == id => *p + *delta,
                _ => *p,
            })
        };
        let kb_pos = |id| {
            self.kb_positions.get(&id).map(|p| match state {
                Gesture::Knowledge(k, _, delta) if *k == id => *p + *delta,
                _ => *p,
            })
        };
        let edges = self.data.graph.edges.iter().filter_map(|e| {
            Some((
                pos(e.source_agent_id)?,
                pos(e.target_agent_id)?,
                edge_label(lang, e),
                self.active.contains(&e.id),
                self.queued.contains(&e.id),
                self.graph.editor.id == Some(e.id),
            ))
        });
        let links = self.data.graph.kb_agent_links.iter().filter_map(|l| {
            Some((
                kb_pos(l.collection_id)?,
                pos(l.agent_id)?,
                (format!("KB · {}", l.top_k), crate::view::MANUAL),
                false,
                false,
                false,
            ))
        });
        for (a, b, (label, c), active, queued, selected) in edges.chain(links) {
            let curve = Curve::new(a, b);
            let b = curve.end;
            let d = (b - curve.last) * (1. / curve.last.distance(b).max(1.));
            let perp = Vector::new(-d.y, d.x);
            let path = curve.path();
            if active || queued || selected {
                f.stroke(
                    &path,
                    Stroke::default()
                        .with_width(8.)
                        .with_color(Color { a: 0.19, ..c }),
                );
            }
            f.stroke(
                &path,
                Stroke::default()
                    .with_width(if active { 3. } else { 2. })
                    .with_color(c),
            );
            f.fill(
                &Path::new(|p| {
                    p.move_to(b);
                    p.line_to(b - d * 12. + perp * 6.);
                    p.line_to(b - d * 12. - perp * 6.);
                    p.close();
                }),
                c,
            );
            let mid = curve.at(0.5);
            let width = pill_width(&label);
            let tall = active || queued;
            let height = if tall { 38. } else { 22. };
            box_at(
                &mut f,
                Rectangle::new(
                    mid - Vector::new(width / 2., height / 2.),
                    Size::new(width, height),
                ),
                PANEL,
                c,
            );
            f.fill_text(Text {
                content: label,
                position: if tall { mid - Vector::new(0., 8.) } else { mid },
                color: c,
                size: 12.into(),
                align_x: iced::alignment::Horizontal::Center.into(),
                align_y: iced::alignment::Vertical::Center,
                ..Default::default()
            });
            if tall {
                f.fill_text(Text {
                    content: if active {
                        lang.tr("Active")
                    } else {
                        lang.tr("Queued")
                    }
                    .into(),
                    position: mid + Vector::new(0., 8.),
                    color: TEXT,
                    size: 11.into(),
                    align_x: iced::alignment::Horizontal::Center.into(),
                    align_y: iced::alignment::Vertical::Center,
                    ..Default::default()
                });
            }
        }
        let waiting: HashMap<_, _> = self
            .data
            .graph
            .fan_in_waiting
            .iter()
            .map(|w| (w.target_agent_id, w))
            .collect();
        for n in &self.data.graph.nodes {
            let a = &n.agent;
            let Some(p) = pos(a.id) else { continue };
            let (state, c) = status(lang, &n.state);
            let live = matches!(
                n.state,
                RunState::Streaming | RunState::PendingApproval { .. }
            );
            if live {
                let halo = Path::rounded_rectangle(p, Size::new(W, H), 10.into());
                for (width, alpha) in [(14., 0.035), (8., 0.065), (4., 0.14)] {
                    f.stroke(
                        &halo,
                        Stroke::default()
                            .with_width(width)
                            .with_color(Color { a: alpha, ..c }),
                    );
                }
            }
            box_at(
                &mut f,
                rect(p),
                PANEL,
                if live {
                    c
                } else if self.data.selection.agent == Some(a.id) {
                    TEXT
                } else {
                    LINE
                },
            );
            write(
                &mut f,
                p + Vector::new(14., 10.),
                short(
                    &a.name,
                    if a.verification_gate.is_some() {
                        12
                    } else {
                        21
                    },
                ),
                17.,
                TEXT,
            );
            if a.verification_gate.is_some() {
                let pos = p + Vector::new(W - 84., 9.);
                f.fill(
                    &Path::rounded_rectangle(pos, Size::new(70., 20.), 5.into()),
                    Color { a: 0.14, ..ACCENT },
                );
                write(
                    &mut f,
                    pos + Vector::new(7., 2.),
                    lang.tr("Gate"),
                    12.,
                    ACCENT,
                );
            }
            let vendor = agent_provider(a);
            if a.auth_mode.channel() == AuthChannel::ApiKey {
                let tint = crate::view::MANUAL;
                let pos = p + Vector::new(W - 51., 33.);
                f.fill(
                    &Path::rounded_rectangle(pos, Size::new(37., 19.), 5.into()),
                    Color { a: 0.14, ..tint },
                );
                write(&mut f, pos + Vector::new(8., 2.), "API", 12., tint);
            }
            write(
                &mut f,
                p + Vector::new(14., 36.),
                vendor.strip_suffix(" · API").unwrap_or(vendor),
                13.,
                ACCENT,
            );
            write(
                &mut f,
                p + Vector::new(14., 56.),
                short(
                    a.selected_model
                        .as_ref()
                        .map_or(lang.tr("Default model"), |m| m.0.as_str()),
                    25,
                ),
                13.,
                MUTED,
            );
            f.fill(&Path::circle(p + Vector::new(19., 91.), 4.), c);
            let sync = a.fan_in_policy == FanInPolicy::WaitForAllUpstream;
            write(
                &mut f,
                p + Vector::new(30., 82.),
                if sync {
                    short(state, 11)
                } else {
                    state.to_string()
                },
                13.,
                c,
            );
            if sync {
                let (label, color) = if let Some(w) = waiting.get(&a.id) {
                    (
                        localized!(lang, "Wait {}/{}", "Очік. {}/{}", w.received, w.expected),
                        AMBER,
                    )
                } else {
                    (lang.tr("Sync").to_owned(), ACCENT)
                };
                let badge = p + Vector::new(W - 94., 79.);
                f.fill(
                    &Path::rounded_rectangle(badge, Size::new(84., 22.), 6.into()),
                    Color { a: 0.13, ..color },
                );
                write(&mut f, badge + Vector::new(7., 3.), label, 12., color);
            }
        }
        for base in &self.data.graph.knowledge_bases {
            let Some(p) = kb_pos(base.id) else { continue };
            let tint = crate::view::MANUAL;
            box_at(&mut f, rect(p), PANEL, tint);
            let badge = p + Vector::new(13., 11.);
            f.fill(
                &Path::rounded_rectangle(badge, Size::new(34., 20.), 5.into()),
                Color { a: 0.16, ..tint },
            );
            write(&mut f, badge + Vector::new(8., 2.), "KB", 13., tint);
            let backend = if base.embedding == EmbeddingBackend::LocalOffline {
                lang.tr("Offline")
            } else {
                "API"
            };
            write(&mut f, p + Vector::new(57., 13.), backend, 13., tint);
            write(
                &mut f,
                p + Vector::new(14., 42.),
                short(&base.name, 19),
                17.,
                TEXT,
            );
            let count = self
                .data
                .graph
                .kb_counts
                .get(&base.id)
                .copied()
                .unwrap_or_default();
            write(
                &mut f,
                p + Vector::new(14., 80.),
                localized!(lang, "Documents · {count}", "Документів · {count}"),
                13.,
                MUTED,
            );
        }
        vec![f.into_geometry()]
    }
}

#[cfg(test)]
mod curves {
    use super::*;
    #[test]
    fn cubic_endpoints_arrow_and_hit_area_match_at_zoom() {
        let c = Curve::new(Point::ORIGIN, Point::new(320., 0.));
        assert_eq!(c.at(0.), Point::new(W, H / 2.));
        assert_eq!(c.at(1.), Point::new(320., H / 2.));
        assert!(c.last.x < c.end.x);
        assert!(c.at(0.5).y < H / 2. - 16.);
        assert!(!c.hit(Point::new(266., H / 2.), 1., false, 78.));
        let long = Curve::new(Point::ORIGIN, Point::new(640., 0.));
        let mid = long.at(0.5);
        assert!(mid.y + 19. < 0.);
        assert!(long.hit(
            mid + Vector::new(52., 5.),
            1.,
            false,
            pill_width("Auto(3) · Brief")
        ));
        for scale in [0.15, 1., 2.6] {
            for to in [
                Point::new(100., 350.),
                Point::new(-330., 220.),
                Point::new(320., 0.),
            ] {
                let path = Curve::new(Point::ORIGIN, to);
                assert!(path.hit(path.at(0.2), scale, false, 78.));
                assert!(path.hit(path.at(0.5) + Vector::new(29., 9.), scale, false, 78.));
                assert!(path.hit(path.at(0.9), scale, false, 78.));
                assert!(!path.hit(Point::new(2000., 1000.), scale, false, 78.));
            }
        }
    }
}
