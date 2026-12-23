//! Vector icons for the drawing toolbar, drawn on a 24 x 24 grid in the TradingView style
//! (1.5 px strokes, small hollow handles): crisp at any scale, one per tool.

use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use iced::{Color, Element, Length, Point, Rectangle, Renderer, Size, Theme, mouse};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolIcon {
    Crosshair,
    Trendline,
    HorizontalLine,
    VerticalLine,
    Box,
    Ruler,
    Fib,
    Long,
    Short,
    Magnet,
    Drawings,
    Trash,
    Ray,
    ExtendedLine,
    Arrow,
    Channel,
    FibExtension,
    Pitchfork,
    Text,
    Path,
    Xabcd,
    Abcd,
    HeadShoulders,
    ElliottImpulse,
    ElliottCorrection,
    ElliottTriangle,
    WyckoffAccumulation,
    WyckoffDistribution,
    StayInDrawingMode,
    VolumeProfile,
    Tpo,
    Calendar,
    Bell,
    FibSpiral,
    FibWedge,
    GannSquareFixed,
    InsidePitchfork,
    HorizontalRay,
    InfoLine,
    TrendAngle,
    Crossline,
    RegressionTrend,
    FlatTopBottom,
    DisjointChannel,
    SchiffPitchfork,
    ModifiedSchiffPitchfork,
    FibChannel,
    FibTimeZone,
    FibSpeedFan,
    TrendFibTime,
    FibCircles,
    FibSpeedArcs,
    Pitchfan,
    GannBox,
    GannSquare,
    GannFan,
    CypherPattern,
    TrianglePattern,
    ThreeDrives,
    ElliottDoubleCombo,
    ElliottTripleCombo,
    CyclicLines,
    TimeCycles,
    SineLine,
    Ellipse,
    TriangleShape,
    Arc,
    Brush,
    Highlighter,
    Callout,
    PriceLabel,
    ArrowUp,
    ArrowDown,
}

struct Icon {
    kind: ToolIcon,
    active: bool,
    /// A small corner triangle: the button opens a group of tools.
    more: bool,
}

pub fn view<'a, Message: 'a>(kind: ToolIcon, active: bool, size: f32) -> Element<'a, Message> {
    iced::widget::canvas(Icon {
        kind,
        active,
        more: false,
    })
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .into()
}

/// A group button's icon (with TradingView's corner mark for "more tools here").
pub fn view_group<'a, Message: 'a>(
    kind: ToolIcon,
    active: bool,
    size: f32,
) -> Element<'a, Message> {
    iced::widget::canvas(Icon {
        kind,
        active,
        more: true,
    })
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .into()
}

impl ToolIcon {
    pub fn of(tool: data::chart::kline::DrawingTool) -> Self {
        use data::chart::kline::DrawingTool as T;
        match tool {
            T::Cursor => Self::Crosshair,
            T::Trendline => Self::Trendline,
            T::Box => Self::Box,
            T::HorizontalLine => Self::HorizontalLine,
            T::VerticalLine => Self::VerticalLine,
            T::Measure => Self::Ruler,
            T::FibRetracement => Self::Fib,
            T::LongPosition => Self::Long,
            T::ShortPosition => Self::Short,
            T::Ray => Self::Ray,
            T::ExtendedLine => Self::ExtendedLine,
            T::Arrow => Self::Arrow,
            T::ParallelChannel => Self::Channel,
            T::FibExtension => Self::FibExtension,
            T::Pitchfork => Self::Pitchfork,
            T::Text => Self::Text,
            T::Path => Self::Path,
            T::XabcdPattern => Self::Xabcd,
            T::AbcdPattern => Self::Abcd,
            T::HeadAndShoulders => Self::HeadShoulders,
            T::ElliottImpulse => Self::ElliottImpulse,
            T::ElliottCorrection => Self::ElliottCorrection,
            T::ElliottTriangle => Self::ElliottTriangle,
            T::WyckoffAccumulation => Self::WyckoffAccumulation,
            T::WyckoffDistribution => Self::WyckoffDistribution,
            T::FixedRangeVolumeProfile => Self::VolumeProfile,
            T::FixedRangeTpo => Self::Tpo,
            T::FibSpiral => Self::FibSpiral,
            T::FibWedge => Self::FibWedge,
            T::GannSquareFixed => Self::GannSquareFixed,
            T::InsidePitchfork => Self::InsidePitchfork,
            T::Ellipse => Self::Ellipse,
            T::TriangleShape => Self::TriangleShape,
            T::Arc => Self::Arc,
            T::Brush => Self::Brush,
            T::Highlighter => Self::Highlighter,
            T::Callout => Self::Callout,
            T::PriceLabel => Self::PriceLabel,
            T::ArrowUp => Self::ArrowUp,
            T::ArrowDown => Self::ArrowDown,
            T::HorizontalRay => Self::HorizontalRay,
            T::InfoLine => Self::InfoLine,
            T::TrendAngle => Self::TrendAngle,
            T::Crossline => Self::Crossline,
            T::RegressionTrend => Self::RegressionTrend,
            T::FlatTopBottom => Self::FlatTopBottom,
            T::DisjointChannel => Self::DisjointChannel,
            T::SchiffPitchfork => Self::SchiffPitchfork,
            T::ModifiedSchiffPitchfork => Self::ModifiedSchiffPitchfork,
            T::FibChannel => Self::FibChannel,
            T::FibTimeZone => Self::FibTimeZone,
            T::FibSpeedFan => Self::FibSpeedFan,
            T::TrendFibTime => Self::TrendFibTime,
            T::FibCircles => Self::FibCircles,
            T::FibSpeedArcs => Self::FibSpeedArcs,
            T::Pitchfan => Self::Pitchfan,
            T::GannBox => Self::GannBox,
            T::GannSquare => Self::GannSquare,
            T::GannFan => Self::GannFan,
            T::CypherPattern => Self::CypherPattern,
            T::TrianglePattern => Self::TrianglePattern,
            T::ThreeDrives => Self::ThreeDrives,
            T::ElliottDoubleCombo => Self::ElliottDoubleCombo,
            T::ElliottTripleCombo => Self::ElliottTripleCombo,
            T::CyclicLines => Self::CyclicLines,
            T::TimeCycles => Self::TimeCycles,
            T::SineLine => Self::SineLine,
        }
    }
}

