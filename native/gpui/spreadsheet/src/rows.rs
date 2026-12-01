use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashMap},
};

/// Display text, with an optional unformatted numeric key for sorting.
#[derive(Clone, Default, PartialEq)]
pub struct CellValue {
    text: String,
    number: Option<f64>,
}

impl CellValue {
    pub fn numeric(text: String, number: Option<f64>) -> Self {
        Self {
            text,
            number: number.filter(|value| value.is_finite()),
        }
    }
}

impl From<String> for CellValue {
    fn from(text: String) -> Self {
        Self { text, number: None }
    }
}

/// A row key identifies the source record through sorting and filtering.
pub struct Row {
    pub key: String,
    pub cells: Vec<CellValue>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Ascending,
    Descending,
}

#[derive(Default)]
pub(crate) struct Rows {
    source: Vec<Row>,
    visible: Vec<usize>,
    search: Vec<String>,
    terms: Vec<String>,
    populated: Option<(usize, bool)>,
    sort: Option<(usize, Direction)>,
    filters: HashMap<usize, BTreeSet<String>>,
}

impl Rows {
    pub fn replace(&mut self, source: Vec<Row>) {
        self.search = source
            .iter()
            .map(|row| {
                row.cells
                    .iter()
                    .map(|c| c.text.to_lowercase())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        self.source = source;
        self.rebuild();
    }

    pub fn filter(&mut self, query: &str, populated: Option<(usize, bool)>) {
        self.terms = query.split_whitespace().map(str::to_lowercase).collect();
        self.populated = populated;
        self.rebuild();
    }
    pub fn position(&self, key: &str) -> Option<usize> {
        self.visible.iter().position(|i| self.source[*i].key == key)
    }

    pub fn len(&self) -> usize {
        self.visible.len()
    }

    pub fn has_source(&self) -> bool {
        !self.source.is_empty()
    }

    pub fn cell(&self, row: usize, column: usize) -> &str {
        self.visible
            .get(row)
            .map_or("", |&index| text(&self.source[index].cells, column))
    }

    pub fn key(&self, row: usize) -> Option<&str> {
        self.visible
            .get(row)
            .map(|&index| self.source[index].key.as_str())
    }

    pub fn sort(&self) -> Option<(usize, Direction)> {
        self.sort
    }

    pub fn set_sort(&mut self, sort: Option<(usize, Direction)>) {
        self.sort = sort;
        self.rebuild();
    }

    pub fn toggle_sort(&mut self, column: usize) {
        let direction = if self.sort == Some((column, Direction::Ascending)) {
            Direction::Descending
        } else {
            Direction::Ascending
        };
        self.set_sort(Some((column, direction)));
    }

    pub fn filtered(&self, column: usize) -> bool {
        self.filters.contains_key(&column)
    }

    pub fn includes(&self, column: usize, value: &str) -> bool {
        self.filters
            .get(&column)
            .is_none_or(|allowed| allowed.contains(value))
    }

    pub fn choices(&self, column: usize) -> BTreeSet<String> {
        self.source
            .iter()
            .map(|row| text(&row.cells, column).to_owned())
            .collect()
    }

    pub fn toggle_value(&mut self, column: usize, value: &str) {
        let choices = self.choices(column);
        let allowed = self
            .filters
            .entry(column)
            .or_insert_with(|| choices.clone());
        if !allowed.remove(value) {
            allowed.insert(value.to_owned());
        }
        // A source update may have removed a previously checked value.
        if choices.is_subset(allowed) {
            self.filters.remove(&column);
        }
        self.rebuild();
    }

    pub fn set_all(&mut self, column: usize, checked: bool) {
        if checked {
            self.filters.remove(&column);
        } else {
            self.filters.insert(column, BTreeSet::new());
        }
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.visible = self
            .source
            .iter()
            .enumerate()
            .filter(|(i, row)| {
                self.terms.iter().all(|term| self.search[*i].contains(term))
                    && self
                        .populated
                        .is_none_or(|(c, present)| !text(&row.cells, c).is_empty() == present)
                    && self
                        .filters
                        .iter()
                        .all(|(&col, values)| values.contains(text(&row.cells, col)))
            })
            .map(|(index, _)| index)
            .collect();
        let Some((column, direction)) = self.sort else {
            return;
        };
        // Stable sorting preserves source order within ties and for missing values.
        let keys: Vec<_> = self
            .source
            .iter()
            .map(|row| {
                row.cells
                    .get(column)
                    .map(SortKey::new)
                    .unwrap_or(SortKey::Blank)
            })
            .collect();
        self.visible
            .sort_by(|&a, &b| keys[a].compare(&keys[b], direction));
    }
}

fn text(row: &[CellValue], column: usize) -> &str {
    row.get(column).map_or("", |cell| cell.text.as_str())
}

enum SortKey {
    Number(f64),
    Text(String),
    Blank,
}

impl SortKey {
    fn new(cell: &CellValue) -> Self {
        if let Some(value) = cell.number {
            Self::Number(value)
        } else if cell.text.is_empty() {
            Self::Blank
        } else {
            Self::Text(cell.text.to_lowercase())
        }
    }

    fn compare(&self, other: &Self, direction: Direction) -> Ordering {
        let order = match (self, other) {
            (Self::Blank, Self::Blank) => return Ordering::Equal,
            (Self::Blank, _) | (Self::Text(_), Self::Number(_)) => return Ordering::Greater,
            (_, Self::Blank) | (Self::Number(_), Self::Text(_)) => return Ordering::Less,
            (Self::Number(a), Self::Number(b)) => a.total_cmp(b),
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
        };
        match direction {
            Direction::Ascending => order,
            Direction::Descending => order.reverse(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<Row> {
        [
            ("R1", "0603", Some(10.)),
            ("C1", "0402", None),
            ("C2", "0603", Some(2.)),
            ("R2", "0402", Some(10.)),
        ]
        .into_iter()
        .map(|(id, package, price)| Row {
            key: id.to_owned(),
            cells: vec![
                id.to_owned().into(),
                package.to_owned().into(),
                CellValue::numeric(price.map(|p| format!("${p}")).unwrap_or_default(), price),
            ],
        })
        .collect()
    }

    #[test]
    fn header_sort_toggles_and_starts_each_new_column_ascending() {
        let mut rows = Rows::default();
        rows.replace(fixture());
        for (column, first) in [(2, "C2"), (2, "R1"), (2, "C2"), (0, "C1")] {
            rows.toggle_sort(column);
            assert_eq!(rows.key(0), Some(first));
        }
    }

    #[test]
    fn sorts_numeric_columns_with_stable_ties_and_blanks_last() {
        let mut rows = Rows::default();
        rows.replace(fixture());
        rows.set_sort(Some((2, Direction::Ascending)));
        let ids = |r: &Rows| {
            (0..r.len())
                .map(|i| r.cell(i, 0).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&rows), ["C2", "R1", "R2", "C1"]);
        rows.set_sort(Some((2, Direction::Descending)));
        assert_eq!(ids(&rows), ["R1", "R2", "C2", "C1"]);
        rows.set_sort(None);
        assert!(rows.sort().is_none());
        assert_eq!(ids(&rows), ["R1", "C1", "C2", "R2"]);
    }

    #[test]
    fn filters_and_sorts_ten_thousand_rows() {
        let mut rows = Rows::default();
        rows.replace(
            (0..10_000)
                .map(|i| Row {
                    key: format!("R{i}"),
                    cells: vec![
                        CellValue::numeric(i.to_string(), Some(i as f64)),
                        "Resistor".to_string().into(),
                        (if i % 2 == 0 { "DNP" } else { "" }).to_string().into(),
                    ],
                })
                .collect(),
        );
        rows.filter("resISTor", Some((2, true)));
        rows.set_sort(Some((0, Direction::Descending)));
        assert_eq!(rows.len(), 5000);
        assert_eq!(rows.key(0), Some("R9998"));
        rows.filter("resistor 999", Some((2, false)));
        assert_eq!(rows.key(0), Some("R9999"));
    }
    #[test]
    fn combines_filters_and_keeps_them_on_source_updates() {
        let mut rows = Rows::default();
        rows.replace(fixture());
        assert_eq!(rows.choices(2), ["", "$10", "$2"].map(str::to_owned).into());
        rows.toggle_value(1, "0402");
        rows.set_all(2, false);
        assert_eq!(rows.len(), 0);
        assert!(rows.has_source());
        rows.toggle_value(2, "$2");
        assert!(rows.includes(2, "$2"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows.cell(0, 0), "C2");
        assert_eq!(rows.key(0), Some("C2"));
        rows.replace(fixture().into_iter().rev().collect());
        assert_eq!(rows.cell(0, 0), "C2");
        rows.set_all(1, true);
        assert!(!rows.filtered(1));
        rows.set_all(2, true);
        assert_eq!(rows.len(), 4);
    }
}
