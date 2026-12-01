use gpui::{prelude::*, *};

use crate::{
    clipboard::{self, PasteCell, PasteError},
    rows::{Direction, Row, Rows},
    selection::{Cell, Movement, Selection},
};

/// A column's label and width in logical pixels.
pub struct Column {
    pub label: String,
    pub width: Pixels,
    pub editable: bool,
    pub hatched: bool,
}

pub struct MenuLabels {
    pub ascending: String,
    pub descending: String,
    pub original_order: String,
    pub select_all: String,
    pub deselect_all: String,
    pub blank: String,
    pub no_matches: String,
    pub copy: String,
    pub paste: String,
}

pub struct RowPicked {
    pub key: String,
    pub activated: bool,
}
impl EventEmitter<RowPicked> for Spreadsheet {}
pub struct Paste(pub Result<Vec<PasteCell>, PasteError>);

impl EventEmitter<Paste> for Spreadsheet {}

#[derive(Clone, Copy)]
enum Menu {
    Column(usize, Point<Pixels>),
    Cell(Point<Pixels>),
}

struct ResizeColumn(usize);
struct ResizePreview;
impl Render for ResizePreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Palette {
    pub background: Rgba,
    pub header: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub line: Rgba,
    pub selection: Rgba,
    pub active: Rgba,
}

/// Column labels toggle sort order. Shift-click selects the whole column.
/// Clipboard exports use the complete cell values, including text clipped in the view.
/// Paste emits validated destination cells for the owner to persist.
pub struct Spreadsheet {
    lines: Vec<ColumnLines>,
    text_style: Option<(Font, Pixels, Palette)>,
    columns: Vec<Column>,
    rows: Rows,
    labels: MenuLabels,
    menu: Option<Menu>,
    menu_values: std::rc::Rc<Vec<String>>,
    resize: Option<(usize, Pixels, Pixels)>,
    selection: Selection,
    dragging: bool,
    row_mode: bool,
    picked: Option<String>,
    palette: Palette,
    row_height: Pixels,
    header_font_size: Pixels,
    gutter: Pixels,
    focus: FocusHandle,
    horizontal: ScrollHandle,
    vertical: UniformListScrollHandle,
}

#[derive(Default)]
struct ColumnLines {
    width: Pixels,
    text: std::collections::HashMap<String, ShapedLine>,
}

impl Spreadsheet {
    pub fn new(
        columns: Vec<Column>,
        source: Vec<Row>,
        palette: Palette,
        row_height: Pixels,
        header_font_size: Pixels,
        labels: MenuLabels,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut rows = Rows::default();
        rows.replace(source);
        Self {
            lines: Vec::new(),
            text_style: None,
            columns,
            rows,
            labels,
            menu: None,
            menu_values: Default::default(),
            resize: None,
            selection: Selection::default(),
            dragging: false,
            row_mode: false,
            picked: None,
            palette,
            row_height: row_height.max(px(1.)),
            header_font_size,
            gutter: px(48.),
            focus: cx.focus_handle(),
            horizontal: ScrollHandle::new(),
            vertical: UniformListScrollHandle::new(),
        }
    }