impl<Message> canvas::Program<Message> for Icon {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let palette = theme.extended_palette();
        let ink = if self.active {
            palette.primary.base.color
        } else {
            palette.background.base.text.scale_alpha(0.85)
        };
        let k = bounds.width.min(bounds.height) / 24.0;
        let p = |x: f32, y: f32| Point::new(x * k, y * k);
        let line = |frame: &mut Frame, a: Point, b: Point, color: Color| {
            frame.stroke(
                &Path::line(a, b),
                Stroke::default().with_color(color).with_width(1.5 * k),
            );
        };
        let handle = |frame: &mut Frame, c: Point, color: Color| {
            frame.stroke(
                &Path::circle(c, 2.0 * k),
                Stroke::default().with_color(color).with_width(1.3 * k),
            );
        };
        let green = Color::from_rgb8(38, 166, 154);
        let red = Color::from_rgb8(239, 83, 80);
        let zigzag = |frame: &mut Frame, pts: &[(f32, f32)], color: Color| {
            frame.stroke(
                &Path::new(|path| {
                    path.move_to(p(pts[0].0, pts[0].1));
                    for (x, y) in &pts[1..] {
                        path.line_to(p(*x, *y));
                    }
                }),
                Stroke::default().with_color(color).with_width(1.4 * k),
            );
        };
        let small = |frame: &mut Frame, content: &str, x: f32, y: f32, color: Color, size: f32| {
            frame.fill_text(canvas::Text {
                content: content.to_owned(),
                position: p(x, y),
                color,
                size: (size * k).into(),
                align_x: iced::Alignment::Center.into(),
                align_y: iced::Alignment::Center.into(),
                font: iced::Font::MONOSPACE,
                ..Default::default()
            });
        };
        if self.more {
            frame.fill(
                &Path::new(|path| {
                    path.move_to(p(24.0, 19.0));
                    path.line_to(p(24.0, 24.0));
                    path.line_to(p(19.0, 24.0));
                    path.close();
                }),
                ink.scale_alpha(0.7),
            );
        }

