//! Line icons in the VietSoft style (Lucide-like: 24×24 grid, 2px stroke, round caps), drawn
//! with egui's painter in the colour of the text around them, so the interface needs no emoji
//! font. Also the VietMail logo mark from `VietMail.svg`.

use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2, pos2};

/// Every icon the window uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Pen,
    Inbox,
    Star,
    Send,
    Drafts,
    Archive,
    Junk,
    Trash,
    Folder,
    Tag,
    Search,
    Refresh,
    Outbox,
    Clock,
    Settings,
    Sliders,
    Sun,
    Moon,
    Reply,
    ReplyAll,
    Forward,
    ShieldCheck,
    ShieldAlert,
    Paperclip,
    User,
    More,
    Pin,
    Flag,
    Check,
    Close,
    ChevronDown,
    Plus,
    Mail,
    MailOpen,
    Alert,
    Info,
    Lock,
    Unlock,
    Calendar,
    Sparkles,
    Printer,
    BookOpen,
    Mic,
    Image,
    Link,
    Table,
    Smile,
    Undo,
    Filter,
    Bolt,
    Broom,
    Globe,
    Download,
    ExternalLink,
    File,
    ArrowLeft,
    Template,
    Minimize,
    Maximize,
    Restore,
    List,
    Menu,
}

/// A path in the 24×24 grid.
enum Part {
    /// Open polyline.
    Line(Vec<Pos2>),
    /// Closed outline.
    Shape(Vec<Pos2>),
    Circle(Pos2, f32),
    /// Filled dot (radius in grid units).
    Dot(Pos2, f32),
}

fn pts(list: &[(f32, f32)]) -> Vec<Pos2> {
    list.iter().map(|&(x, y)| pos2(x, y)).collect()
}

fn line(list: &[(f32, f32)]) -> Part {
    Part::Line(pts(list))
}

fn shape(list: &[(f32, f32)]) -> Part {
    Part::Shape(pts(list))
}

/// Points along a circle arc, angles in degrees, y pointing down (90° is straight down).
fn arc(cx: f32, cy: f32, r: f32, from: f32, to: f32) -> Vec<Pos2> {
    let steps = (((to - from).abs() / 12.0).ceil() as usize).max(2);
    (0..=steps)
        .map(|i| {
            let t = from + (to - from) * (i as f32 / steps as f32);
            let a = t.to_radians();
            pos2(cx + r * a.cos(), cy + r * a.sin())
        })
        .collect()
}

/// A rounded rectangle outline.
fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Part {
    let mut p = Vec::new();
    p.extend(arc(x + w - r, y + r, r, -90.0, 0.0));
    p.extend(arc(x + w - r, y + h - r, r, 0.0, 90.0));
    p.extend(arc(x + r, y + h - r, r, 90.0, 180.0));
    p.extend(arc(x + r, y + r, r, 180.0, 270.0));
    Part::Shape(p)
}

fn chain(segments: Vec<Vec<Pos2>>) -> Part {
    Part::Line(segments.into_iter().flatten().collect())
}

fn shield() -> Vec<Pos2> {
    pts(&[
        (12.0, 3.0),
        (4.0, 6.0),
        (4.0, 12.0),
        (4.6, 15.0),
        (6.5, 18.0),
        (9.0, 20.0),
        (12.0, 21.0),
        (15.0, 20.0),
        (17.5, 18.0),
        (19.4, 15.0),
        (20.0, 12.0),
        (20.0, 6.0),
    ])
}

