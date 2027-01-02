//! The GridCraft document model: workbooks, sheets, a copy-on-write cell store, interned
//! styles, defined names, tables, conditional formats, validation, comments, charts and print
//! settings. Pure data; calculation lives in `gridcraft-calc`.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod b64;
pub mod cell;
mod cellmap;
pub mod chart_look;
pub mod custom_properties;
mod digits;
mod external;
pub mod features;
pub mod macros;
pub mod paper;
pub mod password;
pub mod preserved;
pub mod python;
pub mod query;
pub mod sheet;
pub mod store;
pub mod style;
mod symbols;
pub mod workbook;

pub use cell::{Cell, CellPicture, Formula, RichText, TextRun};
pub use custom_properties::CustomProperties;
pub use digits::{DEFAULT_DIGIT_WIDTH, chars_to_px, digit_slack, digit_width, px_to_chars, standard_col_width};
pub use external::{EXTERNAL_SHEETS, ExternalBook, ExternalBooks, ExternalData};
pub use features::*;
pub use macros::*;
pub use password::PasswordHash;
pub use preserved::{
    DroppedPart, GroupPart, KeptControl, KeptControlKind, KeptObject, KeptSlicer, KeptSlicerItem, KeptSlicerItems, ObjectSource, Preserved,
    PreservedChart, PreservedObject, PreservedPart, PreservedPivot, PreservedRel, PreservedSheet, PreservedSlicerCache, PreservedXml, ReadObject,
    SlicerFace, SlicerLook, SlicerTarget,
};
pub use python::{PyCode, PyOutput};
pub use query::{Query, QuerySource, QueryStep, StepOp};
pub use sheet::{
    DEFAULT_COL_WIDTH, DEFAULT_ROW_HEIGHT, LineIndex, Lines, Sheet, SheetUid, SheetViewMode, SheetViewZooms, Stacked, StackedAt, Visibility,
    points_to_chars,
};
pub use store::CellStore;
pub use style::{
    Alignment, BorderLine, BorderStyle, Borders, Color, Fill, Font, GradientFill, GradientPath, HAlign, Hatch, NumFmt, PatternType, ReadingOrder,
    Style, StyleId, StyleTable, Theme, Underline, VAlign, VertAlign,
};
pub use symbols::symbol_text;
pub use workbook::{
    CalcMode, CalcSettings, CsvEncoding, DefinedName, DefinedNames, DocProps, EQUATION_BUDGET_MESSAGE, IndirectReferenceSyntax,
    MAX_EQUATION_LAYOUT_BYTES, NamesMut, PRINT_AREA_NAME, PhoneticProps, PhoneticRun, PhoneticString, RefHost, ScriptDefault, ShowObjects,
    TextDefaults, Workbook, WorkbookView, WriteReservation, same_name,
};

/// Font used for new workbooks. Only a name: renderers substitute an available open font
/// (e.g. the metric-compatible Carlito) when it isn't installed.
pub const DEFAULT_FONT: &str = "Calibri";
pub const DEFAULT_FONT_SIZE: f32 = 11.0;