    pub fn handles(&self) -> (ScrollHandle, ScrollHandle) {
        (
            self.horizontal.clone(),
            self.vertical.0.borrow().base_handle.clone(),
        )
    }
    pub fn visible_count(&self) -> usize {
        self.rows.len()
    }
    pub fn picked_key(&self) -> Option<&str> {
        self.picked.as_deref()
    }
    pub fn clear_pick(&mut self, cx: &mut Context<Self>) {
        if self.row_mode && self.picked.take().is_some() {
            self.restore_row();
            cx.notify();
        }
    }
    pub fn row_mode(&self) -> bool {
        self.row_mode
    }
    pub fn toggle_mode(&mut self, cx: &mut Context<Self>) {
        self.row_mode = !self.row_mode;
        self.picked = None;
        self.dragging = false;
        self.selection = Selection::single(self.selection.active);
        if self.row_mode {
            self.pick(self.selection.active, cx);
        }
        cx.notify();
    }
    fn pick(&mut self, cell: Cell, cx: &mut Context<Self>) {
        if let Some(key) = self.rows.key(cell.row).map(str::to_owned) {
            let changed = self.picked.as_deref() != Some(&key);
            self.picked = Some(key.clone());
            self.select_row(cell.row, self.last().unwrap(), cx);
            self.selection.active = cell;
            if changed {
                cx.emit(RowPicked {
                    key,
                    activated: false,
                });
            }
        }
    }
    pub fn show_key(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.row_mode && self.picked.as_deref() != Some(key) {
            self.picked = Some(key.to_owned());
            self.restore_row();
            if let Some(index) = self.rows.position(key) {
                self.vertical.scroll_to_item(index, ScrollStrategy::Center);
            }
            cx.notify();
        }
    }
    fn emit_row(&self, row: usize, activated: bool, cx: &mut Context<Self>) {
        if let Some(key) = self.rows.key(row) {
            cx.emit(RowPicked {
                key: key.to_owned(),
                activated,
            });
        }
    }

    fn restore_row(&mut self) {
        if self.row_mode {
            self.selection = Selection::default();
            if let Some(row) = self.picked.as_deref().and_then(|k| self.rows.position(k)) {
                self.selection.anchor.row = row;
                self.selection.active.row = row;
                self.selection.end = Cell {
                    row,
                    column: self.columns.len().saturating_sub(1),
                };
            }
        }
    }
    pub fn filter(
        &mut self,
        query: &str,
        populated: Option<(usize, bool)>,
        cx: &mut Context<Self>,
    ) {
        self.rows.filter(query, populated);
        self.projection_changed(0, cx);
    }
    pub fn focus(&self, window: &mut Window) {
        self.focus.focus(window);
    }

    pub fn set_rows(&mut self, rows: Vec<Row>, cx: &mut Context<Self>) {
        self.rows.replace(rows);
        if let Some(Menu::Column(col, _)) = self.menu {
            self.menu_values = std::rc::Rc::new(self.rows.choices(col).into_iter().collect());
        }
        self.selection = self
            .last()
            .map_or(Selection::default(), |last| self.selection.clamp(last));
        if self.rows.len() == 0 && matches!(self.menu, Some(Menu::Cell(_))) {
            self.menu = None;
        }
        self.restore_row();
        self.dragging = false;
        cx.notify();
    }

    fn projection_changed(&mut self, column: usize, cx: &mut Context<Self>) {
        self.selection = Selection::single(Cell { row: 0, column });
        self.dragging = false;
        self.restore_row();
        self.vertical.scroll_to_item_strict(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// The filtered and sorted table, including its column headings.
    pub fn table_tsv(&self) -> String {
        let Some(column) = self.columns.len().checked_sub(1) else {
            return String::new();
        };
        let end = Cell {
            row: self.rows.len(),
            column,
        };
        Selection {
            end,
            ..Selection::default()
        }
        .tsv(|cell| {
            if cell.row == 0 {
                &self.columns[cell.column].label
            } else {
                self.rows.cell(cell.row - 1, cell.column)
            }
        })
    }

    fn copy(&self, cx: &mut Context<Self>) {
        if self.rows.len() == 0
            || (self.row_mode && self.rows.key(self.selection.active.row) != self.picked.as_deref())
        {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.selection
                .tsv(|cell| self.rows.cell(cell.row, cell.column)),
        ));
    }

    fn paste(&self, cx: &mut Context<Self>) {
        let cells = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .and_then(|text| clipboard::parse(&text))
            .ok_or(PasteError::InvalidText)
            .and_then(|rows| self.paste_cells(rows));
        cx.emit(Paste(cells));
    }

    fn paste_cells(&self, rows: Vec<Vec<String>>) -> Result<Vec<PasteCell>, PasteError> {
        clipboard::plan(
            self.selection.active,
            rows,
            |row| self.rows.key(row),
            |column| self.columns.get(column).map(|spec| spec.editable),
        )
    }

    pub fn set_palette(&mut self, palette: Palette, cx: &mut Context<Self>) {
        if self.palette != palette {
            self.palette = palette;
            cx.notify();
        }
    }

    fn last(&self) -> Option<Cell> {
        Some(Cell {
            row: self.rows.len().checked_sub(1)?,
            column: self.columns.len().checked_sub(1)?,
        })
    }

    fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if self.selection != selection {
            self.selection = selection;
            cx.notify();
        }
    }

