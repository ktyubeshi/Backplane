//! A virtualized GPUI table with keyboard navigation, selection, sorting and filtering.

#[cfg(any(feature = "view", test))]
mod clipboard;
#[cfg(any(feature = "view", test))]
mod rows;
#[cfg(any(feature = "view", test))]
mod selection;
#[cfg(feature = "view")]
mod view;

#[cfg(feature = "view")]
pub use clipboard::{PasteCell, PasteError};
#[cfg(feature = "view")]
pub use rows::{CellValue, Row};
#[cfg(feature = "view")]
pub use view::{Column, MenuLabels, Palette, Paste, RowPicked, Spreadsheet};