        match self.kind {
            ToolIcon::Crosshair => {
                line(&mut frame, p(12.0, 3.0), p(12.0, 9.5), ink);
                line(&mut frame, p(12.0, 14.5), p(12.0, 21.0), ink);
                line(&mut frame, p(3.0, 12.0), p(9.5, 12.0), ink);
                line(&mut frame, p(14.5, 12.0), p(21.0, 12.0), ink);
            }
            ToolIcon::Trendline => {
                line(&mut frame, p(7.0, 17.0), p(17.0, 7.0), ink);
                handle(&mut frame, p(5.5, 18.5), ink);
                handle(&mut frame, p(18.5, 5.5), ink);
            }
            ToolIcon::HorizontalLine => {
                line(&mut frame, p(3.0, 12.0), p(10.0, 12.0), ink);
                line(&mut frame, p(14.0, 12.0), p(21.0, 12.0), ink);
                handle(&mut frame, p(12.0, 12.0), ink);
            }
            ToolIcon::VerticalLine => {
                line(&mut frame, p(12.0, 3.0), p(12.0, 10.0), ink);
                line(&mut frame, p(12.0, 14.0), p(12.0, 21.0), ink);
                handle(&mut frame, p(12.0, 12.0), ink);
            }
            ToolIcon::Box => {
                frame.stroke(
                    &Path::rectangle(p(5.5, 7.5), Size::new(13.0 * k, 9.0 * k)),
                    Stroke::default().with_color(ink).with_width(1.5 * k),
                );
                handle(&mut frame, p(5.5, 7.5), ink);
                handle(&mut frame, p(18.5, 16.5), ink);
            }
            ToolIcon::Ruler => {
                // a ruler at 45 degrees with five ticks
                let a = p(4.0, 15.0);
                let b = p(15.0, 4.0);
                let c = p(20.0, 9.0);
                let d = p(9.0, 20.0);
                frame.stroke(
                    &Path::new(|path| {
                        path.move_to(a);
                        path.line_to(b);
                        path.line_to(c);
                        path.line_to(d);
                        path.close();
                    }),
                    Stroke::default().with_color(ink).with_width(1.4 * k),
                );
                for i in 1..=4 {
                    let t = i as f32 / 5.0;
                    let base = Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
                    let len = if i % 2 == 0 { 3.5 } else { 2.2 };
                    line(
                        &mut frame,
                        base,
                        Point::new(base.x + len * k, base.y + len * k),
                        ink,
                    );
                }
            }
            ToolIcon::Fib => {
                for (i, y) in [5.0, 9.5, 14.0, 19.0].iter().enumerate() {
                    let x0 = if i % 2 == 0 { 4.0 } else { 6.0 };
                    line(
                        &mut frame,
                        p(x0, *y),
                        p(20.0, *y),
                        ink.scale_alpha(if i == 1 || i == 2 { 0.7 } else { 1.0 }),
                    );
                }
                frame.stroke(
                    &Path::line(p(5.0, 19.0), p(18.0, 5.0)),
                    Stroke {
                        line_dash: canvas::LineDash {
                            segments: &[2.0, 2.0],
                            offset: 0,
                        },
                        ..Default::default()
                    }
                    .with_color(ink)
                    .with_width(1.2 * k),
                );
            }
            ToolIcon::Long | ToolIcon::Short => {
                let long = self.kind == ToolIcon::Long;
                let (top, bottom) = if long { (green, red) } else { (red, green) };
                frame.fill_rectangle(
                    p(5.0, 4.0),
                    Size::new(14.0 * k, 9.0 * k),
                    top.scale_alpha(0.35),
                );
                frame.fill_rectangle(
                    p(5.0, 13.0),
                    Size::new(14.0 * k, 7.0 * k),
                    bottom.scale_alpha(0.35),
                );
                frame.stroke(
                    &Path::rectangle(p(5.0, 4.0), Size::new(14.0 * k, 16.0 * k)),
                    Stroke::default().with_color(ink).with_width(1.2 * k),
                );
                line(&mut frame, p(5.0, 13.0), p(19.0, 13.0), ink);
                // arrow in the trade's direction
                let (from, to) = if long {
                    (p(12.0, 18.0), p(12.0, 7.0))
                } else {
                    (p(12.0, 6.0), p(12.0, 17.0))
                };
                line(&mut frame, from, to, ink);
                let dir = if long { 1.0 } else { -1.0 };
                line(
                    &mut frame,
                    to,
                    Point::new(to.x - 3.0 * k, to.y + dir * 3.0 * k),
                    ink,
                );
                line(
                    &mut frame,
                    to,
                    Point::new(to.x + 3.0 * k, to.y + dir * 3.0 * k),
                    ink,
                );
            }
            ToolIcon::Magnet => {
                frame.stroke(
                    &Path::new(|path| {
                        path.move_to(p(6.0, 4.0));
                        path.line_to(p(6.0, 12.0));
                        path.arc(canvas::path::Arc {
                            center: p(12.0, 12.0),
                            radius: 6.0 * k,
                            start_angle: iced::Radians(std::f32::consts::PI),
                            end_angle: iced::Radians(0.0),
                        });
                        path.line_to(p(18.0, 4.0));
                    }),
                    Stroke::default().with_color(ink).with_width(1.5 * k),
                );
                line(&mut frame, p(4.5, 7.5), p(7.5, 7.5), ink);
                line(&mut frame, p(16.5, 7.5), p(19.5, 7.5), ink);
            }
            ToolIcon::Drawings => {
                for (i, y) in [6.0, 12.0, 18.0].iter().enumerate() {
                    handle(&mut frame, p(5.5, *y), ink);
                    line(&mut frame, p(9.0, *y), p(20.0 - i as f32 * 2.0, *y), ink);
                }
            }
            ToolIcon::Ray => {
                line(&mut frame, p(6.0, 18.0), p(21.0, 5.0), ink);
                handle(&mut frame, p(5.0, 19.0), ink);
                handle(&mut frame, p(12.0, 13.0), ink);
            }
            ToolIcon::ExtendedLine => {
                line(&mut frame, p(2.0, 21.0), p(22.0, 3.0), ink);
                handle(&mut frame, p(8.0, 15.6), ink);
                handle(&mut frame, p(16.0, 8.4), ink);
            }
            ToolIcon::Arrow => {
                line(&mut frame, p(5.0, 19.0), p(18.0, 6.0), ink);
                frame.fill(
                    &Path::new(|path| {
                        path.move_to(p(20.0, 4.0));
                        path.line_to(p(12.5, 6.5));
                        path.line_to(p(17.5, 11.5));
                        path.close();
                    }),
                    ink,
                );
            }
            ToolIcon::Channel => {
                line(&mut frame, p(3.0, 15.0), p(21.0, 6.0), ink);
                line(&mut frame, p(3.0, 21.0), p(21.0, 12.0), ink);
                handle(&mut frame, p(12.0, 16.5), ink);
            }
            ToolIcon::FibExtension => {
                zigzag(
                    &mut frame,
                    &[(3.0, 20.0), (9.0, 9.0), (13.0, 15.0)],
                    ink.scale_alpha(0.8),
                );
                for y in [4.0, 9.0, 14.0] {
                    line(&mut frame, p(13.0, y), p(22.0, y), ink);
                }
            }
            ToolIcon::Pitchfork => {
                line(&mut frame, p(3.0, 12.0), p(21.0, 12.0), ink);
                line(&mut frame, p(10.0, 5.0), p(21.0, 5.0), ink);
                line(&mut frame, p(10.0, 19.0), p(21.0, 19.0), ink);
                line(
                    &mut frame,
                    p(10.0, 5.0),
                    p(10.0, 19.0),
                    ink.scale_alpha(0.7),
                );
                handle(&mut frame, p(3.0, 12.0), ink);
            }
            ToolIcon::Text => {
                line(&mut frame, p(5.0, 5.0), p(19.0, 5.0), ink);
                line(&mut frame, p(12.0, 5.0), p(12.0, 20.0), ink);
                line(&mut frame, p(9.0, 20.0), p(15.0, 20.0), ink);
            }
            ToolIcon::Path => {
                zigzag(
                    &mut frame,
                    &[(3.0, 18.0), (8.0, 8.0), (14.0, 15.0), (21.0, 5.0)],
                    ink,
                );
                handle(&mut frame, p(8.0, 8.0), ink);
                handle(&mut frame, p(14.0, 15.0), ink);
            }
            ToolIcon::Xabcd => {
                frame.fill(
                    &Path::new(|path| {
                        path.move_to(p(2.0, 19.0));
                        path.line_to(p(7.0, 5.0));
                        path.line_to(p(11.0, 14.0));
                        path.close();
                        path.move_to(p(11.0, 14.0));
                        path.line_to(p(16.0, 8.0));
                        path.line_to(p(21.0, 19.0));
                        path.close();
                    }),
                    ink.scale_alpha(0.25),
                );
                zigzag(
                    &mut frame,
                    &[
                        (2.0, 19.0),
                        (7.0, 5.0),
                        (11.0, 14.0),
                        (16.0, 8.0),
                        (21.0, 19.0),
                    ],
                    ink,
                );
            }
            ToolIcon::Abcd => {
                zigzag(
                    &mut frame,
                    &[(3.0, 19.0), (9.0, 6.0), (14.0, 13.0), (21.0, 3.0)],
                    ink,
                );
                small(&mut frame, "D", 19.0, 13.0, ink, 8.0);
            }
            ToolIcon::HeadShoulders => {
                zigzag(
                    &mut frame,
                    &[
                        (1.0, 19.0),
                        (5.0, 11.0),
                        (8.0, 15.0),
                        (12.0, 4.0),
                        (16.0, 15.0),
                        (19.0, 11.0),
                        (23.0, 19.0),
                    ],
                    ink,
                );
                line(
                    &mut frame,
                    p(4.0, 15.0),
                    p(20.0, 15.0),
                    ink.scale_alpha(0.6),
                );
            }
            ToolIcon::ElliottImpulse => {
                zigzag(
                    &mut frame,
                    &[
                        (2.0, 21.0),
                        (6.0, 13.0),
                        (9.0, 17.0),
                        (15.0, 5.0),
                        (18.0, 10.0),
                        (22.0, 3.0),
                    ],
                    ink,
                );
                small(&mut frame, "5", 20.5, 9.5, ink, 7.5);
            }
            ToolIcon::ElliottCorrection => {
                zigzag(
                    &mut frame,
                    &[(3.0, 4.0), (10.0, 15.0), (14.0, 9.0), (21.0, 20.0)],
                    ink,
                );
                small(&mut frame, "C", 18.0, 12.0, ink, 7.5);
            }
            ToolIcon::ElliottTriangle => {
                zigzag(
                    &mut frame,
                    &[
                        (2.0, 4.0),
                        (6.0, 20.0),
                        (10.0, 7.0),
                        (14.0, 17.0),
                        (18.0, 10.0),
                        (22.0, 14.0),
                    ],
                    ink,
                );
            }
            ToolIcon::WyckoffAccumulation | ToolIcon::WyckoffDistribution => {
                let acc = self.kind == ToolIcon::WyckoffAccumulation;
                let (top, bottom) = (8.0, 17.0);
                line(&mut frame, p(4.0, top), p(20.0, top), ink.scale_alpha(0.6));
                line(
                    &mut frame,
                    p(4.0, bottom),
                    p(20.0, bottom),
                    ink.scale_alpha(0.6),
                );
                if acc {
                    zigzag(
                        &mut frame,
                        &[
                            (1.0, 3.0),
                            (4.0, 17.0),
                            (7.0, 8.0),
                            (10.0, 16.0),
                            (14.0, 20.0),
                            (18.0, 8.0),
                            (22.0, 2.0),
                        ],
                        ink,
                    );
                } else {
                    zigzag(
                        &mut frame,
                        &[
                            (1.0, 21.0),
                            (4.0, 8.0),
                            (7.0, 17.0),
                            (10.0, 9.0),
                            (14.0, 5.0),
                            (18.0, 17.0),
                            (22.0, 22.0),
                        ],
                        ink,
                    );
                }
                small(
                    &mut frame,
                    "W",
                    12.0,
                    12.5,
                    if acc { green } else { red },
                    8.0,
                );
            }
            ToolIcon::VolumeProfile => {
                line(&mut frame, p(4.0, 3.0), p(4.0, 21.0), ink.scale_alpha(0.7));
                for (y, w) in [
                    (5.0, 6.0),
                    (8.5, 10.0),
                    (12.0, 15.0),
                    (15.5, 9.0),
                    (19.0, 5.0),
                ] {
                    frame.fill_rectangle(
                        p(5.0, y - 1.2),
                        Size::new(w * k, 2.4 * k),
                        if y == 12.0 { red } else { ink },
                    );
                }
            }
            ToolIcon::Tpo => {
                for (row, letters) in ["A", "AB", "ABC", "BC", "C"].iter().enumerate() {
                    small(
                        &mut frame,
                        letters,
                        4.0 + letters.len() as f32 * 2.6,
                        4.0 + row as f32 * 4.0,
                        ink,
                        5.2,
                    );
                }
            }
            ToolIcon::HorizontalRay => {
                line(&mut frame, p(5.0, 12.0), p(22.0, 12.0), ink);
                handle(&mut frame, p(5.0, 12.0), ink);
            }
            ToolIcon::InfoLine => {
                line(&mut frame, p(4.0, 19.0), p(15.0, 9.0), ink);
                handle(&mut frame, p(4.0, 19.0), ink);
                handle(&mut frame, p(15.0, 9.0), ink);
                frame.stroke(
                    &Path::rectangle(p(15.0, 2.5), Size::new(7.0 * k, 5.0 * k)),
                    Stroke::default().with_color(ink).with_width(1.1 * k),
                );
            }
            ToolIcon::TrendAngle => {
                line(&mut frame, p(4.0, 19.0), p(19.0, 6.0), ink);
                line(
                    &mut frame,
                    p(4.0, 19.0),
                    p(21.0, 19.0),
                    ink.scale_alpha(0.6),
                );
                frame.stroke(
                    &Path::new(|path| {
                        path.arc(canvas::path::Arc {
                            center: p(4.0, 19.0),
                            radius: 8.0 * k,
                            start_angle: iced::Radians(-0.72),
                            end_angle: iced::Radians(0.0),
                        });
                    }),
                    Stroke::default().with_color(ink).with_width(1.2 * k),
                );
            }
            ToolIcon::Crossline => {
                line(&mut frame, p(12.0, 2.0), p(12.0, 22.0), ink);
                line(&mut frame, p(2.0, 12.0), p(22.0, 12.0), ink);
                handle(&mut frame, p(12.0, 12.0), ink);
            }
            ToolIcon::RegressionTrend => {
                line(&mut frame, p(3.0, 13.0), p(21.0, 4.0), ink);
                line(&mut frame, p(3.0, 20.0), p(21.0, 11.0), ink);
                line(&mut frame, p(3.0, 16.5), p(21.0, 7.5), ink.scale_alpha(0.5));
            }
            ToolIcon::FlatTopBottom => {
                line(&mut frame, p(3.0, 6.0), p(21.0, 6.0), ink);
                line(&mut frame, p(3.0, 20.0), p(21.0, 11.0), ink);
                handle(&mut frame, p(21.0, 6.0), ink);
            }
            ToolIcon::DisjointChannel => {
                line(&mut frame, p(3.0, 9.0), p(21.0, 4.0), ink);
                line(&mut frame, p(3.0, 15.0), p(21.0, 21.0), ink);
            }
            ToolIcon::SchiffPitchfork | ToolIcon::ModifiedSchiffPitchfork => {
                let ox = if self.kind == ToolIcon::SchiffPitchfork {
                    3.0
                } else {
                    6.5
                };
                line(&mut frame, p(ox, 15.0), p(21.0, 9.0), ink);
                line(&mut frame, p(10.0, 5.0), p(21.0, 2.0), ink);
                line(&mut frame, p(10.0, 18.0), p(21.0, 15.0), ink);
                line(
                    &mut frame,
                    p(10.0, 5.0),
                    p(10.0, 18.0),
                    ink.scale_alpha(0.6),
                );
                handle(&mut frame, p(ox, 15.0), ink);
            }
            ToolIcon::FibChannel => {
                for (i, dy) in [0.0f32, 5.0, 9.0, 14.0].iter().enumerate() {
                    line(
                        &mut frame,
                        p(3.0, 10.0 + dy),
                        p(21.0, 3.0 + dy),
                        ink.scale_alpha(if i == 0 || i == 3 { 1.0 } else { 0.6 }),
                    );
                }
            }
            ToolIcon::FibTimeZone => {
                for (i, x) in [3.0f32, 6.0, 9.0, 12.0, 16.0, 22.0].iter().enumerate() {
                    line(
                        &mut frame,
                        p(*x, 3.0),
                        p(*x, 21.0),
                        ink.scale_alpha(if i < 2 { 1.0 } else { 0.7 }),
                    );
                }
            }
            ToolIcon::TrendFibTime => {
                zigzag(
                    &mut frame,
                    &[(2.0, 19.0), (7.0, 8.0), (10.0, 14.0)],
                    ink.scale_alpha(0.7),
                );
                for x in [13.0f32, 17.0, 21.0] {
                    line(&mut frame, p(x, 3.0), p(x, 21.0), ink);
                }
            }
            ToolIcon::FibSpeedFan | ToolIcon::GannFan | ToolIcon::Pitchfan => {
                let n: &[(f32, f32)] = match self.kind {
                    ToolIcon::GannFan => &[
                        (21.0, 3.0),
                        (21.0, 8.0),
                        (21.0, 13.0),
                        (16.0, 3.0),
                        (9.0, 3.0),
                    ],
                    ToolIcon::Pitchfan => &[(21.0, 4.0), (21.0, 9.0), (21.0, 14.0)],
                    _ => &[(21.0, 4.0), (21.0, 10.0), (21.0, 15.0), (14.0, 3.0)],
                };
                for (x, y) in n {
                    line(&mut frame, p(3.0, 20.0), p(*x, *y), ink);
                }
                if self.kind == ToolIcon::Pitchfan {
                    line(
                        &mut frame,
                        p(18.0, 3.0),
                        p(18.0, 15.0),
                        ink.scale_alpha(0.6),
                    );
                }
                handle(&mut frame, p(3.0, 20.0), ink);
            }
            ToolIcon::FibCircles | ToolIcon::FibSpeedArcs => {
                for r in [3.5f32, 6.5, 9.5] {
                    frame.stroke(
                        &Path::new(|path| {
                            if self.kind == ToolIcon::FibCircles {
                                path.circle(p(12.0, 12.0), r * k);
                            } else {
                                path.arc(canvas::path::Arc {
                                    center: p(12.0, 19.0),
                                    radius: r * k,
                                    start_angle: iced::Radians(std::f32::consts::PI),
                                    end_angle: iced::Radians(2.0 * std::f32::consts::PI),
                                });
                            }
                        }),
                        Stroke::default().with_color(ink).with_width(1.3 * k),
                    );
                }
            }
            ToolIcon::GannBox | ToolIcon::GannSquare => {
                frame.stroke(
                    &Path::rectangle(p(3.0, 3.0), Size::new(18.0 * k, 18.0 * k)),
                    Stroke::default().with_color(ink).with_width(1.4 * k),
                );
                for t in [7.5f32, 12.0, 16.5] {
                    line(&mut frame, p(t, 3.0), p(t, 21.0), ink.scale_alpha(0.55));
                    line(&mut frame, p(3.0, t), p(21.0, t), ink.scale_alpha(0.55));
                }
                if self.kind == ToolIcon::GannSquare {
                    line(&mut frame, p(3.0, 21.0), p(21.0, 3.0), ink);
                }
            }
            ToolIcon::CypherPattern => {
                zigzag(
                    &mut frame,
                    &[
                        (2.0, 19.0),
                        (7.0, 9.0),
                        (11.0, 14.0),
                        (16.0, 3.0),
                        (21.0, 16.0),
                    ],
                    ink,
                );
                small(&mut frame, "C", 16.0, 7.5, ink, 7.0);
            }
            ToolIcon::TrianglePattern => {
                zigzag(
                    &mut frame,
                    &[(2.0, 3.0), (7.0, 20.0), (12.0, 7.0), (17.0, 16.0)],
                    ink,
                );
                line(&mut frame, p(2.0, 3.0), p(22.0, 11.0), ink.scale_alpha(0.5));
                line(
                    &mut frame,
                    p(7.0, 20.0),
                    p(22.0, 13.0),
                    ink.scale_alpha(0.5),
                );
            }
            ToolIcon::ThreeDrives => {
                zigzag(
                    &mut frame,
                    &[
                        (1.0, 21.0),
                        (5.0, 14.0),
                        (8.0, 17.0),
                        (12.0, 9.0),
                        (15.0, 12.0),
                        (19.0, 3.0),
                        (23.0, 8.0),
                    ],
                    ink,
                );
                small(&mut frame, "3", 19.0, 13.0, ink, 7.5);
            }
            ToolIcon::ElliottDoubleCombo => {
                zigzag(
                    &mut frame,
                    &[(2.0, 4.0), (9.0, 15.0), (14.0, 9.0), (21.0, 20.0)],
                    ink,
                );
                small(&mut frame, "Y", 19.0, 12.0, ink, 7.5);
            }
            ToolIcon::ElliottTripleCombo => {
                zigzag(
                    &mut frame,
                    &[
                        (1.0, 3.0),
                        (6.0, 12.0),
                        (9.0, 8.0),
                        (14.0, 16.0),
                        (17.0, 12.0),
                        (22.0, 21.0),
                    ],
                    ink,
                );
                small(&mut frame, "Z", 20.0, 12.0, ink, 7.5);
            }
            ToolIcon::CyclicLines => {
                for x in [3.0f32, 9.0, 15.0, 21.0] {
                    line(&mut frame, p(x, 3.0), p(x, 21.0), ink);
                }
            }
            ToolIcon::TimeCycles => {
                for cx in [6.0f32, 18.0] {
                    frame.stroke(
                        &Path::new(|path| {
                            path.arc(canvas::path::Arc {
                                center: p(cx, 18.0),
                                radius: 6.0 * k,
                                start_angle: iced::Radians(std::f32::consts::PI),
                                end_angle: iced::Radians(2.0 * std::f32::consts::PI),
                            });
                        }),
                        Stroke::default().with_color(ink).with_width(1.4 * k),
                    );
                }
                line(
                    &mut frame,
                    p(0.0, 18.0),
                    p(24.0, 18.0),
                    ink.scale_alpha(0.5),
                );
            }
            ToolIcon::SineLine => {
                frame.stroke(
                    &Path::new(|path| {
                        for i in 0..=40 {
                            let x = 2.0 + i as f32 * 0.5;
                            let y = 12.0 - 7.0 * (x * std::f32::consts::PI / 6.0).sin();
                            if i == 0 {
                                path.move_to(p(x, y))
                            } else {
                                path.line_to(p(x, y))
                            }
                        }
                    }),
                    Stroke::default().with_color(ink).with_width(1.5 * k),
                );
            }
            ToolIcon::FibSpiral => {
                frame.stroke(
                    &Path::new(|path| {
                        for i in 0..=80 {
                            let a = i as f32 * 0.12;
                            let r = 0.9 * (0.306 * a).exp();
                            let point = p(12.0 + r * a.cos(), 12.0 - r * a.sin());
                            if i == 0 {
                                path.move_to(point)
                            } else {
                                path.line_to(point)
                            }
                        }
                    }),
                    Stroke::default().with_color(ink).with_width(1.4 * k),
                );
            }
            ToolIcon::FibWedge => {
                line(&mut frame, p(3.0, 20.0), p(21.0, 4.0), ink);
                line(&mut frame, p(3.0, 20.0), p(21.0, 19.0), ink);
                for r in [7.0f32, 12.0, 17.0] {
                    frame.stroke(
                        &Path::new(|path| {
                            path.arc(canvas::path::Arc {
                                center: p(3.0, 20.0),
                                radius: r * k,
                                start_angle: iced::Radians(-0.72),
                                end_angle: iced::Radians(-0.03),
                            });
                        }),
                        Stroke::default()
                            .with_color(ink.scale_alpha(0.75))
                            .with_width(1.2 * k),
                    );
                }
            }
            ToolIcon::GannSquareFixed => {
                frame.stroke(
                    &Path::rectangle(p(4.0, 4.0), Size::new(16.0 * k, 16.0 * k)),
                    Stroke::default().with_color(ink).with_width(1.4 * k),
                );
                line(&mut frame, p(4.0, 20.0), p(20.0, 4.0), ink);
                line(&mut frame, p(4.0, 4.0), p(20.0, 20.0), ink.scale_alpha(0.6));
                line(
                    &mut frame,
                    p(12.0, 4.0),
                    p(12.0, 20.0),
                    ink.scale_alpha(0.5),
                );
                line(
                    &mut frame,
                    p(4.0, 12.0),
                    p(20.0, 12.0),
                    ink.scale_alpha(0.5),
                );
            }
            ToolIcon::InsidePitchfork => {
                line(&mut frame, p(8.0, 12.0), p(21.0, 12.0), ink);
                line(&mut frame, p(12.0, 6.0), p(21.0, 6.0), ink);
                line(&mut frame, p(12.0, 18.0), p(21.0, 18.0), ink);
                line(
                    &mut frame,
                    p(12.0, 6.0),
                    p(12.0, 18.0),
                    ink.scale_alpha(0.6),
                );
                line(&mut frame, p(3.0, 12.0), p(8.0, 12.0), ink.scale_alpha(0.5));
                handle(&mut frame, p(8.0, 12.0), ink);
            }
            ToolIcon::Ellipse => {
                frame.stroke(
                    &Path::circle(p(12.0, 12.0), 8.0 * k),
                    Stroke::default().with_color(ink).with_width(1.5 * k),
                );
                handle(&mut frame, p(20.0, 12.0), ink);
            }
            ToolIcon::TriangleShape => {
                zigzag(
                    &mut frame,
                    &[(12.0, 4.0), (21.0, 19.0), (3.0, 19.0), (12.0, 4.0)],
                    ink,
                );
            }
            ToolIcon::Arc => {
                frame.stroke(
                    &Path::new(|path| {
                        path.move_to(p(3.0, 19.0));
                        path.quadratic_curve_to(p(12.0, -4.0), p(21.0, 19.0));
                    }),
                    Stroke::default().with_color(ink).with_width(1.5 * k),
                );
                handle(&mut frame, p(3.0, 19.0), ink);
                handle(&mut frame, p(21.0, 19.0), ink);
            }
            ToolIcon::Brush | ToolIcon::Highlighter => {
                let wide = matches!(self.kind, ToolIcon::Highlighter);
                frame.stroke(
                    &Path::new(|path| {
                        path.move_to(p(3.0, 17.0));
                        path.bezier_curve_to(p(8.0, 3.0), p(12.0, 26.0), p(21.0, 7.0));
                    }),
                    Stroke::default()
                        .with_color(if wide { ink.scale_alpha(0.45) } else { ink })
                        .with_width(if wide { 6.0 * k } else { 2.0 * k }),
                );
            }
            ToolIcon::Callout => {
                zigzag(
                    &mut frame,
                    &[
                        (4.0, 4.0),
                        (20.0, 4.0),
                        (20.0, 14.0),
                        (11.0, 14.0),
                        (6.0, 20.0),
                        (6.0, 14.0),
                        (4.0, 14.0),
                        (4.0, 4.0),
                    ],
                    ink,
                );
                line(&mut frame, p(8.0, 9.0), p(16.0, 9.0), ink);
            }
            ToolIcon::PriceLabel => {
                zigzag(
                    &mut frame,
                    &[
                        (3.0, 19.0),
                        (6.0, 14.0),
                        (6.0, 6.0),
                        (21.0, 6.0),
                        (21.0, 14.0),
                        (10.0, 14.0),
                        (3.0, 19.0),
                    ],
                    ink,
                );
                small(&mut frame, "$", 13.5, 10.0, ink, 7.0);
            }
            ToolIcon::ArrowUp | ToolIcon::ArrowDown => {
                let up = matches!(self.kind, ToolIcon::ArrowUp);
                let y = |v: f32| if up { v } else { 24.0 - v };
                line(&mut frame, p(12.0, y(4.0)), p(12.0, y(20.0)), ink);
                line(&mut frame, p(12.0, y(4.0)), p(6.5, y(10.0)), ink);
                line(&mut frame, p(12.0, y(4.0)), p(17.5, y(10.0)), ink);
            }
            ToolIcon::Bell => {
                frame.stroke(
                    &Path::new(|path| {
                        path.move_to(p(5.0, 17.0));
                        path.line_to(p(7.0, 14.5));
                        path.line_to(p(7.0, 10.5));
                        path.arc(canvas::path::Arc {
                            center: p(12.0, 10.5),
                            radius: 5.0 * k,
                            start_angle: iced::Radians(std::f32::consts::PI),
                            end_angle: iced::Radians(2.0 * std::f32::consts::PI),
                        });
                        path.line_to(p(17.0, 14.5));
                        path.line_to(p(19.0, 17.0));
                        path.close();
                    }),
                    Stroke::default().with_color(ink).with_width(1.4 * k),
                );
                if self.active {
                    frame.fill(
                        &Path::new(|path| {
                            path.move_to(p(5.0, 17.0));
                            path.line_to(p(7.0, 14.5));
                            path.line_to(p(7.0, 10.5));
                            path.arc(canvas::path::Arc {
                                center: p(12.0, 10.5),
                                radius: 5.0 * k,
                                start_angle: iced::Radians(std::f32::consts::PI),
                                end_angle: iced::Radians(2.0 * std::f32::consts::PI),
                            });
                            path.line_to(p(17.0, 14.5));
                            path.line_to(p(19.0, 17.0));
                            path.close();
                        }),
                        ink.scale_alpha(0.35),
                    );
                }
                line(&mut frame, p(12.0, 3.5), p(12.0, 5.5), ink);
                frame.stroke(
                    &Path::new(|path| {
                        path.arc(canvas::path::Arc {
                            center: p(12.0, 18.5),
                            radius: 2.2 * k,
                            start_angle: iced::Radians(0.0),
                            end_angle: iced::Radians(std::f32::consts::PI),
                        });
                    }),
                    Stroke::default().with_color(ink).with_width(1.4 * k),
                );
            }
            ToolIcon::Calendar => {
                frame.stroke(
                    &Path::rectangle(p(4.0, 5.5), Size::new(16.0 * k, 15.0 * k)),
                    Stroke::default().with_color(ink).with_width(1.5 * k),
                );
                line(&mut frame, p(4.0, 10.0), p(20.0, 10.0), ink);
                line(&mut frame, p(8.5, 3.0), p(8.5, 7.5), ink);
                line(&mut frame, p(15.5, 3.0), p(15.5, 7.5), ink);
                for (x, y) in [
                    (8.0, 13.5),
                    (12.0, 13.5),
                    (16.0, 13.5),
                    (8.0, 17.0),
                    (12.0, 17.0),
                ] {
                    frame.fill_rectangle(p(x - 1.0, y - 1.0), Size::new(2.0 * k, 2.0 * k), ink);
                }
                frame.fill_rectangle(p(15.0, 16.0), Size::new(2.2 * k, 2.2 * k), red);
            }
            ToolIcon::StayInDrawingMode => {
                // a pencil with a small lock: keep the tool after drawing
                line(&mut frame, p(5.0, 19.0), p(15.0, 9.0), ink);
                line(&mut frame, p(7.0, 21.0), p(17.0, 11.0), ink);
                line(&mut frame, p(5.0, 19.0), p(4.0, 22.0), ink);
                line(&mut frame, p(4.0, 22.0), p(7.0, 21.0), ink);
                frame.stroke(
                    &Path::rectangle(p(15.0, 3.5), Size::new(6.0 * k, 5.0 * k)),
                    Stroke::default().with_color(ink).with_width(1.2 * k),
                );
                frame.stroke(
                    &Path::circle(p(18.0, 3.5), 2.0 * k),
                    Stroke::default().with_color(ink).with_width(1.1 * k),
                );
            }
            ToolIcon::Trash => {
                line(&mut frame, p(5.0, 7.0), p(19.0, 7.0), ink);
                line(&mut frame, p(10.0, 4.5), p(14.0, 4.5), ink);
                frame.stroke(
                    &Path::new(|path| {
                        path.move_to(p(7.0, 7.0));
                        path.line_to(p(8.0, 20.0));
                        path.line_to(p(16.0, 20.0));
                        path.line_to(p(17.0, 7.0));
                    }),
                    Stroke::default().with_color(ink).with_width(1.5 * k),
                );
                line(
                    &mut frame,
                    p(10.5, 10.0),
                    p(10.5, 17.0),
                    ink.scale_alpha(0.8),
                );
                line(
                    &mut frame,
                    p(13.5, 10.0),
                    p(13.5, 17.0),
                    ink.scale_alpha(0.8),
                );
            }
        }
        vec![frame.into_geometry()]
    }
}
