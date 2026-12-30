//! Tables: widths of columns from what the cells want, then heights of rows.

use super::boxes::{BoxId, Cell, Content, Table};
use super::layout::{Layout, Width};
use super::style::Vertical;
use super::values::Length;

/// What a column wants, in pixels of the screen, with the borders of its cells.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Column {
    least: f32,
    most: f32,
    fixed: Option<f32>,
    percent: Option<f32>,
}

impl Layout<'_> {
    fn table_of(&self, id: BoxId) -> &Table {
        match &self.boxes[id].content {
            Content::Table(table) => table,
            _ => unreachable!("only boxes with a table come here"),
        }
    }

    /// Room between cells, sideways and down.
    fn spacing(&self, id: BoxId) -> (f32, f32) {
        let i = &self.boxes[id].style.inherited;
        if i.collapses { (0.0, 0.0) } else { (self.px(i.spacing.0).round(), self.px(i.spacing.1).round()) }
    }

    /// Cells that share their borders have half of each inside of them.
    fn collapse(&mut self, id: BoxId, cells: &[Cell]) {
        if !self.boxes[id].style.inherited.collapses {
            return;
        }
        for cell in cells {
            let b = &mut self.boxes[cell.id];
            b.border = b.border.map(|w| w / 2.0);
        }
        // The outer half of the borders at the edge belongs to the table.
        let half = |me: &Self, side: usize| {
            let own = me.boxes[id].border[side] / 2.0;
            let of_cells = cells.iter().map(|c| me.boxes[c.id].border[side]).fold(0.0, f32::max);
            own.max(of_cells)
        };
        let border = [half(self, 0), half(self, 1), half(self, 2), half(self, 3)];
        let b = &mut self.boxes[id];
        (b.border, b.padding) = (border, [0.0; 4]);
    }

    fn columns(&mut self, id: BoxId) -> Vec<Column> {
        let table = self.table_of(id);
        let cells = table.cells.clone();
        let mut columns = vec![Column::default(); table.columns];
        let named = table.widths.clone();
        for (column, width) in columns.iter_mut().zip(named) {
            match width {
                Length::Px(px) => column.fixed = Some(self.px(px)),
                Length::Percent(p) => column.percent = Some(p),
                _ => {}
            }
        }
        // Cells in one column first, then wider ones, which add to what is there.
        let mut sorted = cells;
        sorted.sort_by_key(|c| c.columns);
        let gap = self.spacing(id).0;
        for cell in sorted {
            let (mut least, mut most) = self.extremes(cell.id);
            let style = self.boxes[cell.id].style.clone();
            if self.boxes[id].style.inherited.collapses {
                // Half of the borders belongs to the cells beside this one.
                let half = (self.boxes[cell.id].border[1] + self.boxes[cell.id].border[3]) / 2.0;
                (least, most) = (least - half, most - half);
            }
            let fixed = matches!(style.own.width, Length::Px(_)).then_some(most.max(least));
            if fixed.is_some() {
                // The content still needs its room when the page names less.
                let content = self.content_least(cell.id);
                least = content.min(least.max(content));
            }
            let percent = if let Length::Percent(p) = style.own.width { Some(p) } else { None };
            if cell.columns == 1 {
                let c = &mut columns[cell.column];
                c.least = c.least.max(least);
                c.most = c.most.max(most).max(least);
                if let Some(width) = fixed {
                    c.fixed = Some(c.fixed.unwrap_or(0.0).max(width).max(c.least));
                }
                if let Some(p) = percent {
                    c.percent = Some(c.percent.unwrap_or(0.0).max(p));
                }
                continue;
            }
            let range = cell.column..cell.column + cell.columns;
            let gaps = gap * (cell.columns - 1) as f32;
            for wants_least in [true, false] {
                let wanted = if wants_least { least } else { most } - gaps;
                let of = |c: &Column| if wants_least { c.least } else { c.most };
                let have: f32 = columns[range.clone()].iter().map(of).sum();
                if wanted <= have {
                    continue;
                }
                let weights: Vec<f32> = columns[range.clone()].iter().map(|c| c.most.max(0.01)).collect();
                let sum: f32 = weights.iter().sum();
                for (c, weight) in columns[range.clone()].iter_mut().zip(weights) {
                    let share = (wanted - have) * weight / sum;
                    if wants_least {
                        c.least += share;
                        c.most = c.most.max(c.least);
                    } else {
                        c.most += share;
                    }
                }
            }
        }
        columns
    }

    /// The least width of what is in a cell, whatever width the page names.
    fn content_least(&mut self, id: BoxId) -> f32 {
        let sides = self.boxes[id].edge(1) + self.boxes[id].edge(3);
        let children = match &self.boxes[id].content {
            Content::Blocks(children) => children.clone(),
            Content::Lines(_) => {
                let least = self.with_paragraph(id, |me, p, style| {
                    me.measure(p, style);
                    p.extremes().0
                });
                return least + sides;
            }
            _ => return sides,
        };
        children.into_iter().map(|c| self.extremes(c).0).fold(0.0, f32::max) + sides
    }

    /// The least and the largest width of a table, without its own edges.
    pub(super) fn table_extremes(&mut self, id: BoxId) -> (f32, f32) {
        let columns = self.columns(id);
        let gaps = self.spacing(id).0 * (columns.len() + 1) as f32;
        let mut least: f32 = columns.iter().map(|c| c.least).sum();
        let mut most: f32 = columns.iter().map(|c| c.fixed.unwrap_or(c.most)).sum();
        // A column with a share of the width makes the whole so wide that its content fits.
        for c in &columns {
            if let Some(p) = c.percent.filter(|p| *p > 0.0) {
                most = most.max(c.most * 100.0 / p);
            }
        }
        if let Some(caption) = self.table_of(id).caption {
            least = least.max(self.extremes(caption).0);
        }
        (least + gaps, most.max(least) + gaps)
    }

    /// Lays out a table in a width. Gives the height without the edges of the table.
    pub(super) fn table(&mut self, id: BoxId, width: f32, height: Option<f32>) -> f32 {
        let columns = self.columns(id);
        let cells = self.table_of(id).cells.clone();
        let sides = |me: &Self| me.boxes[id].edge(1) + me.boxes[id].edge(3);
        let outer = width + sides(self);
        for cell in &cells {
            self.edges(cell.id, width);
        }
        self.collapse(id, &cells);
        let width = outer - sides(self);
        let (gap_x, gap_y) = self.spacing(id);
        let room = width - gap_x * (columns.len() + 1) as f32;
        let is_fixed =
            self.boxes[id].style.own.is_fixed_table && self.boxes[id].style.own.width != Length::Auto;
        let widths = if is_fixed { fixed_widths(&columns, room) } else { share(&columns, room.max(0.0)) };
        let mut starts = Vec::with_capacity(widths.len() + 1);
        let mut x = gap_x;
        for w in &widths {
            starts.push(x);
            x += w + gap_x;
        }
        let span = |cell: &Cell| -> f32 {
            let own = &widths[cell.column..cell.column + cell.columns];
            own.iter().sum::<f32>() + gap_x * (cell.columns - 1) as f32
        };
        let count = self.table_of(id).rows.len();
        let mut heights = vec![0.0f32; count];
        let mut baselines = vec![0.0f32; count];
        for (row, own) in heights.iter_mut().enumerate() {
            if let Length::Px(px) = self.table_of(id).rows[row].style.own.height {
                *own = self.px(px);
            }
        }
        for cell in &cells {
            let border = self.boxes[cell.id].border;
            self.place_cell(cell.id, span(cell), None, border);
        }
        for cell in cells.iter().filter(|c| c.rows == 1) {
            if self.boxes[cell.id].style.own.vertical == Vertical::Baseline {
                let base = self.first_baseline(cell.id).unwrap_or(0.0);
                baselines[cell.row] = baselines[cell.row].max(base);
            }
        }
        for cell in cells.iter().filter(|c| c.rows == 1) {
            let b = &self.boxes[cell.id];
            let is_base = b.style.own.vertical == Vertical::Baseline;
            let down =
                if is_base { baselines[cell.row] - self.first_baseline(cell.id).unwrap_or(0.0) } else { 0.0 };
            heights[cell.row] = heights[cell.row].max(b.height + down.max(0.0));
        }
        for cell in cells.iter().filter(|c| c.rows > 1) {
            let range = cell.row..cell.row + cell.rows;
            let have = heights[range.clone()].iter().sum::<f32>() + gap_y * (cell.rows - 1) as f32;
            let missing = self.boxes[cell.id].height - have;
            if missing > 0.0 {
                let share = missing / cell.rows as f32;
                heights[range].iter_mut().for_each(|h| *h += share);
            }
        }
        let caption = self.table_of(id).caption;
        let caption_height = caption.map_or(0.0, |c| {
            self.place_box(c, Width::Fill(outer), None);
            let b = &self.boxes[c];
            b.height + b.margin[0] + b.margin[2]
        });
        // A table that is higher than its rows gives them the rest.
        let sum = heights.iter().sum::<f32>() + gap_y * (count + 1) as f32;
        if let Some(rest) = height.map(|h| h - sum - caption_height).filter(|r| *r > 0.0 && count > 0) {
            let whole: f32 = heights.iter().sum();
            for h in &mut heights {
                *h += if whole > 0.0 { rest * *h / whole } else { rest / count as f32 };
            }
        }
        let is_below = self.boxes[id].style.inherited.is_caption_below;
        let (left, top) = (self.boxes[id].edge(3), self.boxes[id].edge(0));
        let first = top + if is_below { 0.0 } else { caption_height };
        let mut y = first + gap_y;
        let mut tops = Vec::with_capacity(count);
        for h in &heights {
            tops.push(y);
            y += h + gap_y;
        }
        for cell in &cells {
            let rows = cell.row..cell.row + cell.rows;
            let height = heights[rows].iter().sum::<f32>() + gap_y * (cell.rows - 1) as f32;
            let border = self.boxes[cell.id].border;
            let content = self.boxes[cell.id].height;
            let base = self.first_baseline(cell.id).unwrap_or(0.0);
            let down = match self.boxes[cell.id].style.own.vertical {
                Vertical::Middle => (height - content) / 2.0,
                Vertical::Bottom => height - content,
                Vertical::Baseline if cell.rows == 1 => baselines[cell.row] - base,
                _ => 0.0,
            };
            self.place_cell(cell.id, span(cell), Some(height), border);
            self.move_content(cell.id, down.max(0.0));
            let b = &mut self.boxes[cell.id];
            (b.x, b.y) = (left + starts[cell.column], tops[cell.row]);
        }
        if let Content::Table(table) = &mut self.boxes[id].content {
            for (row, (y, h)) in table.rows.iter_mut().zip(tops.iter().zip(&heights)) {
                (row.y, row.height) = (*y, *h);
            }
        }
        if let Some(caption) = caption {
            let below = y;
            let b = &mut self.boxes[caption];
            (b.x, b.y) = (b.margin[3], if is_below { below } else { 0.0 } + b.margin[0]);
        }
        y - top + if is_below { caption_height } else { 0.0 }
    }

    /// Lays out a cell. Its borders can be other ones than its style says.
    fn place_cell(&mut self, id: BoxId, width: f32, height: Option<f32>, border: [f32; 4]) {
        self.border_of_cell = Some((id, border));
        match height {
            Some(height) => self.stretch_box(id, width, height),
            None => self.place_box(id, Width::Exact(width), None),
        }
        self.border_of_cell = None;
    }

    /// Moves everything inside of a cell down.
    fn move_content(&mut self, id: BoxId, down: f32) {
        if down == 0.0 {
            return;
        }
        match &mut self.boxes[id].content {
            Content::Lines(p) => p.lines.iter_mut().for_each(|l| l.y += down),
            Content::Blocks(children) => {
                for child in children.clone() {
                    self.boxes[child].y += down;
                }
                return;
            }
            _ => return,
        }
        // Boxes in lines have places of their own.
        if let Content::Lines(p) = &self.boxes[id].content {
            for atom in p.runs.iter().filter_map(|r| r.atom).collect::<Vec<_>>() {
                self.boxes[atom].y += down;
            }
        }
    }
}

