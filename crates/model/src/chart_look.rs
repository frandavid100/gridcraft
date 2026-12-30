//! How a chart looks in the file it was read from: what [`crate::Chart`] doesn't hold, because the
//! chart is kept whole beside it. Sizes are in pixels and places in parts of the chart's size.

pub type Rgba = [u8; 4];

/// What paints an area or a line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Paint {
    /// What the application chooses.
    #[default]
    Auto,
    None,
    Color(Rgba),
}

impl Paint {
    pub fn or(self, auto: Rgba) -> Option<Rgba> {
        match self {
            Paint::Auto => Some(auto),
            Paint::None => None,
            Paint::Color(c) => Some(c),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LineLook {
    pub paint: Paint,
    pub width: Option<f32>,
    /// Lengths of its dashes and of the gaps after them, in widths of the line. Empty when solid.
    pub dash: &'static [f32],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextLook {
    pub size: f32,
    pub bold: bool,
    pub color: Rgba,
    /// Degrees clockwise; `None` where the application chooses.
    pub turn: Option<f32>,
}

impl Default for TextLook {
    fn default() -> Self {
        TextLook { size: 40.0 / 3.0, bold: false, color: [0, 0, 0, 255], turn: None }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoxLook {
    pub fill: Paint,
    pub line: LineLook,
}

/// Where something was put by hand.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub w: Option<f32>,
    pub h: Option<f32>,
    /// Of a plot area: without its axes' labels.
    pub inner: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TitleLook {
    pub text: TextLook,
    pub area: BoxLook,
    pub place: Option<Place>,
    pub overlay: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LegendLook {
    pub text: TextLook,
    pub area: BoxLook,
    pub place: Option<Place>,
    pub overlay: bool,
    /// Entries taken out, by their place.
    pub hidden: Vec<usize>,
}

/// Where an axis crosses the other one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Crossing {
    #[default]
    Zero,
    Min,
    Max,
    At(f64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LabelSide {
    #[default]
    Axis,
    Low,
    High,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ticks {
    pub inside: bool,
    pub outside: bool,
}

/// The unit a date axis counts in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateUnit {
    Days,
    Months,
    Years,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AxisLook {
    pub deleted: bool,
    pub reversed: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub major: Option<f64>,
    pub log: Option<f64>,
    /// The number format of the labels; `None` is the one of the data.
    pub format: Option<String>,
    pub labels: LabelSide,
    pub ticks: Ticks,
    pub line: LineLook,
    /// Its major gridlines.
    pub grid: Option<LineLook>,
    pub text: TextLook,
    pub title: Option<(String, TitleLook)>,
    /// Where this axis stands on the other one.
    pub crosses: Crossing,
    /// Values are drawn in the middle of the categories, not between them (a value axis says so).
    pub mid_category: bool,
    /// One label, or one mark, of each so many categories.
    pub label_skip: Option<usize>,
    pub tick_skip: Option<usize>,
    /// The labels are in thousands, millions…
    pub unit: Option<f64>,
    /// An axis of dates, with its unit when the file says it.
    pub dates: Option<Option<DateUnit>>,
    pub major_unit: Option<DateUnit>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AxesLook {
    /// The axis of the categories, or of the x values.
    pub cat: AxisLook,
    pub val: AxisLook,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    Column,
    Bar,
    Line,
    Area,
    Scatter,
    Bubble,
    Pie,
    Doughnut,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stacking {
    #[default]
    None,
    Stacked,
    Percent,
}

/// The series that are drawn together.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupLook {
    pub kind: GroupKind,
    pub stacking: Stacking,
    /// Its axes, by their place in [`ChartLook::axes`].
    pub axes: usize,
    /// The space between the categories and what the bars of one overlap, in parts of a bar.
    pub gap: f32,
    pub overlap: f32,
    /// The series, by their place in the chart.
    pub series: Vec<usize>,
    /// A color for each point.
    pub vary: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerShape {
    Circle,
    Square,
    Diamond,
    Triangle,
    Cross,
    Plus,
    Star,
    Dash,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkerLook {
    pub shape: MarkerShape,
    pub size: f32,
    pub area: BoxLook,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LabelPlace {
    #[default]
    Auto,
    Center,
    InsideEnd,
    InsideBase,
    OutsideEnd,
    Above,
    Below,
    Left,
    Right,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LabelLook {
    pub value: bool,
    pub category: bool,
    pub series: bool,
    pub percent: bool,
    pub place: LabelPlace,
    pub format: Option<String>,
    pub text: TextLook,
    pub separator: Option<String>,
    /// Text written by hand, with what is taken from the chart in it.
    pub own: Option<Vec<LabelPiece>>,
    /// Shows the text of its point in [`SeriesLook::range`].
    pub range: bool,
    /// How far it was moved by hand.
    pub moved: Option<[f32; 2]>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LabelPiece {
    Text(String),
    Value,
    Category,
    Series,
    Percent,
    Range,
}

/// How far an error bar goes.
#[derive(Clone, Debug, PartialEq)]
pub enum ErrorAmount {
    Fixed(f64),
    /// In parts of the value.
    Share(f64),
    /// Standard deviations, about the mean.
    Deviation(f64),
    StandardError,
    /// One for each point: the formula of its cells, or an array.
    Each(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ErrorLook {
    /// Along the x values, not the y ones.
    pub across: bool,
    pub plus: Option<ErrorAmount>,
    pub minus: Option<ErrorAmount>,
    pub caps: bool,
    pub line: LineLook,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointLook {
    pub at: usize,
    pub area: BoxLook,
    pub marker: Option<Option<MarkerLook>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SeriesLook {
    /// Which of the automatic colours is its own.
    pub index: usize,
    pub area: BoxLook,
    /// `None` is no marker.
    pub marker: Option<MarkerLook>,
    pub points: Vec<PointLook>,
    pub labels: Option<LabelLook>,
    /// Labels of single points; `None` is a label taken out.
    pub point_labels: Vec<(usize, Option<LabelLook>)>,
    pub errors: Vec<ErrorLook>,
    /// Texts of cells that labels show, by point.
    pub range: Vec<(usize, String)>,
}

/// What a line does where a value is missing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Blanks {
    #[default]
    Gap,
    Zero,
    Span,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartLook {
    pub area: BoxLook,
    pub plot: BoxLook,
    pub plot_place: Option<Place>,
    pub title: TitleLook,
    pub legend: LegendLook,
    pub axes: Vec<AxesLook>,
    pub groups: Vec<GroupLook>,
    /// One for each series of the chart.
    pub series: Vec<SeriesLook>,
    pub blanks: Blanks,
    /// The typeface of its text, when it isn't the theme's.
    pub font: Option<String>,
}
