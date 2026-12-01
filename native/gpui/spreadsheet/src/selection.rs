#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cell {
    pub row: usize,
    pub column: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Selection {
    pub anchor: Cell,
    pub end: Cell,
    pub active: Cell,
}

impl Selection {
    pub fn single(cell: Cell) -> Self {
        Self {
            anchor: cell,
            end: cell,
            active: cell,
        }
    }

    pub fn corners(self) -> (Cell, Cell) {
        (
            Cell {
                row: self.anchor.row.min(self.end.row),
                column: self.anchor.column.min(self.end.column),
            },
            Cell {
                row: self.anchor.row.max(self.end.row),
                column: self.anchor.column.max(self.end.column),
            },
        )
    }

    pub fn contains(self, cell: Cell) -> bool {
        let (first, last) = self.corners();
        (first.row..=last.row).contains(&cell.row)
            && (first.column..=last.column).contains(&cell.column)
    }

    pub fn clamp(self, last: Cell) -> Self {
        let clamp = |c: Cell| Cell {
            row: c.row.min(last.row),
            column: c.column.min(last.column),
        };
        Self {
            anchor: clamp(self.anchor),
            end: clamp(self.end),
            active: clamp(self.active),
        }
    }

    pub fn traverse(self, vertical: bool, forward: bool) -> Option<Self> {
        let (first, last) = self.corners();
        if first == last {
            return None;
        }
        let orient = |cell: Cell| {
            if vertical {
                Cell {
                    row: cell.column,
                    column: cell.row,
                }
            } else {
                cell
            }
        };
        let (first, last, mut next) = (orient(first), orient(last), orient(self.active));
        if forward {
            if next.column < last.column {
                next.column += 1;
            } else {
                next.column = first.column;
                next.row = if next.row < last.row {
                    next.row + 1
                } else {
                    first.row
                };
            }
        } else if next.column > first.column {
            next.column -= 1;
        } else {
            next.column = last.column;
            next.row = if next.row > first.row {
                next.row - 1
            } else {
                last.row
            };
        }
        Some(Self {
            active: orient(next),
            ..self
        })
    }