/// `table-layout: fixed`: the names decide, and the others share the rest.
fn fixed_widths(columns: &[Column], room: f32) -> Vec<f32> {
    let own = |c: &Column| c.fixed.or(c.percent.map(|p| room * p / 100.0));
    let used: f32 = columns.iter().filter_map(own).sum();
    let open = columns.iter().filter(|c| own(c).is_none()).count().max(1);
    let share = (room - used).max(0.0) / open as f32;
    columns.iter().map(|c| own(c).unwrap_or(share)).collect()
}

/// Shares a width among columns: first what each needs, then what it wants, then the rest.
fn share(columns: &[Column], room: f32) -> Vec<f32> {
    let least: f32 = columns.iter().map(|c| c.least).sum();
    if columns.is_empty() || room <= least {
        return columns.iter().map(|c| c.least).collect();
    }
    let percent = |c: &Column| c.percent.map(|p| (room * p / 100.0).max(c.least));
    let wanted = |c: &Column| percent(c).or(c.fixed).unwrap_or(c.most).max(c.least);
    let sum: f32 = columns.iter().map(wanted).sum();
    if sum >= room {
        // Between both, each column gives up the same part of what it could do without.
        let part = (room - least) / (sum - least).max(0.001);
        return columns.iter().map(|c| c.least + (wanted(c) - c.least) * part).collect();
    }
    let rest = room - sum;
    let is_open = |c: &Column| c.percent.is_none() && c.fixed.is_none();
    let grows: fn(&Column) -> bool = if columns.iter().any(is_open) {
        |c| c.percent.is_none() && c.fixed.is_none()
    } else if columns.iter().any(|c| c.percent.is_none()) {
        |c| c.percent.is_none()
    } else {
        |_| true
    };
    let weight: f32 = columns.iter().filter(|c| grows(c)).map(wanted).sum();
    let count = columns.iter().filter(|c| grows(c)).count().max(1);
    let extra = |c: &Column| match (grows(c), weight > 0.0) {
        (false, _) => 0.0,
        (true, true) => rest * wanted(c) / weight,
        (true, false) => rest / count as f32,
    };
    columns.iter().map(|c| wanted(c) + extra(c)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(least: f32, most: f32) -> Column {
        Column { least, most, ..Column::default() }
    }

    #[test]
    fn widths_are_shared() {
        let two = [column(10.0, 30.0), column(20.0, 90.0)];
        assert_eq!(share(&two, 20.0), [10.0, 20.0]);
        assert_eq!(share(&two, 75.0), [20.0, 55.0]);
        assert_eq!(share(&two, 240.0), [60.0, 180.0]);
        let named = [Column { fixed: Some(50.0), ..column(10.0, 30.0) }, column(20.0, 90.0)];
        assert_eq!(share(&named, 200.0), [50.0, 150.0]);
        let part = [Column { percent: Some(25.0), ..column(10.0, 30.0) }, column(20.0, 90.0)];
        assert_eq!(share(&part, 200.0), [50.0, 150.0]);
        assert_eq!(fixed_widths(&named, 200.0), [50.0, 150.0]);
    }
}
