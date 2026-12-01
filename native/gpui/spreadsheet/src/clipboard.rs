/// Parse clipboard text using the same quoting rules as the table's TSV export.
pub(crate) fn parse(text: &str) -> Option<Vec<Vec<String>>> {
    if text.is_empty() {
        return None;
    }
    let mut input = text.chars().peekable();
    let mut rows = Vec::new();
    let mut row = Vec::new();
    loop {
        let mut field = String::new();
        if input.next_if_eq(&'"').is_some() {
            loop {
                match input.next()? {
                    '"' if input.next_if_eq(&'"').is_none() => break,
                    c => field.push(c),
                }
            }
        } else {
            while let Some(c) = input.next_if(|c| !matches!(c, '\t' | '\r' | '\n')) {
                field.push(c);
            }
        }
        row.push(field);
        match input.next() {
            Some('\t') => continue,
            Some(separator @ ('\r' | '\n')) => {
                if separator == '\r' {
                    input.next_if_eq(&'\n');
                }
                // A CRLF separates one row.
                rows.push(std::mem::take(&mut row));
                if input.peek().is_none() {
                    return Some(rows);
                }
            }
            None => {
                rows.push(row);
                return Some(rows);
            }
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_empty_cells_quoted_values_and_crlf() {
        assert_eq!(
            parse("\"x\"\"y\"\t\r\nA\t\"b\tc\"\r\n").unwrap(),
            [["x\"y", ""], ["A", "b\tc"]]
        );
        assert_eq!(parse("R1\t").unwrap(), [["R1", ""]]);
        assert!(parse("\"unclosed").is_none());
    }

    #[test]
    fn rejects_a_rectangle_that_overlaps_a_locked_column() {
        let start = Cell { row: 0, column: 1 };
        let row_key = |row| ["R2", "R1"].get(row).copied();
        let editable = |col| [false, true, false].get(col).copied();
        let input = || parse("10k\r\n12k").ok_or(PasteError::InvalidText).unwrap();
        let cells = plan(start, input(), row_key, editable).unwrap();
        assert_eq!(
            cells
                .iter()
                .map(|cell| cell.row_key.as_str())
                .collect::<Vec<_>>(),
            ["R2", "R1"]
        );
        assert_eq!(
            plan(start, parse("10k\tLIB:R").unwrap(), row_key, editable),
            Err(PasteError::ReadOnly)
        );
        assert_eq!(
            plan(
                start,
                parse("10k\r\n12k\r\n20k").unwrap(),
                row_key,
                editable
            ),
            Err(PasteError::OutOfRange)
        );
    }
}
use crate::selection::Cell;

#[derive(Debug, PartialEq, Eq)]
pub struct PasteCell {
    pub row_key: String,
    pub column: usize,
    pub text: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PasteError {
    InvalidText,
    OutOfRange,
    ReadOnly,
}

pub(crate) fn plan<'a>(
    start: Cell,
    rows: Vec<Vec<String>>,
    row_key: impl Fn(usize) -> Option<&'a str>,
    editable: impl Fn(usize) -> Option<bool>,
) -> Result<Vec<PasteCell>, PasteError> {
    let mut cells = Vec::new();
    for (dy, row) in rows.into_iter().enumerate() {
        let key = row_key(start.row + dy).ok_or(PasteError::OutOfRange)?;
        for (dx, text) in row.into_iter().enumerate() {
            let column = start.column + dx;
            if !editable(column).ok_or(PasteError::OutOfRange)? {
                return Err(PasteError::ReadOnly);
            }
            cells.push(PasteCell {
                row_key: key.to_owned(),
                column,
                text,
            });
        }
    }
    Ok(cells)
}
