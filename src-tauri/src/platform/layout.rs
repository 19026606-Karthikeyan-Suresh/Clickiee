//! Rebuilds the reading structure of OCR'd text from word positions.
//!
//! Windows OCR returns lines in its own order, which scrambles tables: a
//! cell's wrapped lines, the next column and multi-line lists come out
//! interleaved. [`table`] groups words into visual rows, finds the columns
//! from where cells start, merges wrapped lines into their record, and writes
//! the result as a pipe table a model can read row by row. Pure, so tested.

use super::{Frame, Rect};

pub struct GridCell {
    pub area: Rect,
    pub text: String,
}

/// Long horizontal and vertical rules give physical cell boundaries even when
/// the text in adjacent columns has different baselines.
pub fn ruled_grid(frame: &Frame, words: &[Word]) -> Option<Vec<Vec<GridCell>>> {
    fn rules(counts: &[usize], length: usize) -> Vec<i32> {
        let mut result = Vec::new();
        let mut start = None;
        for (i, count) in counts.iter().copied().chain([0]).enumerate() {
            if count * 4 >= length * 3 {
                start.get_or_insert(i);
            } else if let Some(first) = start.take() {
                // A filled band is not a border.
                if i - first <= 8 {
                    result.push(((first + i - 1) / 2) as i32);
                }
            }
        }
        result
    }
    let width = frame.rect.w as usize;
    let height = frame.rect.h as usize;
    let mut horizontal = vec![0; height];
    let mut vertical = vec![0; width];
    for (y, row) in frame.pixels.chunks_exact(width * 4).enumerate() {
        for (x, pixel) in row.chunks_exact(4).enumerate() {
            if pixel[..3].iter().all(|&channel| channel < 120) {
                horizontal[y] += 1;
                vertical[x] += 1;
            }
        }
    }
    let xs = rules(&vertical, height);
    let ys = rules(&horizontal, width);
    if !(3..=20).contains(&xs.len()) || !(2..=128).contains(&ys.len()) {
        return None;
    }
    let mut grid = Vec::new();
    for y in ys.windows(2) {
        let mut cells = Vec::new();
        for x in xs.windows(2) {
            let area = Rect::new(x[0] + 2, y[0] + 2, x[1] - x[0] - 3, y[1] - y[0] - 3);
            if area.w < 5 || area.h < 5 {
                return None;
            }
            cells.push(GridCell {
                area,
                text: String::new(),
            });
        }
        grid.push(cells);
    }
    let mut assigned = vec![vec![Vec::new(); xs.len() - 1]; ys.len() - 1];
    for word in words {
        let (x, y) = word.rect.center();
        let col = xs.partition_point(|&edge| edge <= x).checked_sub(1);
        let row = ys.partition_point(|&edge| edge <= y).checked_sub(1);
        if let (Some(c), Some(r)) = (col, row)
            && let Some(cell) = assigned.get_mut(r).and_then(|cells| cells.get_mut(c))
        {
            cell.push(Word {
                text: word.text,
                rect: word.rect,
            });
        } else if word.text.chars().any(char::is_alphanumeric) {
            // A partial grid would discard part of the capture. Use ordinary layout.
            return None;
        }
    }
    for (row, members) in grid.iter_mut().zip(assigned) {
        for (cell, words) in row.iter_mut().zip(members) {
            let h = median(words.iter().map(|w| w.rect.h).collect()).max(1);
            cell.text = rows(&words, h)
                .into_iter()
                .flat_map(|r| r.cells.into_iter().map(|c| c.text))
                .collect::<Vec<_>>()
                .join(" ");
        }
    }
    Some(grid)
}

/// One recognised word and its bounds (any consistent coordinate space).
#[derive(Clone, Copy)]
pub struct Word<'a> {
    pub text: &'a str,
    pub rect: Rect,
}

struct Cell {
    x: i32,
    text: String,
}

struct Row {
    cells: Vec<Cell>,
}

fn median(mut values: Vec<i32>) -> i32 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    values[values.len() / 2]
}