#[allow(clippy::too_many_lines)] // one arm per icon
fn parts(icon: Icon) -> Vec<Part> {
    match icon {
        Icon::Pen | Icon::Drafts => vec![
            shape(&[(4.0, 20.0), (8.0, 20.0), (19.0, 9.0), (15.0, 5.0), (4.0, 16.0)]),
            line(&[(13.0, 7.0), (17.0, 11.0)]),
        ],
        Icon::Inbox => vec![
            line(&[(4.0, 13.0), (8.0, 13.0), (10.0, 16.0), (14.0, 16.0), (16.0, 13.0), (20.0, 13.0)]),
            shape(&[(5.0, 5.0), (19.0, 5.0), (20.0, 13.0), (20.0, 19.0), (4.0, 19.0), (4.0, 13.0)]),
        ],
        Icon::Star => vec![shape(&[
            (12.0, 4.0),
            (14.5, 9.0),
            (20.0, 9.8),
            (16.0, 13.7),
            (16.9, 19.2),
            (12.0, 16.6),
            (7.1, 19.2),
            (8.0, 13.7),
            (4.0, 9.8),
            (9.5, 9.0),
        ])],
        Icon::Send => {
            vec![shape(&[(4.0, 12.0), (20.0, 4.0), (14.0, 20.0), (11.0, 13.0)]), line(&[(11.0, 13.0), (20.0, 4.0)])]
        }
        Icon::Archive => vec![
            rounded(3.0, 4.0, 18.0, 5.0, 1.0),
            line(&[(5.0, 9.0), (5.0, 19.0), (19.0, 19.0), (19.0, 9.0)]),
            line(&[(10.0, 13.0), (14.0, 13.0)]),
        ],
        Icon::Junk => vec![Part::Circle(pos2(12.0, 12.0), 8.0), line(&[(6.5, 6.5), (17.5, 17.5)])],
        Icon::Trash => vec![
            line(&[(4.0, 7.0), (20.0, 7.0)]),
            line(&[(9.0, 7.0), (9.0, 4.0), (15.0, 4.0), (15.0, 7.0)]),
            line(&[(6.0, 7.0), (7.0, 20.0), (17.0, 20.0), (18.0, 7.0)]),
        ],
        Icon::Folder => vec![shape(&[(3.0, 5.0), (9.0, 5.0), (11.0, 7.5), (21.0, 7.5), (21.0, 19.0), (3.0, 19.0)])],
        Icon::Tag => vec![
            shape(&[(3.0, 4.0), (11.0, 4.0), (20.0, 13.0), (13.0, 20.0), (4.0, 11.0)]),
            Part::Dot(pos2(7.5, 8.5), 1.4),
        ],
        Icon::Search => vec![Part::Circle(pos2(11.0, 11.0), 7.0), line(&[(20.0, 20.0), (16.5, 16.5)])],
        Icon::Refresh => vec![
            Part::Line(arc(12.0, 12.0, 8.0, 180.0, 325.0)),
            line(&[(19.5, 3.5), (19.5, 8.0), (15.0, 8.0)]),
            Part::Line(arc(12.0, 12.0, 8.0, 0.0, 145.0)),
            line(&[(4.5, 20.5), (4.5, 16.0), (9.0, 16.0)]),
        ],
        Icon::Outbox => vec![
            line(&[(4.0, 15.0), (4.0, 20.0), (20.0, 20.0), (20.0, 15.0)]),
            line(&[(12.0, 4.0), (12.0, 15.0)]),
            line(&[(7.0, 9.0), (12.0, 4.0), (17.0, 9.0)]),
        ],
        Icon::Download => vec![
            line(&[(4.0, 15.0), (4.0, 20.0), (20.0, 20.0), (20.0, 15.0)]),
            line(&[(12.0, 4.0), (12.0, 15.0)]),
            line(&[(7.0, 10.0), (12.0, 15.0), (17.0, 10.0)]),
        ],
        Icon::Clock => vec![Part::Circle(pos2(12.0, 12.0), 9.0), line(&[(12.0, 7.0), (12.0, 12.0), (15.5, 14.0)])],
        Icon::Settings => {
            let mut v = vec![Part::Circle(pos2(12.0, 12.0), 3.0), Part::Circle(pos2(12.0, 12.0), 7.0)];
            for k in 0..8 {
                let a = (k as f32 * 45.0).to_radians();
                v.push(Part::Line(vec![
                    pos2(12.0 + 7.0 * a.cos(), 12.0 + 7.0 * a.sin()),
                    pos2(12.0 + 9.5 * a.cos(), 12.0 + 9.5 * a.sin()),
                ]));
            }
            v
        }
        Icon::Sliders => vec![
            line(&[(4.0, 7.0), (7.0, 7.0)]),
            line(&[(11.0, 7.0), (20.0, 7.0)]),
            Part::Circle(pos2(9.0, 7.0), 2.0),
            line(&[(4.0, 12.0), (13.0, 12.0)]),
            line(&[(17.0, 12.0), (20.0, 12.0)]),
            Part::Circle(pos2(15.0, 12.0), 2.0),
            line(&[(4.0, 17.0), (5.0, 17.0)]),
            line(&[(9.0, 17.0), (20.0, 17.0)]),
            Part::Circle(pos2(7.0, 17.0), 2.0),
        ],
        Icon::Sun => {
            let mut v = vec![Part::Circle(pos2(12.0, 12.0), 4.0)];
            for k in 0..8 {
                let a = (k as f32 * 45.0).to_radians();
                v.push(Part::Line(vec![
                    pos2(12.0 + 6.8 * a.cos(), 12.0 + 6.8 * a.sin()),
                    pos2(12.0 + 9.0 * a.cos(), 12.0 + 9.0 * a.sin()),
                ]));
            }
            v
        }
        // Two circles: the outer one from the top round the left to the right, the inner bite back.
        Icon::Moon => {
            let mut p = arc(12.0, 12.0, 8.5, 270.0, 0.0);
            p.extend(arc(16.5, 7.5, 6.0, 48.2, 221.8));
            vec![Part::Shape(p)]
        }
        Icon::Reply => vec![
            line(&[(9.0, 14.0), (4.0, 9.0), (9.0, 4.0)]),
            chain(vec![pts(&[(4.0, 9.0), (14.0, 9.0)]), arc(14.0, 15.0, 6.0, -90.0, 0.0), pts(&[(20.0, 18.0)])]),
        ],
        Icon::ReplyAll => vec![
            line(&[(7.0, 17.0), (2.0, 12.0), (7.0, 7.0)]),
            line(&[(12.0, 17.0), (7.0, 12.0), (12.0, 7.0)]),
            chain(vec![pts(&[(7.0, 12.0), (18.0, 12.0)]), arc(18.0, 16.0, 4.0, -90.0, 0.0), pts(&[(22.0, 18.0)])]),
        ],
        Icon::Forward => vec![
            line(&[(15.0, 14.0), (20.0, 9.0), (15.0, 4.0)]),
            chain(vec![pts(&[(20.0, 9.0), (10.0, 9.0)]), arc(10.0, 15.0, 6.0, -90.0, -180.0), pts(&[(4.0, 18.0)])]),
        ],
        Icon::Undo => vec![
            line(&[(9.0, 14.0), (4.0, 9.0), (9.0, 4.0)]),
            chain(vec![pts(&[(4.0, 9.0), (14.5, 9.0)]), arc(14.5, 14.5, 5.5, -90.0, 90.0), pts(&[(11.0, 20.0)])]),
        ],
        Icon::ShieldCheck => vec![Part::Shape(shield()), line(&[(8.5, 12.0), (11.0, 14.5), (15.5, 9.5)])],
        Icon::ShieldAlert => {
            vec![Part::Shape(shield()), line(&[(12.0, 8.0), (12.0, 13.0)]), Part::Dot(pos2(12.0, 16.5), 1.3)]
        }
        Icon::Paperclip => vec![chain(vec![
            pts(&[(16.0, 7.0)]),
            arc(12.0, 16.0, 4.0, 0.0, 180.0),
            pts(&[(8.0, 6.0)]),
            arc(10.5, 6.0, 2.5, 180.0, 360.0),
            pts(&[(13.0, 15.0)]),
            arc(12.0, 15.0, 1.0, 0.0, 180.0),
            pts(&[(11.0, 8.0)]),
        ])],
        Icon::User => vec![Part::Circle(pos2(12.0, 8.0), 4.0), Part::Line(arc(12.0, 21.0, 7.0, 180.0, 360.0))],
        Icon::More => {
            vec![Part::Dot(pos2(5.5, 12.0), 1.6), Part::Dot(pos2(12.0, 12.0), 1.6), Part::Dot(pos2(18.5, 12.0), 1.6)]
        }
        Icon::Pin => vec![
            line(&[(8.0, 3.0), (16.0, 3.0)]),
            shape(&[(9.5, 3.0), (9.5, 9.0), (6.0, 14.0), (18.0, 14.0), (14.5, 9.0), (14.5, 3.0)]),
            line(&[(12.0, 14.0), (12.0, 21.0)]),
        ],
        Icon::Flag => vec![
            line(&[(5.0, 21.0), (5.0, 4.0)]),
            shape(&[(5.0, 4.0), (19.0, 4.0), (16.0, 8.5), (19.0, 13.0), (5.0, 13.0)]),
        ],
        Icon::Check => vec![line(&[(5.0, 12.5), (10.0, 17.5), (19.0, 7.0)])],
        Icon::Close => vec![line(&[(6.0, 6.0), (18.0, 18.0)]), line(&[(18.0, 6.0), (6.0, 18.0)])],
        Icon::ChevronDown => vec![line(&[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)])],
        Icon::ArrowLeft => vec![line(&[(19.0, 12.0), (5.0, 12.0)]), line(&[(11.0, 6.0), (5.0, 12.0), (11.0, 18.0)])],
        Icon::Plus => vec![line(&[(12.0, 5.0), (12.0, 19.0)]), line(&[(5.0, 12.0), (19.0, 12.0)])],
        Icon::Mail => vec![rounded(3.0, 5.0, 18.0, 14.0, 2.0), line(&[(3.5, 7.5), (12.0, 13.0), (20.5, 7.5)])],
        Icon::MailOpen => vec![
            shape(&[(3.0, 9.0), (12.0, 4.0), (21.0, 9.0), (21.0, 19.0), (3.0, 19.0)]),
            line(&[(3.5, 9.5), (12.0, 14.5), (20.5, 9.5)]),
        ],
        Icon::Alert => vec![
            shape(&[(12.0, 3.5), (21.5, 20.0), (2.5, 20.0)]),
            line(&[(12.0, 9.5), (12.0, 14.0)]),
            Part::Dot(pos2(12.0, 17.0), 1.2),
        ],
        Icon::Info => vec![
            Part::Circle(pos2(12.0, 12.0), 9.0),
            line(&[(12.0, 11.0), (12.0, 16.5)]),
            Part::Dot(pos2(12.0, 7.8), 1.2),
        ],
        Icon::Lock => vec![
            rounded(5.0, 11.0, 14.0, 10.0, 2.0),
            chain(vec![pts(&[(8.0, 11.0)]), arc(12.0, 8.0, 4.0, 180.0, 360.0), pts(&[(16.0, 11.0)])]),
        ],
        Icon::Unlock => vec![
            rounded(5.0, 11.0, 14.0, 10.0, 2.0),
            chain(vec![pts(&[(8.0, 11.0)]), arc(12.0, 7.0, 4.0, 180.0, 330.0)]),
        ],
        Icon::Calendar => vec![
            rounded(3.0, 5.0, 18.0, 16.0, 2.0),
            line(&[(3.0, 10.0), (21.0, 10.0)]),
            line(&[(8.0, 3.0), (8.0, 7.0)]),
            line(&[(16.0, 3.0), (16.0, 7.0)]),
        ],
        Icon::Sparkles => vec![
            shape(&[
                (11.0, 3.0),
                (12.8, 9.2),
                (19.0, 11.0),
                (12.8, 12.8),
                (11.0, 19.0),
                (9.2, 12.8),
                (3.0, 11.0),
                (9.2, 9.2),
            ]),
            line(&[(19.0, 16.0), (19.0, 21.0)]),
            line(&[(16.5, 18.5), (21.5, 18.5)]),
        ],
        Icon::Printer => vec![
            line(&[(6.0, 9.0), (6.0, 3.0), (18.0, 3.0), (18.0, 9.0)]),
            line(&[
                (6.0, 17.0),
                (4.0, 17.0),
                (3.0, 16.0),
                (3.0, 10.0),
                (4.0, 9.0),
                (20.0, 9.0),
                (21.0, 10.0),
                (21.0, 16.0),
                (20.0, 17.0),
                (18.0, 17.0),
            ]),
            shape(&[(6.0, 14.0), (18.0, 14.0), (18.0, 21.0), (6.0, 21.0)]),
        ],
        Icon::BookOpen => vec![
            line(&[(12.0, 7.0), (12.0, 20.0)]),
            shape(&[(12.0, 7.0), (9.0, 5.0), (3.0, 5.0), (3.0, 18.0), (9.0, 18.0), (12.0, 20.0)]),
            shape(&[(12.0, 7.0), (15.0, 5.0), (21.0, 5.0), (21.0, 18.0), (15.0, 18.0), (12.0, 20.0)]),
        ],
        Icon::Mic => vec![
            rounded(9.0, 3.0, 6.0, 11.0, 3.0),
            Part::Line(arc(12.0, 11.0, 7.0, 0.0, 180.0)),
            line(&[(12.0, 18.0), (12.0, 21.0)]),
        ],
        Icon::Image => vec![
            rounded(3.0, 3.0, 18.0, 18.0, 2.0),
            Part::Circle(pos2(9.0, 9.0), 2.0),
            line(&[(21.0, 15.0), (16.0, 10.0), (5.0, 21.0)]),
        ],
        Icon::Link => vec![
            chain(vec![pts(&[(9.0, 17.0)]), arc(7.0, 12.0, 5.0, 90.0, 270.0), pts(&[(9.0, 7.0)])]),
            chain(vec![pts(&[(15.0, 7.0)]), arc(17.0, 12.0, 5.0, -90.0, 90.0), pts(&[(15.0, 17.0)])]),
            line(&[(8.0, 12.0), (16.0, 12.0)]),
        ],
        Icon::Table => vec![
            rounded(3.0, 3.0, 18.0, 18.0, 2.0),
            line(&[(3.0, 9.0), (21.0, 9.0)]),
            line(&[(3.0, 15.0), (21.0, 15.0)]),
            line(&[(12.0, 3.0), (12.0, 21.0)]),
        ],
        Icon::Smile => vec![
            Part::Circle(pos2(12.0, 12.0), 9.0),
            Part::Line(arc(12.0, 12.0, 4.5, 30.0, 150.0)),
            Part::Dot(pos2(9.0, 9.5), 1.2),
            Part::Dot(pos2(15.0, 9.5), 1.2),
        ],
        Icon::Filter => vec![shape(&[(3.0, 4.0), (21.0, 4.0), (14.0, 12.5), (14.0, 19.0), (10.0, 21.0), (10.0, 12.5)])],
        Icon::Bolt => vec![shape(&[(13.0, 2.0), (4.0, 14.0), (12.0, 14.0), (11.0, 22.0), (20.0, 10.0), (12.0, 10.0)])],
        Icon::Broom => vec![
            line(&[(20.0, 4.0), (14.0, 10.0)]),
            shape(&[(12.5, 9.0), (15.0, 11.5), (11.0, 20.0), (4.0, 20.0), (4.0, 17.0)]),
        ],
        Icon::Globe => {
            // A narrow ellipse for the meridian.
            let lens = (0..24)
                .map(|i| {
                    let a = (i as f32 * 15.0).to_radians();
                    pos2(12.0 + 4.0 * a.cos(), 12.0 + 9.0 * a.sin())
                })
                .collect();
            vec![Part::Circle(pos2(12.0, 12.0), 9.0), Part::Shape(lens), line(&[(3.0, 12.0), (21.0, 12.0)])]
        }
        Icon::ExternalLink => vec![
            line(&[(14.0, 4.0), (20.0, 4.0), (20.0, 10.0)]),
            line(&[(20.0, 4.0), (11.0, 13.0)]),
            line(&[(18.0, 14.0), (18.0, 20.0), (4.0, 20.0), (4.0, 6.0), (10.0, 6.0)]),
        ],
        Icon::File => vec![
            shape(&[(5.0, 3.0), (14.0, 3.0), (19.0, 8.0), (19.0, 21.0), (5.0, 21.0)]),
            line(&[(14.0, 3.0), (14.0, 8.0), (19.0, 8.0)]),
        ],
        Icon::Template => vec![
            rounded(4.0, 3.0, 16.0, 18.0, 2.0),
            line(&[(8.0, 8.0), (16.0, 8.0)]),
            line(&[(8.0, 12.0), (16.0, 12.0)]),
            line(&[(8.0, 16.0), (12.0, 16.0)]),
        ],
        Icon::Minimize => vec![line(&[(6.0, 17.0), (18.0, 17.0)])],
        // Two arrows pointing out to opposite corners ("open in full").
        Icon::Maximize => vec![
            line(&[(14.0, 4.0), (20.0, 4.0), (20.0, 10.0)]),
            line(&[(20.0, 4.0), (13.0, 11.0)]),
            line(&[(10.0, 20.0), (4.0, 20.0), (4.0, 14.0)]),
            line(&[(4.0, 20.0), (11.0, 13.0)]),
        ],
        // The same arrows pointing in ("close full screen").
        Icon::Restore => vec![
            line(&[(14.0, 4.0), (14.0, 10.0), (20.0, 10.0)]),
            line(&[(14.0, 10.0), (20.0, 4.0)]),
            line(&[(4.0, 14.0), (10.0, 14.0), (10.0, 20.0)]),
            line(&[(10.0, 14.0), (4.0, 20.0)]),
        ],
        Icon::List => vec![
            Part::Dot(pos2(5.0, 6.0), 1.2),
            line(&[(9.0, 6.0), (20.0, 6.0)]),
            Part::Dot(pos2(5.0, 12.0), 1.2),
            line(&[(9.0, 12.0), (20.0, 12.0)]),
            Part::Dot(pos2(5.0, 18.0), 1.2),
            line(&[(9.0, 18.0), (20.0, 18.0)]),
        ],
        Icon::Menu => vec![
            line(&[(4.0, 6.0), (20.0, 6.0)]),
            line(&[(4.0, 12.0), (20.0, 12.0)]),
            line(&[(4.0, 18.0), (20.0, 18.0)]),
        ],
    }
}

