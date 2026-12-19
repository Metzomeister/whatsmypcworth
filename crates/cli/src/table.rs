//! Aligned plain-text tables and key/value blocks.

/// Alignment of a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
}

/// A column: header, alignment and an optional maximum width (longer texts end in `…`).
pub struct Column {
    title: &'static str,
    align: Align,
    max: Option<usize>,
}

impl Column {
    /// A left-aligned column of unlimited width.
    pub fn left(title: &'static str) -> Self {
        Column { title, align: Align::Left, max: None }
    }

    /// A right-aligned column (numbers, prices).
    pub fn right(title: &'static str) -> Self {
        Column { title, align: Align::Right, max: None }
    }

    /// Limits the column to `max` terminal cells.
    pub fn max(mut self, max: usize) -> Self {
        self.max = Some(max);
        self
    }
}

/// A table that is rendered with every column as wide as its widest cell.
pub struct Table {
    columns: Vec<Column>,
    rows: Vec<Vec<String>>,
}

impl Table {
    pub fn new(columns: Vec<Column>) -> Self {
        Table { columns, rows: Vec::new() }
    }

    /// Adds a row; missing cells are empty, surplus cells are ignored.
    pub fn row<S: Into<String>>(&mut self, cells: impl IntoIterator<Item = S>) {
        let mut row: Vec<String> = cells.into_iter().map(Into::into).take(self.columns.len()).collect();
        row.resize(self.columns.len(), String::new());
        self.rows.push(row);
    }

    /// The table as text: a header, a rule and the rows, two spaces between columns, no trailing
    /// blanks.
    pub fn render(&self) -> String {
        let cell = |column: &Column, text: &str| match column.max {
            Some(max) => truncate(&one_line(text), max),
            None => one_line(text),
        };
        let rows: Vec<Vec<String>> =
            self.rows.iter().map(|r| r.iter().zip(&self.columns).map(|(t, c)| cell(c, t)).collect()).collect();
        let widths: Vec<usize> = self
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                rows.iter().filter_map(|r| r.get(i)).map(|t| width(t)).chain([width(c.title)]).max().unwrap_or(0)
            })
            .collect();
        let mut out = String::new();
        let titles: Vec<String> = self.columns.iter().map(|c| c.title.to_string()).collect();
        push_line(&mut out, &self.columns, &widths, &titles);
        let rule: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
        push_line(&mut out, &self.columns, &widths, &rule);
        for row in &rows {
            push_line(&mut out, &self.columns, &widths, row);
        }
        out
    }
}

fn push_line(out: &mut String, columns: &[Column], widths: &[usize], cells: &[String]) {
    let mut line = String::new();
    for (i, (column, text)) in columns.iter().zip(cells).enumerate() {
        if i > 0 {
            line.push_str("  ");
        }
        let pad = widths.get(i).copied().unwrap_or(0).saturating_sub(width(text));
        match column.align {
            Align::Left => {
                line.push_str(text);
                line.extend(std::iter::repeat_n(' ', pad));
            }
            Align::Right => {
                line.extend(std::iter::repeat_n(' ', pad));
                line.push_str(text);
            }
        }
    }
    out.push_str(line.trim_end());
    out.push('\n');
}

/// `label  value` lines with the values aligned.
pub fn key_values<K: AsRef<str>>(pairs: &[(K, String)]) -> String {
    let w = pairs.iter().map(|(k, _)| width(k.as_ref())).max().unwrap_or(0);
    let mut out = String::new();
    for (key, value) in pairs {
        let key = key.as_ref();
        let pad = w.saturating_sub(width(key));
        out.push_str(key);
        out.extend(std::iter::repeat_n(' ', pad + 2));
        out.push_str(&one_line(value));
        out.push('\n');
    }
    out
}

/// Replaces line breaks and tabs, which would break the layout.
fn one_line(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Terminal cells a character takes: 2 for East Asian wide characters, 0 for combining marks.
fn char_width(c: char) -> usize {
    let u = c as u32;
    match u {
        0x0300..=0x036F | 0x200B..=0x200F | 0xFE00..=0xFE0F => 0,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// Width of a text in terminal cells.
pub fn width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// Shortens a text to at most `max` cells, ending in `…` when something was cut.
pub fn truncate(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = char_width(c);
        if used + w + 1 > max {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_are_aligned() {
        let mut t = Table::new(vec![Column::left("name"), Column::right("price"), Column::left("note")]);
        t.row(["Ryzen 5 5600X", "129,00 €", "ok"]);
        t.row(["GPU", "1.049,00 €", ""]);
        let text = t.render();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "name                price  note");
        assert_eq!(lines[1], "-------------  ----------  ----");
        assert_eq!(lines[2], "Ryzen 5 5600X    129,00 €  ok");
        assert_eq!(lines[3], "GPU            1.049,00 €");
    }

    #[test]
    fn long_cells_are_cut_and_lines_never_end_in_blanks() {
        let mut t = Table::new(vec![Column::left("a").max(6), Column::left("b")]);
        t.row(["abcdefghij", "x"]);
        t.row(["ab"]);
        let text = t.render();
        assert!(text.contains("abcde…  x"));
        assert!(text.lines().all(|l| l == l.trim_end()));
    }

    #[test]
    fn wide_characters_count_double() {
        assert_eq!(width("AMD"), 3);
        assert_eq!(width("锐龙"), 4);
        assert_eq!(truncate("锐龙锐龙", 5), "锐龙…");
        assert_eq!(truncate("short", 5), "short");
    }

    #[test]
    fn line_breaks_in_cells_do_not_break_rows() {
        let mut t = Table::new(vec![Column::left("a")]);
        t.row(["x\ny"]);
        assert_eq!(t.render().lines().count(), 3);
    }

    #[test]
    fn key_values_align() {
        let text = key_values(&[("Country", "DE".to_string()), ("Currency", "EUR".to_string())]);
        assert_eq!(text, "Country   DE\nCurrency  EUR\n");
    }
}