    fn select_all(&mut self, last: Cell, cx: &mut Context<Self>) {
        if self.row_mode {
            return;
        }
        self.select(
            Selection {
                anchor: Cell::default(),
                end: last,
                active: self.selection.active,
            },
            cx,
        );
    }

    fn reveal(&self, target: Cell) {
        self.vertical
            .scroll_to_item(target.row, ScrollStrategy::Center);
        let left = self.width_before(target.column);
        let right = left + self.columns[target.column].width;
        let mut offset = self.horizontal.offset();
        let width = self.horizontal.bounds().size.width;
        let x = if target.column == 0 {
            px(0.)
        } else if left + offset.x < px(0.) || right - left > width {
            (-left).min(px(0.))
        } else if right + offset.x > width {
            (width - right).min(px(0.))
        } else {
            offset.x
        };
        if x != offset.x {
            offset.x = x;
            self.horizontal.set_offset(offset);
        }
    }

    fn width_before(&self, column: usize) -> Pixels {
        self.columns[..column]
            .iter()
            .fold(self.gutter, |width, col| width + col.width)
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            if event.keystroke.key == "escape" {
                self.menu = None;
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        let Some(last) = self.last() else { return };
        let modifiers = event.keystroke.modifiers;
        let primary = modifiers.secondary();
        // Physical Control also handles data navigation on macOS.
        let jump = primary || modifiers.control;
        let shift = modifiers.shift;
        if modifiers.alt || modifiers.function || (modifiers.platform && !primary) {
            return;
        }
        let key = event.keystroke.key.as_str();
        let cursor = self.selection.active;
        let arrow = |vertical, forward, jump| Movement::Arrow {
            vertical,
            forward,
            jump,
        };
        let movement = match key {
            "left" => arrow(false, false, jump),
            "right" => arrow(false, true, jump),
            "up" => arrow(true, false, jump),
            "down" => arrow(true, true, jump),
            "home" if jump => Movement::First,
            "end" if jump => Movement::Last,
            "home" => Movement::RowStart,
            "end" => Movement::RowEnd,
            "pageup" | "pagedown" if !jump => {
                let bounds = self.vertical.0.borrow().base_handle.bounds();
                Movement::Page {
                    forward: key == "pagedown",
                    rows: ((bounds.size.height / self.row_height).floor() as usize).max(1),
                }
            }
            "tab" if !jump => Movement::Tab { forward: !shift },
            "enter" if !jump => arrow(true, !shift, false),
            _ => {
                match key {
                    "c" if primary && !shift => self.copy(cx),
                    "v" if primary && !shift && !self.row_mode => self.paste(cx),
                    "a" if primary && !shift => self.select_all(last, cx),
                    "space" if jump && shift => self.select_all(last, cx),
                    "space" if jump && !self.row_mode => {
                        self.select_column(cursor.column, last, cx)
                    }
                    "space" if shift => self.select_row(cursor.row, last, cx),
                    "escape" if !jump && !shift && !self.row_mode => {
                        self.select(Selection::single(cursor), cx)
                    }
                    _ => return,
                }
                cx.stop_propagation();
                return;
            }
        };
        if self.row_mode {
            let target = movement.target(cursor, last, |cell| {
                !self.rows.cell(cell.row, cell.column).is_empty()
            });
            self.pick(target, cx);
            self.reveal(target);
            cx.stop_propagation();
            return;
        }
        let traverse = matches!(key, "tab" | "enter");
        let filled = |cell: Cell| !self.rows.cell(cell.row, cell.column).is_empty();
        let (target, selection) = if let Some(range) = traverse
            .then(|| self.selection.traverse(key == "enter", !shift))
            .flatten()
        {
            (range.active, range)
        } else if shift && !traverse {
            let from = if cursor == self.selection.anchor {
                self.selection.end
            } else {
                cursor
            };
            let target = movement.target(from, last, filled);
            (
                target,
                Selection {
                    anchor: cursor,
                    end: target,
                    active: cursor,
                },
            )
        } else {
            let target = movement.target(cursor, last, filled);
            (target, Selection::single(target))
        };
        let row_changed = self.selection.active.row != selection.active.row;
        self.selection = selection;
        if row_changed {
            self.emit_row(selection.active.row, false, cx);
        }
        self.reveal(target);
        cx.notify();
        cx.stop_propagation();
    }

    fn select_row(&mut self, row: usize, last: Cell, cx: &mut Context<Self>) {
        self.select(
            Selection {
                anchor: Cell { row, column: 0 },
                end: Cell {
                    row,
                    column: last.column,
                },
                active: Cell {
                    row,
                    ..self.selection.active
                },
            },
            cx,
        );
    }

    fn select_column(&mut self, column: usize, last: Cell, cx: &mut Context<Self>) {
        if self.row_mode {
            return;
        }
        self.select(
            Selection {
                anchor: Cell { row: 0, column },
                end: Cell {
                    row: last.row,
                    column,
                },
                active: Cell {
                    column,
                    ..self.selection.active
                },
            },
            cx,
        );
    }

    fn cell_frame(&self, width: Pixels) -> Div {
        div()
            .w(width)
            .h(self.row_height)
            .flex_shrink_0()
            .flex()
            .items_center()
            .px_2()
            .overflow_hidden()
            .whitespace_nowrap()
            .border_r_1()
            .border_b_1()
            .border_color(self.palette.line)
    }

    fn header_cell(&self, width: Pixels) -> Div {
        self.cell_frame(width)
            .bg(self.palette.header)
            .text_color(self.palette.muted)
    }

    fn menu_item(&self, id: impl Into<ElementId>, label: String) -> Stateful<Div> {
        div()
            .id(id)
            .min_h(px(23.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .px_2()
            .gap_2()
            .cursor_pointer()
            .hover(|el| el.bg(self.palette.selection))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            )
    }

    fn menu(&self, menu: Menu, cx: &Context<Self>) -> AnyElement {
        let (at, content) = match menu {
            Menu::Cell(at) => {
                let editable =
                    !self.row_mode && self.columns[self.selection.active.column].editable;
                let content = div()
                    .child(
                        self.menu_item("copy", self.labels.copy.clone())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.copy(cx);
                                this.menu = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        self.menu_item("paste", self.labels.paste.clone())
                            .when(!editable, |el| {
                                el.text_color(self.palette.muted).cursor_default()
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if editable {
                                    this.menu = None;
                                    this.paste(cx);
                                    cx.notify();
                                }
                            })),
                    );
                (at, content)
            }
            Menu::Column(column, at) => {
                let sort = |id, label: String, direction: Option<Direction>| {
                    let order = direction.map(|direction| (column, direction));
                    self.menu_item(id, label)
                        .when(self.rows.sort() == order, |el| {
                            el.text_color(self.palette.active)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.rows.set_sort(order);
                            this.menu = None;
                            this.projection_changed(column, cx);
                        }))
                };
                let set_all = |id, label: String, checked| {
                    self.menu_item(id, label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.rows.set_all(column, checked);
                            this.projection_changed(column, cx);
                        }))
                };
                let values = self.menu_values.clone();
                let height = (values.len() as f32 * 23.).min(185.);
                let choices = uniform_list(
                    ("filter-values", column),
                    values.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|i| {
                                let value = values[i].clone();
                                let name = if value.is_empty() {
                                    &this.labels.blank
                                } else {
                                    &value
                                };
                                let checked = this.rows.includes(column, &value);
                                this.menu_item(
                                    ("filter-value", i),
                                    format!("{}  {name}", if checked { "☑" } else { "☐" }),
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.rows.toggle_value(column, &value);
                                        this.projection_changed(column, cx);
                                    },
                                ))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .h(px(height))
                .w_full();
                let content = div()
                    .child(sort(
                        "ascending",
                        self.labels.ascending.clone(),
                        Some(Direction::Ascending),
                    ))
                    .child(sort(
                        "descending",
                        self.labels.descending.clone(),
                        Some(Direction::Descending),
                    ))
                    .child(sort(
                        "original-order",
                        self.labels.original_order.clone(),
                        None,
                    ))
                    .child(
                        div()
                            .border_t_1()
                            .border_color(self.palette.line)
                            .flex()
                            .child(set_all(
                                "select-filter",
                                self.labels.select_all.clone(),
                                true,
                            ))
                            .child(set_all(
                                "deselect-filter",
                                self.labels.deselect_all.clone(),
                                false,
                            )),
                    )
                    .child(choices);
                (at, content)
            }
        };
        let menu = content
            .w(px(282.))
            .bg(self.palette.header)
            .border_1()
            .border_color(self.palette.line)
            .shadow_lg()
            .occlude();
        div()
            .id("menu-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.menu = None;
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .child(
                deferred(
                    anchored()
                        .position(at)
                        .snap_to_window_with_margin(px(6.))
                        .child(menu),
                )
                .with_priority(2),
            )
            .into_any_element()
    }

    fn column_headers(&self, cx: &Context<Self>) -> Div {
        let mut header = div()
            .flex()
            .flex_shrink_0()
            .text_size(self.header_font_size)
            .child(
                self.header_cell(self.gutter)
                    .id("select-all")
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.focus(window);
                            if let Some(last) = this.last() {
                                this.select_all(last, cx);
                            }
                        }),
                    ),
            );
        for (column, spec) in self.columns.iter().enumerate() {
            let mark = match self.rows.sort() {
                Some((index, Direction::Ascending)) if index == column => "↑",
                Some((index, Direction::Descending)) if index == column => "↓",
                _ => "",
            };
            header = header.child(
                self.header_cell(spec.width)
                    .relative()
                    .pl_2()
                    .pr(px(6.))
                    .child(
                        div()
                            .id(("column", column))
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .child(div().min_w_0().text_ellipsis().child(spec.label.clone()))
                            .when(!mark.is_empty(), |el| {
                                el.child(div().flex_shrink_0().pl(px(3.)).child(mark))
                            })
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                this.focus(window);
                                if !event.modifiers().shift {
                                    this.rows.toggle_sort(column);
                                    this.projection_changed(column, cx);
                                    return;
                                }
                                if let Some(last) = this.last() {
                                    this.select_column(column, last, cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .id(("column-menu", column))
                            .w(px(19.))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .when(self.rows.filtered(column), |el| {
                                el.text_color(self.palette.active)
                            })
                            .hover(|el| el.bg(self.palette.selection))
                            .child("▾")
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                this.focus(window);
                                let at = event.position();
                                let y = this.horizontal.bounds().top() + this.row_height;
                                this.menu_values = std::rc::Rc::new(
                                    this.rows.choices(column).into_iter().collect(),
                                );
                                this.menu = Some(Menu::Column(column, point(at.x, y)));
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id(("resize-column", column))
                            .absolute()
                            .right_0()
                            .top_0()
                            .h_full()
                            .w(px(6.))
                            .cursor_col_resize()
                            .hover(|el| el.bg(self.palette.active))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, _, _| {
                                    this.resize = Some((
                                        column,
                                        event.position.x,
                                        this.columns[column].width,
                                    ));
                                }),
                            )
                            .on_drag(ResizeColumn(column), |_, _, _, cx| {
                                cx.new(|_| ResizePreview)
                            }),
                    ),
            );
        }
        header
    }

    fn column_at(&self, x: Pixels) -> Option<usize> {
        let x = x - self.horizontal.bounds().left() - self.horizontal.offset().x;
        if x < self.gutter {
            return None;
        }
        let mut edge = self.gutter;
        self.columns.iter().position(|col| {
            edge += col.width;
            x < edge
        })
    }

    fn row(&self, row: usize, cx: &Context<Self>) -> Stateful<Div> {
        let table = cx.entity();
        div()
            .id(("row", row))
            .w_full()
            .h(self.row_height)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        table.update(cx, |table, cx| table.paint_row(row, bounds, window, cx));
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.focus(window);
                    let Some(last) = this.last() else { return };
                    let column = this.column_at(event.position.x);
                    let cell = Cell {
                        row,
                        column: column.unwrap_or(0),
                    };
                    if this.row_mode {
                        this.dragging = true;
                        this.pick(cell, cx);
                    } else if column.is_none() {
                        this.select_row(row, last, cx);
                    } else {
                        this.dragging = true;
                        let selection = if event.modifiers.shift {
                            Selection {
                                anchor: this.selection.active,
                                end: cell,
                                active: this.selection.active,
                            }
                        } else {
                            Selection::single(cell)
                        };
                        this.select(selection, cx);
                    }
                    if event.click_count == 2 {
                        this.emit_row(row, true, cx);
                    } else if !this.row_mode {
                        this.emit_row(this.selection.active.row, false, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let Some(column) = this.column_at(event.position.x) else {
                        return;
                    };
                    this.focus(window);
                    let cell = Cell { row, column };
                    if this.row_mode {
                        this.pick(cell, cx);
                    } else if !this.selection.contains(cell) {
                        this.selection = Selection::single(cell);
                    }
                    this.menu = Some(Menu::Cell(event.position));
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if this.dragging && event.dragging() {
                    let column = this.column_at(event.position.x);
                    if this.row_mode {
                        if this.selection.active.row != row {
                            this.pick(
                                Cell {
                                    row,
                                    column: column.unwrap_or(0),
                                },
                                cx,
                            );
                        }
                    } else if let Some(column) = column {
                        this.select(
                            Selection {
                                end: Cell { row, column },
                                ..this.selection
                            },
                            cx,
                        );
                    }
                }
            }))
    }

    fn paint_row(&mut self, row: usize, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let viewport = window.content_mask().bounds;
        let style = window.text_style();
        let font = style.font();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let palette = self.palette;
        if self.text_style.as_ref() != Some(&(font.clone(), font_size, palette)) {
            self.text_style = Some((font.clone(), font_size, palette));
            self.lines.clear();
        }
        if self.lines.len() != self.columns.len() + 1 {
            self.lines
                .resize_with(self.columns.len() + 1, Default::default);
        }
        let padding = window.rem_size() * 0.5;
        let height = bounds.size.height;
        let top = bounds.top();
        let mut left = bounds.left();
        let row_selected = self.row_mode && self.rows.key(row) == self.picked.as_deref();
        let row_number = (row + 1).to_string();
        for index in 0..=self.columns.len() {
            let column = index.checked_sub(1);
            let width = column.map_or(self.gutter, |c| self.columns[c].width);
            let rect = Bounds::new(point(left, top), size(width, height));
            left += width;
            if rect.left() >= viewport.right() {
                break;
            }
            if rect.right() <= viewport.left() {
                continue;
            }
            let text = if let Some(c) = column {
                let cell = Cell { row, column: c };
                if row_selected || (!self.row_mode && self.selection.contains(cell)) {
                    window.paint_quad(fill(rect, palette.selection));
                }
                if self.columns[c].hatched {
                    let ink: Hsla = palette.muted.into();
                    window.paint_quad(fill(rect, pattern_slash(ink.opacity(0.16), 1., 8.)));
                }
                self.rows.cell(row, c)
            } else {
                window.paint_quad(fill(rect, palette.header));
                &row_number
            };
            window.paint_quad(fill(
                Bounds::new(point(rect.right() - px(1.), top), size(px(1.), height)),
                palette.line,
            ));
            if !self.row_mode
                && column == Some(self.selection.active.column)
                && row == self.selection.active.row
            {
                window.paint_quad(outline(rect, palette.active, BorderStyle::default()));
            }
            if text.is_empty() {
                continue;
            }
            let cache = &mut self.lines[index];
            if cache.width != width {
                cache.width = width;
                cache.text.clear();
            }
            if !cache.text.contains_key(text) {
                if cache.text.len() >= 1024 {
                    cache.text.clear();
                }
                let mut run = style.to_run(text.len());
                run.color = if column.is_some() {
                    palette.text
                } else {
                    palette.muted
                }
                .into();
                let mut runs = vec![run];
                let available = (width - padding * 2. - px(1.)).max(px(0.));
                let mut wrapper = cx.text_system().line_wrapper(font.clone(), font_size);
                let label =
                    wrapper.truncate_line(text.to_owned().into(), available, "…", &mut runs);
                let shaped = window
                    .text_system()
                    .shape_line(label, font_size, &runs, None);
                cache.text.insert(text.to_owned(), shaped);
            }
            let line = &cache.text[text];
            let x = if column.is_none() {
                rect.right() - padding - line.width
            } else {
                rect.left() + padding
            };
            window.with_content_mask(Some(ContentMask { bounds: rect }), |window| {
                let _ = line.paint(point(x, top), height, window, cx);
            });
        }
        window.paint_quad(fill(
            Bounds::new(
                point(bounds.left(), bounds.bottom() - px(1.)),
                size(bounds.size.width, px(1.)),
            ),
            palette.line,
        ));
    }
}