/// Paints `icon` filling `rect` (a square works best) in `color`.
pub fn paint(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let scale = rect.width().min(rect.height()) / 24.0;
    let origin = rect.center() - Vec2::splat(12.0 * scale);
    let at = |p: Pos2| origin + p.to_vec2() * scale;
    // 2px at 24px; never thinner than 1.4px so small icons stay crisp.
    let width = (2.0 * scale).max(1.4);
    let stroke = Stroke::new(width, color);
    // Round caps and joins: a dot of the stroke's width on every vertex.
    let caps = |points: &[Pos2]| {
        for p in points {
            painter.circle_filled(*p, width / 2.0, color);
        }
    };
    for part in parts(icon) {
        match part {
            Part::Line(points) => {
                let points: Vec<Pos2> = points.into_iter().map(at).collect();
                painter.add(egui::Shape::line(points.clone(), stroke));
                caps(&points);
            }
            Part::Shape(points) => {
                let points: Vec<Pos2> = points.into_iter().map(at).collect();
                painter.add(egui::Shape::closed_line(points.clone(), stroke));
                caps(&points);
            }
            Part::Circle(c, r) => {
                painter.circle_stroke(at(c), r * scale, stroke);
            }
            Part::Dot(c, r) => {
                painter.circle_filled(at(c), r * scale, color);
            }
        }
    }
}