/// Words grouped into visual rows (top to bottom), each split into cells
/// wherever the gap between words is wider than ordinary word spacing.
fn rows(words: &[Word], height: i32) -> Vec<Row> {
    let mut order: Vec<&Word> = words
        .iter()
        .filter(|word| !word.text.trim().is_empty())
        .collect();
    order.sort_by_key(|word| (word.rect.center().1, word.rect.x));
    let mut lines: Vec<Vec<&Word>> = Vec::new();
    for word in order {
        let center = word.rect.center().1;
        match lines.last_mut() {
            Some(line)
                if (center
                    - line.iter().map(|w| w.rect.center().1).sum::<i32>() / line.len() as i32)
                    .abs()
                    <= height / 2 =>
            {
                line.push(word);
            }
            _ => lines.push(vec![word]),
        }
    }
    lines
        .into_iter()
        .map(|mut line| {
            line.sort_by_key(|word| word.rect.x);
            let mut cells: Vec<Cell> = Vec::new();
            let mut right: Option<i32> = None;
            for word in line {
                let near = right.is_some_and(|right| word.rect.x - right <= height);
                match cells.last_mut() {
                    Some(cell) if near => {
                        cell.text.push(' ');
                        cell.text.push_str(word.text.trim());
                    }
                    _ => cells.push(Cell {
                        x: word.rect.x,
                        text: word.text.trim().to_owned(),
                    }),
                }
                right = Some(right.map_or(word.rect.right(), |r| r.max(word.rect.right())));
            }
            Row { cells }
        })
        .collect()
}

/// Left edges shared by cells in several rows: the table's columns.
fn columns(rows: &[Row], height: i32) -> Vec<i32> {
    let mut starts: Vec<i32> = rows
        .iter()
        .filter(|row| row.cells.len() >= 2)
        .flat_map(|row| row.cells.iter().map(|cell| cell.x))
        .collect();
    starts.sort_unstable();
    let mut clusters: Vec<Vec<i32>> = Vec::new();
    for x in starts {
        match clusters.last_mut() {
            Some(cluster) if x - cluster[cluster.len() - 1] <= height => cluster.push(x),
            _ => clusters.push(vec![x]),
        }
    }
    clusters
        .into_iter()
        .filter(|cluster| cluster.len() >= 2)
        .map(|cluster| cluster[0])
        .collect()
}

fn column_of(columns: &[i32], x: i32, height: i32) -> usize {
    columns
        .iter()
        .rposition(|&start| start <= x + height / 2)
        .unwrap_or(0)
}

/// Joins a cell's wrapped lines: short stacked entries (a list of rooms) with
/// "; ", running text with spaces.
fn join(lines: &[String]) -> String {
    let lines: Vec<&str> = lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect();
    let list = lines.len() >= 3
        && lines
            .iter()
            .all(|line| line.chars().count() <= 16 && !line.ends_with(','));
    lines.join(if list { "; " } else { " " })
}