    pub fn tsv<'a>(self, value: impl Fn(Cell) -> &'a str) -> String {
        let (first, last) = self.corners();
        let mut out = String::new();
        for row in first.row..=last.row {
            if row != first.row {
                out.push_str("\r\n");
            }
            for column in first.column..=last.column {
                if column != first.column {
                    out.push('\t');
                }
                let text = value(Cell { row, column });
                if text.contains(['\t', '\r', '\n', '"']) {
                    out.push('"');
                    out.push_str(&text.replace('"', "\"\""));
                    out.push('"');
                } else {
                    out.push_str(text);
                }
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Movement {
    Arrow {
        vertical: bool,
        forward: bool,
        jump: bool,
    },
    RowStart,
    RowEnd,
    First,
    Last,
    Page {
        forward: bool,
        rows: usize,
    },
    Tab {
        forward: bool,
    },
}

impl Movement {
    pub fn target(self, mut cell: Cell, last: Cell, is_filled: impl Fn(Cell) -> bool) -> Cell {
        match self {
            Self::Arrow {
                vertical,
                forward,
                jump,
            } => {
                let (index, limit) = if vertical {
                    (cell.row, last.row)
                } else {
                    (cell.column, last.column)
                };
                let at = |index| {
                    if vertical {
                        Cell { row: index, ..cell }
                    } else {
                        Cell {
                            column: index,
                            ..cell
                        }
                    }
                };
                let next = |n: usize| {
                    if forward {
                        (n + 1).min(limit)
                    } else {
                        n.saturating_sub(1)
                    }
                };
                let mut dest = next(index);
                if jump {
                    let filled = |n| is_filled(at(n));
                    if filled(index) && filled(dest) {
                        while next(dest) != dest && filled(next(dest)) {
                            dest = next(dest);
                        }
                    } else {
                        while next(dest) != dest && !filled(dest) {
                            dest = next(dest);
                        }
                    }
                }
                cell = at(dest);
            }
            Self::RowStart => cell.column = 0,
            Self::RowEnd => cell.column = last.column,
            Self::First => cell = Cell::default(),
            Self::Last => cell = last,
            Self::Page { forward, rows } => {
                cell.row = if forward {
                    cell.row.saturating_add(rows).min(last.row)
                } else {
                    cell.row.saturating_sub(rows)
                };
            }
            Self::Tab { forward: true } if cell.column < last.column => cell.column += 1,
            Self::Tab { forward: true } if cell.row < last.row => {
                cell = Cell {
                    row: cell.row + 1,
                    column: 0,
                };
            }
            Self::Tab { forward: false } if cell.column > 0 => cell.column -= 1,
            Self::Tab { forward: false } if cell.row > 0 => {
                cell = Cell {
                    row: cell.row - 1,
                    column: last.column,
                };
            }
            Self::Tab { .. } => {}
        }
        cell
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_traverses_a_run_then_crosses_a_gap() {
        let filled = |cell: Cell| matches!(cell.column, 0 | 1 | 3);
        let last = Cell { row: 0, column: 4 };
        let jump = Movement::Arrow {
            vertical: false,
            forward: true,
            jump: true,
        };
        let end_of_run = jump.target(Cell::default(), last, filled);
        assert_eq!(end_of_run.column, 1);
        let next_run = jump.target(end_of_run, last, filled);
        assert_eq!(next_run.column, 3);
        assert_eq!(jump.target(next_run, last, filled), last);
    }

    #[test]
    fn tab_wraps_at_row_edges_and_stops_at_table_edges() {
        let last = Cell { row: 1, column: 2 };
        let forward = Movement::Tab { forward: true };
        let back = Movement::Tab { forward: false };
        let row_end = Cell { row: 0, column: 2 };
        let next_row = Cell { row: 1, column: 0 };
        assert_eq!(forward.target(row_end, last, |_| false), next_row);
        assert_eq!(back.target(next_row, last, |_| false), row_end);
        assert_eq!(forward.target(last, last, |_| false), last);
        assert_eq!(
            back.target(Cell::default(), last, |_| false),
            Cell::default()
        );
    }

    #[test]
    fn reversed_selection_copies_in_grid_order_with_quoted_cells() {
        let rows: [&[&str]; 2] = [&["a\tb", "x\"y"], &["c\nd"]];
        let end = Cell { row: 1, column: 1 };
        let selection = Selection {
            anchor: end,
            end: Cell::default(),
            active: end,
        };
        assert!(selection.contains(end));
        assert_eq!(
            selection.tsv(|cell| rows[cell.row].get(cell.column).copied().unwrap_or("")),
            "\"a\tb\"\t\"x\"\"y\"\r\n\"c\nd\"\t"
        );
        assert_eq!(
            selection.clamp(Cell::default()),
            Selection::single(Cell::default())
        );
    }

    #[test]
    fn boundary_and_page_movement_respects_grid_edges() {
        let cell = Cell { row: 3, column: 2 };
        let last = Cell { row: 8, column: 5 };
        assert_eq!(
            Movement::RowStart.target(cell, last, |_| false),
            Cell { row: 3, column: 0 }
        );
        assert_eq!(
            Movement::RowEnd.target(cell, last, |_| false),
            Cell { row: 3, column: 5 }
        );
        assert_eq!(
            Movement::First.target(cell, last, |_| false),
            Cell::default()
        );
        assert_eq!(Movement::Last.target(cell, last, |_| false), last);
        let page = |forward| Movement::Page { forward, rows: 6 };
        assert_eq!(
            page(true).target(cell, last, |_| false),
            Cell { row: 8, column: 2 }
        );
        assert_eq!(
            page(false).target(cell, last, |_| false),
            Cell { row: 0, column: 2 }
        );
    }

    #[test]
    fn tab_and_enter_cycle_within_the_selection() {
        let first = Cell { row: 2, column: 3 };
        let last = Cell { row: 3, column: 4 };
        let selection = Selection {
            anchor: first,
            end: last,
            active: first,
        };
        let tab = selection.traverse(false, true).unwrap();
        assert_eq!(tab.active, Cell { row: 2, column: 4 });
        let enter = selection.traverse(true, true).unwrap();
        assert_eq!(enter.active, Cell { row: 3, column: 3 });
        assert_eq!(enter.traverse(true, false), Some(selection));
        assert_eq!(tab.corners(), (first, last));
    }
}