/// An icon as a layout atom: drawn in the text colour of the button or label holding it.
#[must_use]
pub fn atom(icon: Icon, size: f32) -> egui::Atom<'static> {
    egui::Atom::paint(Vec2::splat(size), move |ui, args| paint(ui.painter(), args.rect, icon, args.fallback_text_color))
}

/// Draws an icon of `size` points in the current layout.
pub fn show(ui: &mut egui::Ui, icon: Icon, size: f32, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    paint(ui.painter(), rect, icon, color);
    response
}

/// The VietMail logo mark (`VietMail.svg`): a teal rounded square, a white envelope and the
/// light-teal dot. Its colours are fixed in both themes.
pub fn logo(painter: &egui::Painter, rect: Rect) {
    let brand = Color32::from_rgb(0x00, 0x7B, 0x98);
    let accent = Color32::from_rgb(0xA4, 0xF5, 0xF4);
    let s = rect.width().min(rect.height()) / 64.0;
    let o = rect.center() - Vec2::splat(32.0 * s);
    let at = |x: f32, y: f32| o + egui::vec2(x, y) * s;
    let corner = |r: f32| crate::theme::radius(r * s);
    painter.rect_filled(Rect::from_min_size(o, Vec2::splat(64.0 * s)), corner(14.0), brand);
    painter.rect_filled(Rect::from_min_max(at(8.0, 17.0), at(56.0, 50.0)), corner(5.0), Color32::WHITE);
    let flap = vec![at(10.0, 21.0), at(29.0, 35.0), at(32.0, 36.0), at(35.0, 35.0), at(54.0, 21.0)];
    painter.add(egui::Shape::line(flap, Stroke::new((3.8 * s).max(1.2), brand)));
    painter.circle(at(51.0, 17.0), 7.0 * s, accent, Stroke::new((3.0 * s).max(1.0), brand));
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Icon; 62] = [
        Icon::Pen,
        Icon::Inbox,
        Icon::Star,
        Icon::Send,
        Icon::Drafts,
        Icon::Archive,
        Icon::Junk,
        Icon::Trash,
        Icon::Folder,
        Icon::Tag,
        Icon::Search,
        Icon::Refresh,
        Icon::Outbox,
        Icon::Clock,
        Icon::Settings,
        Icon::Sliders,
        Icon::Sun,
        Icon::Moon,
        Icon::Reply,
        Icon::ReplyAll,
        Icon::Forward,
        Icon::ShieldCheck,
        Icon::ShieldAlert,
        Icon::Paperclip,
        Icon::User,
        Icon::More,
        Icon::Pin,
        Icon::Flag,
        Icon::Check,
        Icon::Close,
        Icon::ChevronDown,
        Icon::Plus,
        Icon::Mail,
        Icon::MailOpen,
        Icon::Alert,
        Icon::Info,
        Icon::Lock,
        Icon::Unlock,
        Icon::Calendar,
        Icon::Sparkles,
        Icon::Printer,
        Icon::BookOpen,
        Icon::Mic,
        Icon::Image,
        Icon::Link,
        Icon::Table,
        Icon::Smile,
        Icon::Undo,
        Icon::Filter,
        Icon::Bolt,
        Icon::Broom,
        Icon::Globe,
        Icon::Download,
        Icon::ExternalLink,
        Icon::File,
        Icon::ArrowLeft,
        Icon::Template,
        Icon::Minimize,
        Icon::Maximize,
        Icon::Restore,
        Icon::List,
        Icon::Menu,
    ];

    #[test]
    fn every_icon_stays_inside_its_24_point_grid() {
        for icon in ALL {
            let parts = parts(icon);
            assert!(!parts.is_empty(), "{icon:?}");
            for part in parts {
                let (points, r) = match part {
                    Part::Line(p) | Part::Shape(p) => (p, 0.0),
                    Part::Circle(c, r) | Part::Dot(c, r) => (vec![c], r),
                };
                assert!(!points.is_empty(), "{icon:?}");
                for p in points {
                    assert!(
                        p.x - r >= -0.01 && p.x + r <= 24.01 && p.y - r >= -0.01 && p.y + r <= 24.01,
                        "{icon:?} {p:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn arcs_run_from_start_to_end() {
        let a = arc(12.0, 12.0, 6.0, -90.0, 0.0);
        let (first, last) = (a.first().copied().unwrap(), a.last().copied().unwrap());
        assert!((first - pos2(12.0, 6.0)).length() < 0.01, "{first:?}");
        assert!((last - pos2(18.0, 12.0)).length() < 0.01, "{last:?}");
    }
}