impl Render for Spreadsheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.width_before(self.columns.len());
        let mut rows = uniform_list(
            "rows",
            self.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|row| this.row(row, cx)).collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h_0()
        .w_full()
        .track_scroll(self.vertical.clone());
        rows.style().restrict_scroll_to_axis = Some(true);

        let mut grid = div()
            .id("spreadsheet")
            .size_full()
            .bg(self.palette.background)
            .text_color(self.palette.text)
            .overflow_x_scroll()
            .track_scroll(&self.horizontal)
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.dragging = false;
                    this.resize = None;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.dragging = false;
                    this.resize = None;
                }),
            )
            .child(
                div()
                    .w(width)
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.column_headers(cx))
                    .when(self.rows.has_source() && self.rows.len() == 0, |el| {
                        el.child(
                            div()
                                .px_3()
                                .py_2()
                                .text_color(self.palette.muted)
                                .child(self.labels.no_matches.clone()),
                        )
                    })
                    .child(rows),
            );
        grid.style().restrict_scroll_to_axis = Some(true);
        div()
            .id("spreadsheet-view")
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .key_context("Spreadsheet")
            .on_key_down(cx.listener(|this, event, _, cx| this.key_down(event, cx)))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<ResizeColumn>, _, cx| {
                    let column = event.drag(cx).0;
                    if let Some((active, x, start)) = this.resize
                        && active == column
                    {
                        let width = (start + event.event.position.x - x).clamp(px(52.), px(1600.));
                        if this.columns[column].width != width {
                            this.columns[column].width = width;
                            cx.notify();
                        }
                    }
                }),
            )
            .child(grid)
            .children(self.menu.map(|menu| self.menu(menu, cx)))
    }
}