/// The text as a pipe table, or `None` when the words don't form a table
/// (fewer than 3 columns or 3 records), so callers keep the OCR text.
pub fn table(words: &[Word]) -> Option<String> {
    let height = median(words.iter().map(|word| word.rect.h).collect()).max(1);
    let rows = rows(words, height);
    let columns = columns(&rows, height);
    if columns.len() < 3 {
        return None;
    }
    let first = rows.iter().position(|row| row.cells.len() >= 2)?;
    let mut preamble = Vec::new();
    for row in &rows[..first] {
        preamble.push(
            row.cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<Vec<_>>()
                .join("  "),
        );
    }
    // Each record holds the lines of every column until the first column has
    // text again; rows whose first column is empty continue the record above.
    let mut records: Vec<Vec<Vec<String>>> = Vec::new();
    for row in &rows[first..] {
        let starts = row
            .cells
            .iter()
            .any(|cell| column_of(&columns, cell.x, height) == 0);
        if starts || records.is_empty() {
            records.push(vec![Vec::new(); columns.len()]);
        }
        let record = records.last_mut()?;
        for cell in &row.cells {
            record[column_of(&columns, cell.x, height)].push(cell.text.clone());
        }
    }
    if records.len() < 3 {
        return None;
    }
    let mut out = preamble;
    for record in records {
        let cells: Vec<String> = record
            .iter()
            .map(|lines| join(lines).replace('|', "/"))
            .collect();
        out.push(format!("| {} |", cells.join(" | ")));
    }
    Some(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lays out `cells` as words: each entry is (column x, line index, text);
    /// words in one entry are spaced like ordinary text.
    fn words(cells: &[(i32, i32, &'static str)]) -> Vec<Word<'static>> {
        let mut words = Vec::new();
        for &(x, line, text) in cells {
            let mut left = x;
            for word in text.split(' ') {
                let width = word.chars().count() as i32 * 9;
                words.push(Word {
                    text: word,
                    rect: Rect::new(left, 100 + line * 26, width, 20),
                });
                left += width + 6;
            }
        }
        words
    }

    const NO: i32 = 10;
    const ACTIVITY: i32 = 60;
    const DETAILS: i32 = 290;
    const WHEN: i32 = 560;
    const VENUE: i32 = 740;

    /// The user's workshop schedule: wrapped cells, a blank line inside the
    /// date cell and five stacked venues per row, read in scrambled order.
    fn schedule() -> Vec<Word<'static>> {
        let rows: [(&str, [&str; 3], [&str; 3], &str, &str); 3] = [
            (
                "1",
                ["Dry Run #1", "", ""],
                [
                    "Set up OBS Studio,",
                    "YouTube stream, workshop",
                    "run through Basic GitHub",
                ],
                "02 APR 2027",
                "(18:00 - 22:00)",
            ),
            (
                "2",
                ["Dry Run #2", "", ""],
                ["Workshop run through", "Advance GitHub", ""],
                "6 APR 2027",
                "(18:00 - 22:00)",
            ),
            (
                "3",
                ["Dry Run +", "Facilitator Training", "Session"],
                [
                    "Basic GitHub Workshop",
                    "run through and facilitator",
                    "training",
                ],
                "9 APR 2027",
                "(15:00 - 21:00)",
            ),
        ];
        let mut cells = vec![
            (NO, 0, "No"),
            (ACTIVITY, 0, "Activity"),
            (DETAILS, 0, "Details"),
            (WHEN, 0, "Date/Time"),
            (VENUE, 0, "Venue (one of the"),
            (VENUE, 1, "following)"),
        ];
        for (index, (number, activity, details, date, time)) in rows.into_iter().enumerate() {
            let top = 3 + index as i32 * 6;
            cells.push((NO, top, number));
            for (offset, text) in activity.into_iter().enumerate() {
                if !text.is_empty() {
                    cells.push((ACTIVITY, top + offset as i32, text));
                }
            }
            for (offset, text) in details.into_iter().enumerate() {
                if !text.is_empty() {
                    cells.push((DETAILS, top + offset as i32, text));
                }
            }
            cells.push((WHEN, top, date));
            cells.push((WHEN, top + 2, time));
            for (offset, room) in [
                "LT B.2.17",
                "LT B.3.17",
                "LT B.4.17",
                "LT A.3.08",
                "LT A.4.08",
            ]
            .into_iter()
            .enumerate()
            {
                cells.push((VENUE, top + offset as i32, room));
            }
        }
        let mut words = words(&cells);
        // OCR order is not reading order: reverse it to prove nothing depends on it.
        words.reverse();
        words
    }

    #[test]
    fn rebuilds_a_schedule_table_one_row_per_event() {
        let text = table(&schedule()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert_eq!(
            lines[0],
            "| No | Activity | Details | Date/Time | Venue (one of the following) |"
        );
        assert_eq!(
            lines[1],
            "| 1 | Dry Run #1 | Set up OBS Studio, YouTube stream, workshop run through Basic GitHub | 02 APR 2027 (18:00 - 22:00) | LT B.2.17; LT B.3.17; LT B.4.17; LT A.3.08; LT A.4.08 |"
        );
        assert!(lines[3].starts_with(
            "| 3 | Dry Run + Facilitator Training Session | Basic GitHub Workshop run through and facilitator training | 9 APR 2027 (15:00 - 21:00) |"
        ));
    }

    #[test]
    fn plain_text_is_not_a_table() {
        let words = words(&[
            (10, 0, "Lunch with Sam on Friday at 1pm?"),
            (10, 1, "Bring the slides from last week."),
        ]);
        assert_eq!(table(&words), None);
        assert_eq!(table(&[]), None);
    }
}
