// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! How the engine writes what a command produced as the text a person reads: a
//! value, a single record, a record table and a listing, with the glyphs,
//! widths and styles each of them is laid out with.
//!
//! [`to_person`] is the one decision that this rendering applies at all; the
//! shell's statement paths write through [`write_value`] and [`write_records`].
//! A listing keeps its own form through the stages that preserve it, and the
//! generic record table takes over for the ones that do not.

use crate::command::Presentation;
use crate::table;
use crate::{Env, Kind};
use chrono::{Local, Utc};
use fshell_core::{Pipeline, PipelineStage, Val};
use nu_ansi_term::{Color as NuColor, Style};
use std::fmt::Write;
use ustr::ustr;

/// A theme colour as the `nu_ansi_term` style that paints text with it.
pub trait ThemeColorNu {
    fn to_nu_color(&self) -> NuColor;
    fn to_style(&self) -> Style;
    fn to_style_bold(&self) -> Style;
    fn to_style_italic(&self) -> Style;
}

impl ThemeColorNu for fshell_core::theme::ThemeColor {
    fn to_nu_color(&self) -> NuColor {
        let (r, g, b) = self.to_rgb();
        NuColor::Rgb(r, g, b)
    }

    fn to_style(&self) -> Style {
        Style::new().fg(self.to_nu_color())
    }

    fn to_style_bold(&self) -> Style {
        Style::new().fg(self.to_nu_color()).bold()
    }

    fn to_style_italic(&self) -> Style {
        Style::new().fg(self.to_nu_color()).italic()
    }
}

/// The forms a listing takes at a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListingLayout {
    /// One entry per cell, filled down each column and then across.
    Grid,
    /// One entry per line, with its details.
    Long,
    /// One entry per line, the name alone.
    OnePerLine,
    /// The entries of a walk, indented by how far below its root each one is.
    Tree,
}

/// The form `pipeline`'s records are shown in, or `None` when the producer
/// declares no presentation or a later stage takes it away.
pub fn listing_layout(pipeline: &Pipeline, env: &Env, records: &[Val]) -> Option<ListingLayout> {
    let (_, listing) = listed_pipeline(pipeline, env)?;
    if listing.tree {
        Some(ListingLayout::Tree)
    } else if listing.long || (!records.is_empty() && records.iter().all(carries_permissions)) {
        Some(ListingLayout::Long)
    } else if listing.one_per_line {
        Some(ListingLayout::OnePerLine)
    } else {
        Some(ListingLayout::Grid)
    }
}

/// Whether a later stage orders a listing by a field other than `name`, so it
/// must be shown long whatever its records carry.
pub fn orders_listing_long(pipeline: &Pipeline, env: &Env) -> bool {
    listed_pipeline(pipeline, env).is_some_and(|(_, listing)| listing.long)
}

/// The layout a listing's words ask for, and whether the stages after the
/// producer order it by a field other than `name`.
struct Listing {
    one_per_line: bool,
    tree: bool,
    long: bool,
}

/// The producer of a listing and the layout its stages ask for.
fn listed_pipeline(pipeline: &Pipeline, env: &Env) -> Option<(usize, Listing)> {
    let mut producer = None;
    for (index, stage) in pipeline.stages.iter().enumerate() {
        match stage {
            PipelineStage::CommandCall { name, args, .. } => {
                producer = Some((index, name, args));
                break;
            }
            // A redirection of standard error alone leaves the listing what it
            // was; one of standard output sends its records to the file.
            PipelineStage::Write {
                redirect_stdout: false,
                ..
            }
            | PipelineStage::Read { .. }
            | PipelineStage::Heredoc { .. }
            | PipelineStage::HereString { .. }
            | PipelineStage::FdRedirect { .. } => {}
            _ => return None,
        }
    }
    let (producer, name, args) = producer?;
    let spec = env.command_spec(name)?;
    // A word only running something can produce leaves the flags unknown;
    // the presentation then takes its own default rather than vanishing.
    let words = crate::shape::literal_words(args, env).unwrap_or_default();
    let words = env.builtin_arguments(name, words);
    let listing = match (spec.contract.presentation)(&words) {
        Presentation::Table => return None,
        Presentation::Listing { one_per_line, tree } => Listing {
            one_per_line,
            tree,
            long: false,
        },
    };
    let mut listing = listing;
    for stage in &pipeline.stages[producer + 1..] {
        match stage {
            PipelineStage::Filter { .. } | PipelineStage::Limit { .. } => {}
            PipelineStage::Sort { column, .. } => listing.long = column != "name",
            PipelineStage::Map { .. }
            | PipelineStage::Mark { .. }
            | PipelineStage::Count
            | PipelineStage::Traverse { .. }
            | PipelineStage::BoundaryOperator { .. }
            | PipelineStage::Write {
                redirect_stdout: true,
                ..
            }
            | PipelineStage::CommandCall { .. } => return None,
            PipelineStage::Write {
                redirect_stdout: false,
                ..
            }
            | PipelineStage::Read { .. }
            | PipelineStage::Heredoc { .. }
            | PipelineStage::HereString { .. }
            | PipelineStage::FdRedirect { .. } => {}
        }
    }
    Some((producer, listing))
}

fn carries_permissions(record: &Val) -> bool {
    matches!(record, Val::Map(map) if map.contains_key(&ustr("permissions")))
}

/// The kinds of the fields a table shows, by field name.
///
/// A field the map does not hold has no known kind and is written as text.
/// `None` stands for a record set whose producer could not be identified: it
/// is written as it was before fields had kinds, where only a field named
/// `size` was a quantity of bytes.
pub type FieldKinds = fxhash::FxHashMap<ustr::Ustr, Kind>;

/// How a table is drawn: the columns and rows available, the glyphs it uses,
/// and whether its content is painted.
#[derive(Clone, Copy)]
pub struct TableStyle {
    pub width: usize,
    pub height: usize,
    pub unicode: bool,
    pub color: bool,
}

impl TableStyle {
    /// The style of the shell's own standard output.
    pub fn stdout(settings: &fshell_render::RenderSettings) -> Self {
        let (width, height) = stdout_size();
        Self {
            width,
            height,
            unicode: !settings.ascii,
            color: fshell_render::color_enabled(settings.color, crate::is_stdout_a_tty()),
        }
    }
}

/// The columns and rows of the terminal the shell's own output goes to,
/// whatever the session log sits in front of it.
pub fn stdout_size() -> (usize, usize) {
    fshell_tty::terminal_size(crate::orig_stdout_fd().unwrap_or(libc::STDOUT_FILENO))
        .map_or((80, 24), |(width, height)| {
            (width as usize, height as usize)
        })
}

/// The columns between two cells of the unboxed shapes.
const COLUMN_GAP: &str = "  ";

/// The separator between the fields of one record in the stacked shape.
const STACK_GAP: &str = " · ";

/// The glyphs of the surface a table is drawn on.
#[derive(Clone, Copy)]
struct Glyphs {
    top_left: char,
    top_right: char,
    bottom_left: char,
    bottom_right: char,
    horizontal: char,
    vertical: char,
    top_junction: char,
    bottom_junction: char,
    left_junction: char,
    cross: char,
    right_junction: char,
}

impl Glyphs {
    const UNICODE: Self = Self {
        top_left: '╭',
        top_right: '╮',
        bottom_left: '╰',
        bottom_right: '╯',
        horizontal: '─',
        vertical: '│',
        top_junction: '┬',
        bottom_junction: '┴',
        left_junction: '├',
        cross: '┼',
        right_junction: '┤',
    };

    const ASCII: Self = Self {
        top_left: '+',
        top_right: '+',
        bottom_left: '+',
        bottom_right: '+',
        horizontal: '-',
        vertical: '|',
        top_junction: '+',
        bottom_junction: '+',
        left_junction: '+',
        cross: '+',
        right_junction: '+',
    };

    fn new(unicode: bool) -> Self {
        if unicode { Self::UNICODE } else { Self::ASCII }
    }

    /// A rule across every column, drawn as one line: a cell is one space of
    /// padding, its width, and another space, so the rule is two glyphs wider
    /// than the column. `edges` are the glyphs at its ends and between columns.
    fn push_band(
        &self,
        out: &mut String,
        widths: &[usize],
        edges: (char, char, char),
        style: TableStyle,
        muted: nu_ansi_term::Style,
    ) {
        let (left, junction, right) = edges;
        let mut line = String::new();
        line.push(left);
        for (index, width) in widths.iter().enumerate() {
            if index > 0 {
                line.push(junction);
            }
            for _ in 0..width + 2 {
                line.push(self.horizontal);
            }
        }
        line.push(right);
        out.push_str(&paint(&line, Some(muted), style.color));
        out.push('\n');
    }
}

#[derive(Clone, Copy)]
enum Align {
    Left,
    Right,
    Center,
}

/// A laid-out column: its header, the width its content is cut or padded to,
/// and how that content sits in the width.
struct Column {
    header: String,
    width: usize,
    align: Align,
}

/// One run of a cell's text, painted in one style.
#[derive(Clone)]
struct CellPart {
    text: String,
    style: Option<nu_ansi_term::Style>,
}

/// One field of one record as a single line: the runs of text it is made of.
///
/// A cell is usually one run; a quantity of bytes is two, its digits and the
/// unit that follows them.
struct Cell {
    parts: Vec<CellPart>,
}

impl Cell {
    /// A cell of one run of `text`.
    fn plain(text: &str, style: Option<nu_ansi_term::Style>) -> Self {
        Self {
            parts: vec![CellPart {
                text: table::cell_text(text),
                style,
            }],
        }
    }

    /// A cell of several runs, each already one line.
    fn runs(parts: &[(String, Option<nu_ansi_term::Style>)]) -> Self {
        Self {
            parts: parts
                .iter()
                .map(|(text, style)| CellPart {
                    text: text.clone(),
                    style: *style,
                })
                .collect(),
        }
    }

    fn empty() -> Self {
        Self { parts: Vec::new() }
    }

    /// The cell's text, without any style.
    fn text(&self) -> String {
        self.parts.iter().map(|part| part.text.as_str()).collect()
    }

    fn is_empty(&self) -> bool {
        self.parts.iter().all(|part| part.text.is_empty())
    }

    fn width(&self) -> usize {
        table::width(&self.text())
    }

    /// The style the character at `position` of the cell's text is painted in.
    fn style_at(&self, position: usize) -> Option<nu_ansi_term::Style> {
        let mut end = 0;
        for part in &self.parts {
            end += part.text.chars().count();
            if position < end {
                return part.style;
            }
        }
        self.parts.last().and_then(|part| part.style)
    }

    /// `visible`, which is this cell's text cut short or as it is, painted run
    /// by run, so a cell can carry more than one style without any of them
    /// changing its width.
    fn paint_visible(&self, visible: &str, color: bool) -> String {
        let mut out = String::new();
        let mut run = String::new();
        let mut run_style = None;
        for (position, character) in visible.chars().enumerate() {
            let style = self.style_at(position);
            if !run.is_empty() && style != run_style {
                out.push_str(&paint(&run, run_style, color));
                run.clear();
            }
            run_style = style;
            run.push(character);
        }
        out.push_str(&paint(&run, run_style, color));
        out
    }
}

/// Which layout the available columns allow.
#[derive(Clone, Copy)]
enum Shape {
    Box,
    Rule,
    Stack,
}

/// Records as a table: a box while the columns fit, then the same columns
/// without a box, then one record to a line of field values.
///
/// Every record must be a map: a caller holding anything else displays the
/// values one by one. Records with no fields have nothing to lay out, so they
/// show only their caption.
pub fn render_table_records(
    records: &[Val],
    kinds: Option<&FieldKinds>,
    theme: &fshell_core::theme::Theme,
    style: TableStyle,
) -> String {
    if records.is_empty() {
        return "no records\n".to_string();
    }

    let mut keys: Vec<ustr::Ustr> = Vec::new();
    let mut seen = fxhash::FxHashSet::default();
    for record in records {
        if let Val::Map(map) = record {
            for key in map.keys() {
                if seen.insert(*key) {
                    keys.push(*key);
                }
            }
        }
    }
    if keys.is_empty() {
        let mut out = String::new();
        if let Some(caption) = table_caption(records) {
            push_caption(&mut out, &caption, "  ", 2, style, theme);
        }
        return out;
    }

    let mut columns: Vec<Column> = keys
        .iter()
        .map(|key| {
            let header = table::cell_text(key.as_str());
            Column {
                width: table::width(&header),
                header,
                align: Align::Left,
            }
        })
        .collect();
    // A column is numeric or boolean only when every cell it fills, nulls
    // aside, is a number or a boolean; anything else makes it text.
    let mut numeric = vec![true; keys.len()];
    let mut boolean = vec![true; keys.len()];
    let now = Utc::now();
    let mut rows: Vec<Vec<Cell>> = Vec::with_capacity(records.len());
    for record in records {
        let Val::Map(map) = record else { continue };
        let mut row = Vec::with_capacity(keys.len());
        for (index, key) in keys.iter().enumerate() {
            let value = map.get(key);
            match value {
                Some(Val::Int(_) | Val::Float(_)) => boolean[index] = false,
                Some(Val::Bool(_)) => numeric[index] = false,
                Some(Val::Null) | None => {}
                Some(_) => {
                    numeric[index] = false;
                    boolean[index] = false;
                }
            }
            let cell = record_cell(
                key.as_str(),
                value,
                kinds.and_then(|kinds| kinds.get(key).copied()),
                theme,
                style.unicode,
                &now,
            );
            columns[index].width = columns[index].width.max(cell.width());
            row.push(cell);
        }
        rows.push(row);
    }
    for (index, column) in columns.iter_mut().enumerate() {
        column.align = if numeric[index] {
            Align::Right
        } else if boolean[index] {
            Align::Center
        } else {
            Align::Left
        };
    }

    let count = columns.len();
    let header_widths: Vec<usize> = columns
        .iter()
        .map(|column| table::width(&column.header))
        .collect();
    let natural: Vec<usize> = columns.iter().map(|column| column.width).collect();

    // Each column carries two padding spaces and each of the `count + 1`
    // vertical glyphs one column of its own.
    let budget = style.width.saturating_sub(3 * count + 1);
    let boxed = table::fit_columns(&natural, &header_widths, budget, 0);
    let (shape, widths) =
        if boxed.len() == count && total_width(&boxed, 0) + 3 * count < style.width {
            (Shape::Box, boxed)
        } else {
            let gap = COLUMN_GAP.len();
            let ruled = table::fit_columns(&natural, &header_widths, style.width, gap);
            if ruled.len() == count && total_width(&ruled, gap) <= style.width {
                (Shape::Rule, ruled)
            } else {
                (Shape::Stack, Vec::new())
            }
        };

    let mut out = match shape {
        Shape::Box => render_box(&rows, &columns, &widths, style, theme),
        Shape::Rule => render_rule(&rows, &columns, &widths, style, theme),
        Shape::Stack => render_stack(&rows, style),
    };
    if let Some(caption) = table_caption(records) {
        let (prefix, indent) = match shape {
            Shape::Box => ("  ", 2),
            Shape::Rule | Shape::Stack => ("\n", 0),
        };
        push_caption(&mut out, &caption, prefix, indent, style, theme);
    }
    out
}

/// A single record as a grid of its fields: one row per field, in the order
/// the record holds them, the keys right-aligned and bold and the values
/// written the way their kind asks. There is no header band because the keys
/// are the labels.
///
/// It is laid out like a table and gives way in the same order: a box while
/// the two columns fit, then the columns without a box, then one field to a
/// line. A record with no fields has nothing to lay out.
fn render_single_record(
    map: &fshell_core::FxIndexMap<ustr::Ustr, Val>,
    kinds: Option<&FieldKinds>,
    theme: &fshell_core::theme::Theme,
    style: TableStyle,
) -> String {
    if map.is_empty() {
        return String::new();
    }
    let key_style = theme.syntax.builtin.to_style_bold();
    let keys: Vec<Cell> = map
        .keys()
        .map(|key| Cell::plain(key.as_str(), Some(key_style)))
        .collect();
    let now = Utc::now();
    let values: Vec<Cell> = map
        .iter()
        .map(|(key, value)| {
            record_cell(
                key.as_str(),
                Some(value),
                kinds.and_then(|kinds| kinds.get(key).copied()),
                theme,
                style.unicode,
                &now,
            )
        })
        .collect();

    let natural = [
        keys.iter().map(Cell::width).max().unwrap_or(0),
        values.iter().map(Cell::width).max().unwrap_or(0),
    ];
    // No header band means no header for a column to keep the width of; the
    // share it gives way to is the one a table without a header would have.
    let floors = [0, 0];
    let budget = style.width.saturating_sub(3 * natural.len() + 1);
    let boxed = table::fit_columns(&natural, &floors, budget, 0);
    let (shape, widths) = if boxed.len() == natural.len()
        && total_width(&boxed, 0) + 3 * natural.len() < style.width
    {
        (Shape::Box, boxed)
    } else {
        let gap = COLUMN_GAP.len();
        let ruled = table::fit_columns(&natural, &floors, style.width, gap);
        if ruled.len() == natural.len() && total_width(&ruled, gap) <= style.width {
            (Shape::Rule, ruled)
        } else {
            (Shape::Stack, Vec::new())
        }
    };

    match shape {
        Shape::Box => render_record_box(&keys, &values, &widths, style, theme),
        Shape::Rule => {
            let mut out = String::new();
            for (key, value) in keys.iter().zip(&values) {
                let mut line = pad_cell(key, widths[0], Align::Right, true, style.color);
                line.push_str(COLUMN_GAP);
                line.push_str(&pad_cell(value, widths[1], Align::Left, false, style.color));
                out.push_str(line.trim_end());
                out.push('\n');
            }
            out
        }
        Shape::Stack => {
            let mut out = String::new();
            for (key, value) in keys.iter().zip(&values) {
                let mut parts = key.parts.clone();
                parts.push(CellPart {
                    text: ": ".to_string(),
                    style: None,
                });
                parts.extend(value.parts.iter().cloned());
                let line = Cell { parts };
                let text = table::truncate(&line.text(), style.width.saturating_sub(2));
                out.push_str("  ");
                out.push_str(&line.paint_visible(&text, style.color));
                out.push('\n');
            }
            out
        }
    }
}

/// A single record in a box: one row per field, the keys right-aligned and
/// the values left-aligned, with no header band.
fn render_record_box(
    keys: &[Cell],
    values: &[Cell],
    widths: &[usize],
    style: TableStyle,
    theme: &fshell_core::theme::Theme,
) -> String {
    let glyphs = Glyphs::new(style.unicode);
    let muted = theme.status.muted.to_style();
    let mut out = String::new();

    glyphs.push_band(
        &mut out,
        widths,
        (glyphs.top_left, glyphs.top_junction, glyphs.top_right),
        style,
        muted,
    );
    let vertical = paint(&glyphs.vertical.to_string(), Some(muted), style.color);
    for (key, value) in keys.iter().zip(values) {
        out.push_str(&vertical);
        out.push(' ');
        out.push_str(&pad_cell(key, widths[0], Align::Right, true, style.color));
        out.push(' ');
        out.push_str(&vertical);
        out.push(' ');
        out.push_str(&pad_cell(value, widths[1], Align::Left, true, style.color));
        out.push(' ');
        out.push_str(&vertical);
        out.push('\n');
    }
    glyphs.push_band(
        &mut out,
        widths,
        (
            glyphs.bottom_left,
            glyphs.bottom_junction,
            glyphs.bottom_right,
        ),
        style,
        muted,
    );
    out
}

/// The caption line under a table: `prefix` opens it and `indent` is how many
/// columns of the line it takes before the caption starts, so that the caption
/// fits the width the table was given.
fn push_caption(
    out: &mut String,
    caption: &str,
    prefix: &str,
    indent: usize,
    style: TableStyle,
    theme: &fshell_core::theme::Theme,
) {
    let text = table::truncate(caption, style.width.saturating_sub(indent));
    out.push_str(prefix);
    out.push_str(&paint(
        &text,
        Some(theme.status.muted.to_style()),
        style.color,
    ));
    out.push('\n');
}

fn total_width(widths: &[usize], gap: usize) -> usize {
    widths.iter().sum::<usize>() + gap * widths.len().saturating_sub(1)
}

fn render_box(
    rows: &[Vec<Cell>],
    columns: &[Column],
    widths: &[usize],
    style: TableStyle,
    theme: &fshell_core::theme::Theme,
) -> String {
    let glyphs = Glyphs::new(style.unicode);
    let muted = theme.status.muted.to_style();
    let header = theme.status.muted.to_style_bold();
    let mut out = String::new();

    let header_cells: Vec<Cell> = columns
        .iter()
        .map(|column| Cell::plain(&column.header, Some(header)))
        .collect();

    glyphs.push_band(
        &mut out,
        widths,
        (glyphs.top_left, glyphs.top_junction, glyphs.top_right),
        style,
        muted,
    );
    push_box_header(
        &mut out,
        &glyphs,
        &header_cells,
        columns,
        widths,
        style,
        muted,
    );

    let per_section = section_rows(style.height, 3);
    for (index, row) in rows.iter().enumerate() {
        if index > 0 && index % per_section == 0 {
            glyphs.push_band(
                &mut out,
                widths,
                (glyphs.left_junction, glyphs.cross, glyphs.right_junction),
                style,
                muted,
            );
            push_box_header(
                &mut out,
                &glyphs,
                &header_cells,
                columns,
                widths,
                style,
                muted,
            );
        }
        push_box_row(&mut out, &glyphs, row, columns, widths, style, muted);
    }

    glyphs.push_band(
        &mut out,
        widths,
        (
            glyphs.bottom_left,
            glyphs.bottom_junction,
            glyphs.bottom_right,
        ),
        style,
        muted,
    );
    out
}

/// The records a screenful of a table holds, once the lines its header takes
/// are set aside. A screen too short for even one record still shows one.
fn section_rows(height: usize, header_lines: usize) -> usize {
    height.saturating_sub(header_lines).max(1)
}

/// The header row of a boxed table and the rule under it, drawn again at every
/// screenful of records.
fn push_box_header(
    out: &mut String,
    glyphs: &Glyphs,
    header_cells: &[Cell],
    columns: &[Column],
    widths: &[usize],
    style: TableStyle,
    muted: nu_ansi_term::Style,
) {
    push_box_row(out, glyphs, header_cells, columns, widths, style, muted);
    glyphs.push_band(
        out,
        widths,
        (glyphs.left_junction, glyphs.cross, glyphs.right_junction),
        style,
        muted,
    );
}

fn push_box_row(
    out: &mut String,
    glyphs: &Glyphs,
    row: &[Cell],
    columns: &[Column],
    widths: &[usize],
    style: TableStyle,
    muted: nu_ansi_term::Style,
) {
    let vertical = paint(&glyphs.vertical.to_string(), Some(muted), style.color);
    out.push_str(&vertical);
    for ((cell, column), width) in row.iter().zip(columns).zip(widths) {
        out.push(' ');
        out.push_str(&pad_cell(cell, *width, column.align, true, style.color));
        out.push(' ');
        out.push_str(&vertical);
    }
    out.push('\n');
}

fn render_rule(
    rows: &[Vec<Cell>],
    columns: &[Column],
    widths: &[usize],
    style: TableStyle,
    theme: &fshell_core::theme::Theme,
) -> String {
    let glyphs = Glyphs::new(style.unicode);
    let muted = theme.status.muted.to_style();
    let header = theme.status.muted.to_style_bold();
    let mut out = String::new();

    let header_cells: Vec<Cell> = columns
        .iter()
        .map(|column| Cell::plain(&column.header, Some(header)))
        .collect();
    push_rule_header(
        &mut out,
        &glyphs,
        &header_cells,
        columns,
        widths,
        style,
        muted,
    );

    let per_section = section_rows(style.height, 2);
    for (index, row) in rows.iter().enumerate() {
        if index > 0 && index % per_section == 0 {
            push_rule_header(
                &mut out,
                &glyphs,
                &header_cells,
                columns,
                widths,
                style,
                muted,
            );
        }
        push_rule_row(&mut out, row, columns, widths, style);
    }
    out
}

/// The header row of an unboxed table and the rule under it, drawn again at
/// every screenful of records.
fn push_rule_header(
    out: &mut String,
    glyphs: &Glyphs,
    header_cells: &[Cell],
    columns: &[Column],
    widths: &[usize],
    style: TableStyle,
    muted: nu_ansi_term::Style,
) {
    push_rule_row(out, header_cells, columns, widths, style);
    let mut rule = String::new();
    for (index, width) in widths.iter().enumerate() {
        if index > 0 {
            rule.push_str(COLUMN_GAP);
        }
        for _ in 0..*width {
            rule.push(glyphs.horizontal);
        }
    }
    out.push_str(&paint(&rule, Some(muted), style.color));
    out.push('\n');
}

fn push_rule_row(
    out: &mut String,
    row: &[Cell],
    columns: &[Column],
    widths: &[usize],
    style: TableStyle,
) {
    // Right padding is painted with its cell, so the last filled cell of the
    // row is the one that carries none: the line then ends at its text whether
    // or not colour was painted.
    let filled = row.iter().rposition(|cell| !cell.is_empty());
    let mut line = String::new();
    for (index, ((cell, column), width)) in row.iter().zip(columns).zip(widths).enumerate() {
        if index > 0 {
            line.push_str(COLUMN_GAP);
        }
        line.push_str(&pad_cell(
            cell,
            *width,
            column.align,
            filled.is_some_and(|last| index < last),
            style.color,
        ));
    }
    out.push_str(line.trim_end());
    out.push('\n');
}

fn render_stack(rows: &[Vec<Cell>], style: TableStyle) -> String {
    // The two columns of indent and the `n - 1` separators are part of the
    // line's width budget, which its populated fields share between them. A
    // field takes at least one column, so a record whose fields cannot all fit
    // leaves those beyond the last one to the ellipsis marker.
    let budget = style.width.saturating_sub(2);
    let gap = table::width(STACK_GAP);
    let fitting = (budget + gap) / (gap + 1);
    let mut out = String::new();
    for row in rows {
        let fields: Vec<&Cell> = row.iter().filter(|cell| !cell.is_empty()).collect();
        // A record whose fields are all empty still occupies its own line.
        if !fields.is_empty() {
            let shown = fields.len().min(fitting.max(1));
            let marker = shown < fields.len();
            let listed = &fields[..shown - usize::from(marker)];
            let slots = listed.len() + usize::from(marker);
            let separators = gap * slots.saturating_sub(1);
            let allowance = (budget.saturating_sub(separators) / slots).max(1);
            let mut values: Vec<String> = listed
                .iter()
                .map(|cell| {
                    let text = table::truncate(&cell.text(), allowance);
                    cell.paint_visible(&text, style.color)
                })
                .collect();
            if marker {
                values.push(table::ELLIPSIS.to_string());
            }
            out.push_str("  ");
            out.push_str(&values.join(STACK_GAP));
        }
        out.push('\n');
    }
    out
}

/// A record field in a cell: how its value is written, which `kind` decides
/// when the field has one, and the runs it is painted in.
fn record_cell(
    key: &str,
    value: Option<&Val>,
    kind: Option<Kind>,
    theme: &fshell_core::theme::Theme,
    unicode: bool,
    now: &chrono::DateTime<Utc>,
) -> Cell {
    match value {
        None | Some(Val::Null) => Cell::empty(),
        Some(Val::Bool(flag)) => {
            let glyph = match (flag, unicode) {
                (true, true) => "✓",
                (false, true) => "·",
                (true, false) => "x",
                (false, false) => ".",
            };
            let style = if *flag {
                theme.status.ok.to_style()
            } else {
                theme.status.muted.to_style()
            };
            Cell::plain(glyph, Some(style))
        }
        Some(value @ (Val::Int(_) | Val::Float(_))) => {
            let number = theme.syntax.number.to_style();
            match kind {
                Some(Kind::Bytes) => size_cell(value, 1, theme),
                Some(Kind::Kibibytes) => size_cell(value, 1024, theme),
                Some(Kind::Count) => Cell::plain(&format_count(value), Some(number)),
                Some(Kind::Percent) => {
                    let (text, style) = format_percent(value, theme);
                    Cell::plain(&text, Some(style))
                }
                Some(Kind::CapacityPercent) => {
                    let (text, style) = format_capacity_percent(value, theme);
                    Cell::plain(&text, Some(style))
                }
                Some(Kind::Text | Kind::Path | Kind::DateTime | Kind::Bool) => {
                    Cell::plain(&plain_number(value), Some(number))
                }
                // A record set whose producer is unknown: a field named
                // `size` is the one value that has always been a quantity of
                // bytes.
                None if key == "size" => Cell::plain(&format_size_field(value), Some(number)),
                None => Cell::plain(&plain_number(value), Some(number)),
            }
        }
        Some(Val::DateTime(dt)) => Cell::plain(
            &format_datetime_relative(dt, now),
            Some(theme.status.muted.to_style()),
        ),
        Some(other) => Cell::plain(&compact_text(other), Some(compact_style(other, theme))),
    }
}

/// `text` painted in `style`, when the table is coloured and there is text to
/// paint.
fn paint(text: &str, style: Option<nu_ansi_term::Style>, color: bool) -> String {
    match style {
        Some(style) if color && !text.is_empty() => style.paint(text).to_string(),
        _ => text.to_string(),
    }
}

/// `cell` cut or padded to its column's width, then painted, so that colour
/// never changes the width of the column.
fn pad_cell(cell: &Cell, width: usize, align: Align, pad_right: bool, color: bool) -> String {
    let visible = table::truncate(&cell.text(), width);
    let gap = width.saturating_sub(table::width(&visible));
    let (left, right) = match align {
        Align::Left => (0, gap),
        Align::Right => (gap, 0),
        Align::Center => (gap / 2, gap - gap / 2),
    };
    let mut padded = " ".repeat(left);
    padded.push_str(&cell.paint_visible(&visible, color));
    padded.push_str(&" ".repeat(if pad_right { right } else { 0 }));
    padded
}

/// The line under a table: how many records it holds, what they are when they
/// say so, and the room they take when every one of them has a size.
fn table_caption(records: &[Val]) -> Option<String> {
    if !records.iter().all(|record| matches!(record, Val::Map(_))) {
        return None;
    }

    let mut files = 0usize;
    let mut directories = 0usize;
    let mut typed = true;
    let mut total_size = Some(0u64);
    for record in records {
        let Val::Map(map) = record else { return None };
        // Only a file or a directory is a kind of thing to count; any other
        // `type` value leaves the records untyped.
        match map.get(&ustr("type")) {
            Some(Val::String(kind)) if kind == "file" => files += 1,
            Some(Val::String(kind)) if kind == "dir" => directories += 1,
            _ => typed = false,
        }
        match map.get(&ustr("size")) {
            Some(Val::Int(size)) => {
                total_size = total_size.map(|total| total.saturating_add((*size).max(0) as u64));
            }
            _ => total_size = None,
        }
    }

    let mut caption = if typed {
        match (files, directories) {
            (0, _) => counted(directories, "directory", "directories"),
            (_, 0) => counted(files, "file", "files"),
            _ => format!(
                "{} · {}",
                counted(files, "file", "files"),
                counted(directories, "directory", "directories")
            ),
        }
    } else {
        counted(records.len(), "record", "records")
    };
    if let Some(total) = total_size {
        caption.push_str(" · ");
        caption.push_str(&format_size_human(total));
    }
    Some(caption)
}

fn counted(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

/// A value as the text a person reads, laid out for the terminal the shell's
/// own output goes to.
pub fn render_val_to_string(
    val: &Val,
    kinds: Option<&FieldKinds>,
    theme: &fshell_core::theme::Theme,
    settings: &fshell_render::RenderSettings,
) -> String {
    let mut out = String::new();
    match val {
        Val::Null => {
            let style = theme.status.muted.to_style();
            let _ = writeln!(out, "{}", style.paint("null"));
        }
        Val::Bool(b) => {
            let style = theme.syntax.keyword.to_style_bold();
            let _ = writeln!(out, "{}", style.paint(b.to_string()));
        }
        Val::Int(i) => {
            let style = theme.syntax.number.to_style();
            let _ = writeln!(out, "{}", style.paint(i.to_string()));
        }
        Val::Float(f) => {
            let style = theme.syntax.number.to_style();
            let _ = writeln!(out, "{}", style.paint(f.to_string()));
        }
        Val::String(s) => {
            let _ = writeln!(out, "{}", s);
        }
        Val::DateTime(dt) => {
            let style = theme.syntax.type_name.to_style_bold();
            let _ = writeln!(out, "{}", style.paint(dt.to_rfc3339()));
        }
        Val::List(list) => {
            if list.is_empty() {
                out.push_str("[]\n");
                return out;
            }
            if list.iter().all(|item| matches!(item, Val::Map(_))) {
                out.push_str(&render_table_records(
                    list,
                    kinds,
                    theme,
                    TableStyle::stdout(settings),
                ));
            } else {
                for item in list {
                    out.push_str(&render_val_to_string(item, kinds, theme, settings));
                }
            }
        }
        Val::Map(map) => {
            out.push_str(&render_single_record(
                map,
                kinds,
                theme,
                TableStyle::stdout(settings),
            ));
        }
        Val::Blob(b) => {
            let s = String::from_utf8_lossy(b);
            let _ = writeln!(out, "{s}");
        }
        other => {
            let _ = writeln!(out, "{:?}", other);
        }
    }
    out
}

/// One entry of a listing, read from the record `ls` emits for it.
struct ListingEntry {
    name: String,
    /// The inode number `ls -i` reports before the name.
    inode: Option<u64>,
    kind: ListingKind,
    directory: bool,
    file: bool,
    size: Option<u64>,
    size_text: Option<String>,
    modified: Option<Modified>,
    permissions: Option<String>,
    git: Option<String>,
    target: Option<String>,
    links: Option<u64>,
    owner: Option<String>,
    group: Option<String>,
    /// The operand spelling this entry is listed under, when the listing names
    /// one.
    operand: Option<String>,
    /// How far below the operand root a walk found it.
    depth: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListingKind {
    File,
    Directory,
    Symlink,
    Executable,
}

impl ListingKind {
    fn style(self, theme: &fshell_core::theme::Theme) -> Option<nu_ansi_term::Style> {
        match self {
            Self::Directory => Some(theme.completions.header_directory.to_style_bold()),
            Self::Symlink => Some(theme.completions.header_flag.to_style_bold()),
            Self::Executable => Some(theme.completions.header_command.to_style_bold()),
            Self::File => None,
        }
    }
}

/// The modification time of an entry, either a date the display formats or
/// text a producer already formatted.
enum Modified {
    DateTime(chrono::DateTime<Utc>),
    Text(String),
}

impl Modified {
    fn text(&self) -> String {
        match self {
            Self::DateTime(dt) => format_datetime_ls_style(dt),
            Self::Text(text) => text.clone(),
        }
    }
}

fn listing_entries(records: &[Val]) -> Vec<ListingEntry> {
    let mut entries = Vec::with_capacity(records.len());
    for record in records {
        let Val::Map(map) = record else { continue };
        let name = map.get(&ustr("name")).map(Val::to_text).unwrap_or_default();
        let directory = matches!(
            map.get(&ustr("type")),
            Some(Val::String(kind)) if kind == "dir"
        );
        let file = matches!(
            map.get(&ustr("type")),
            Some(Val::String(kind)) if kind == "file"
        );
        let is_symlink = matches!(map.get(&ustr("is_symlink")), Some(Val::Bool(true)));
        let is_executable = matches!(map.get(&ustr("is_executable")), Some(Val::Bool(true)));
        let kind = if directory {
            ListingKind::Directory
        } else if is_symlink {
            ListingKind::Symlink
        } else if is_executable {
            ListingKind::Executable
        } else {
            ListingKind::File
        };
        let size = match map.get(&ustr("size")) {
            Some(Val::Int(size)) if *size >= 0 => Some(*size as u64),
            _ => None,
        };
        let size_text = map.get(&ustr("size")).and_then(listing_size_text);
        let modified = match map.get(&ustr("last_modified")) {
            Some(Val::DateTime(dt)) => Some(Modified::DateTime(*dt)),
            Some(Val::String(text)) => Some(Modified::Text(text.clone())),
            _ => None,
        };
        let text = |key: &str| match map.get(&ustr(key)) {
            Some(Val::String(value)) => Some(value.clone()),
            _ => None,
        };
        let links = match map.get(&ustr("links")) {
            Some(Val::Int(links)) if *links >= 0 => Some(*links as u64),
            _ => None,
        };
        let depth = match map.get(&ustr("depth")) {
            Some(Val::Int(depth)) if *depth >= 0 => Some(*depth as usize),
            _ => None,
        };
        let inode = match map.get(&ustr("inode")) {
            Some(Val::Int(inode)) if *inode >= 0 => Some(*inode as u64),
            _ => None,
        };
        entries.push(ListingEntry {
            name,
            inode,
            kind,
            directory,
            file,
            size,
            size_text,
            modified,
            permissions: text("permissions"),
            git: text("git_status"),
            target: text("target"),
            links,
            owner: text("owner"),
            group: text("group"),
            operand: text("directory"),
            depth,
        });
    }
    entries
}

fn listing_size_text(value: &Val) -> Option<String> {
    match value {
        Val::Int(size) if *size >= 0 => Some(format_size_human(*size as u64)),
        Val::String(text) => Some(text.clone()),
        _ => None,
    }
}

/// A listing as the shell shows it: a grid, the long form, one entry per line
/// or the indented tree of a walk, then one blank line and the summary of what
/// was listed. A record naming the operand it belongs to heads its group, and
/// the groups of several operands are separated by a blank line. A listing of a
/// single entry is a lookup rather than a listing, so it carries no summary.
pub fn render_listing(
    records: &[Val],
    layout: ListingLayout,
    theme: &fshell_core::theme::Theme,
    style: TableStyle,
) -> String {
    let entries = listing_entries(records);
    let groups = listing_groups(&entries);
    let named = layout == ListingLayout::Tree || groups.len() > 1;
    let mut out = String::new();
    for (index, group) in groups.iter().enumerate() {
        if index > 0 && named {
            out.push('\n');
        }
        if named && let Some(operand) = group.operand {
            out.push_str(&table::cell_text(operand));
            if layout != ListingLayout::Tree {
                out.push(':');
            }
            out.push('\n');
        }
        out.push_str(&match layout {
            ListingLayout::Grid => render_listing_grid(group.entries, theme, style),
            ListingLayout::Long => render_listing_long(group.entries, theme, style),
            ListingLayout::OnePerLine => render_one_per_line(group.entries, theme, style, false),
            ListingLayout::Tree => render_one_per_line(group.entries, theme, style, true),
        });
    }
    if entries.len() < 2 {
        return out;
    }
    out.push('\n');
    let summary = listing_summary(&entries);
    let summary = match layout {
        ListingLayout::Grid | ListingLayout::OnePerLine | ListingLayout::Tree => {
            table::truncate(&summary, style.width)
        }
        ListingLayout::Long => summary,
    };
    out.push_str(&paint(
        &summary,
        Some(theme.status.muted.to_style()),
        style.color,
    ));
    out.push('\n');
    out
}

/// A run of a listing's records that one operand is listed under.
struct ListingGroup<'a> {
    operand: Option<&'a str>,
    entries: &'a [ListingEntry],
}

/// The runs of `entries` one operand is listed under, in the order they were
/// listed: a record that names no operand belongs with the records around it.
fn listing_groups(entries: &[ListingEntry]) -> Vec<ListingGroup<'_>> {
    let mut groups = Vec::new();
    let mut start = 0;
    for index in 1..=entries.len() {
        let run_ends = index == entries.len()
            || entries[index].operand.as_deref() != entries[start].operand.as_deref();
        if run_ends {
            groups.push(ListingGroup {
                operand: entries[start].operand.as_deref(),
                entries: &entries[start..index],
            });
            start = index;
        }
    }
    groups
}

fn render_listing_grid(
    entries: &[ListingEntry],
    theme: &fshell_core::theme::Theme,
    style: TableStyle,
) -> String {
    let mut out = String::new();
    match directory_group_split(entries) {
        Some(split) => {
            render_grid_group(&entries[..split], theme, style, &mut out);
            out.push('\n');
            render_grid_group(&entries[split..], theme, style, &mut out);
        }
        None => render_grid_group(entries, theme, style, &mut out),
    }
    out
}

/// One entry per line, named and marked as the grid names it; the tree indents
/// each entry by how far below the operand root it was found.
fn render_one_per_line(
    entries: &[ListingEntry],
    theme: &fshell_core::theme::Theme,
    style: TableStyle,
    tree: bool,
) -> String {
    let mut out = String::new();
    for entry in entries {
        if tree {
            out.push_str(&"  ".repeat(entry.depth.unwrap_or(0)));
        }
        if let Some(inode) = entry.inode {
            out.push_str(&inode.to_string());
            out.push(' ');
        }
        let mut label = table::cell_text(&entry.name);
        match entry.kind {
            ListingKind::Directory => label.push('/'),
            ListingKind::Symlink => label.push('@'),
            ListingKind::File | ListingKind::Executable => {}
        }
        out.push_str(&paint(&label, entry.kind.style(theme), style.color));
        out.push('\n');
    }
    out
}

/// One grid, filled down each column and then across.
fn render_grid_group(
    entries: &[ListingEntry],
    theme: &fshell_core::theme::Theme,
    style: TableStyle,
    out: &mut String,
) {
    if entries.is_empty() {
        return;
    }
    let cells: Vec<(String, Option<nu_ansi_term::Style>, usize)> = entries
        .iter()
        .map(|entry| {
            let mut label = table::cell_text(&entry.name);
            match entry.kind {
                ListingKind::Directory => label.push('/'),
                ListingKind::Symlink => label.push('@'),
                ListingKind::File | ListingKind::Executable => {}
            }
            let width = table::width(&label);
            (label, entry.kind.style(theme), width)
        })
        .collect();
    let widths: Vec<usize> = cells.iter().map(|(_, _, width)| *width).collect();
    let (columns, rows, column_widths) = fit_grid(&widths, style.width, 2);
    for row in 0..rows {
        let last = (0..columns)
            .rfind(|column| column * rows + row < cells.len())
            .unwrap_or(0);
        for column in 0..=last {
            let index = column * rows + row;
            let Some((text, cell_style, width)) = cells.get(index) else {
                continue;
            };
            let visible = if *width > style.width {
                table::truncate(text, style.width)
            } else {
                text.clone()
            };
            out.push_str(&paint(&visible, *cell_style, style.color));
            if column < last {
                let padding = column_widths
                    .get(column)
                    .copied()
                    .unwrap_or(*width)
                    .saturating_sub(*width)
                    + 2;
                out.push_str(&" ".repeat(padding));
            }
        }
        out.push('\n');
    }
}

/// The columns of a grid: the largest number that fits `available` columns of
/// the terminal, with `gap` spaces between them.
fn fit_grid(widths: &[usize], available: usize, gap: usize) -> (usize, usize, Vec<usize>) {
    let count = widths.len();
    if count == 0 {
        return (0, 0, Vec::new());
    }
    for columns in (1..=count).rev() {
        let rows = count.div_ceil(columns);
        let columns = count.div_ceil(rows);
        let mut column_widths = Vec::with_capacity(columns);
        let mut total = 0;
        for column in 0..columns {
            let start = column * rows;
            let end = (start + rows).min(count);
            let width = widths
                .get(start..end)
                .unwrap_or_default()
                .iter()
                .copied()
                .max()
                .unwrap_or(0);
            total += width + if column > 0 { gap } else { 0 };
            column_widths.push(width);
        }
        if total <= available || columns == 1 {
            return (columns, rows, column_widths);
        }
    }
    (1, count, vec![widths.first().copied().unwrap_or(0)])
}

/// Where a listing already ordered directories first changes into the files,
/// when it does.
fn directory_group_split(entries: &[ListingEntry]) -> Option<usize> {
    let split = entries.iter().position(|entry| !entry.directory)?;
    if split == 0 || entries[split..].iter().any(|entry| entry.directory) {
        return None;
    }
    Some(split)
}

fn listing_summary(entries: &[ListingEntry]) -> String {
    let directories = entries.iter().filter(|entry| entry.directory).count();
    let files = entries.iter().filter(|entry| entry.file).count();
    let mut parts = Vec::new();
    if directories + files == entries.len() {
        if directories > 0 {
            parts.push(counted(directories, "directory", "directories"));
        }
        if files > 0 {
            parts.push(counted(files, "file", "files"));
        }
    }
    if parts.is_empty() {
        parts.push(counted(entries.len(), "record", "records"));
    }
    let mut summary = parts.join(" · ");
    let mut total = Some(0u64);
    for entry in entries {
        match entry.size {
            Some(size) => total = total.map(|total| total.saturating_add(size)),
            None => total = None,
        }
    }
    if let Some(total) = total {
        summary.push_str(" · ");
        summary.push_str(&format_size_human(total));
    }
    summary
}

fn render_listing_long(
    entries: &[ListingEntry],
    theme: &fshell_core::theme::Theme,
    style: TableStyle,
) -> String {
    let sizes: Vec<Option<String>> = entries
        .iter()
        .map(|entry| entry.size_text.clone())
        .collect();
    let size_width = sizes
        .iter()
        .flatten()
        .map(|size| table::width(size))
        .max()
        .unwrap_or(0);
    let show_ownership = entries
        .iter()
        .any(|entry| entry.links.is_some() || entry.owner.is_some() || entry.group.is_some());
    let links: Vec<Option<String>> = entries
        .iter()
        .map(|entry| entry.links.map(|links| links.to_string()))
        .collect();
    let links_width = links
        .iter()
        .flatten()
        .map(|links| table::width(links))
        .max()
        .unwrap_or(0);
    let owners: Vec<&str> = entries
        .iter()
        .map(|entry| entry.owner.as_deref().unwrap_or("?"))
        .collect();
    let owner_width = owners
        .iter()
        .map(|owner| table::width(owner))
        .max()
        .unwrap_or(0);
    let groups: Vec<&str> = entries
        .iter()
        .map(|entry| entry.group.as_deref().unwrap_or("?"))
        .collect();
    let group_width = groups
        .iter()
        .map(|group| table::width(group))
        .max()
        .unwrap_or(0);
    let inodes: Vec<Option<String>> = entries
        .iter()
        .map(|entry| entry.inode.map(|inode| inode.to_string()))
        .collect();
    let inode_width = inodes
        .iter()
        .flatten()
        .map(|inode| table::width(inode))
        .max()
        .unwrap_or(0);
    let show_inode = entries.iter().any(|entry| entry.inode.is_some());
    // A column of blanks says nothing, so it is drawn only when some entry has
    // a change worth reporting; clean and ignored entries are not changes.
    let show_git = entries
        .iter()
        .any(|entry| git_code(entry.git.as_deref()) != "  ");
    let mut out = String::new();
    for (index, entry) in entries.iter().enumerate() {
        let type_char = match entry.kind {
            ListingKind::Directory => 'd',
            ListingKind::Symlink => 'l',
            ListingKind::File | ListingKind::Executable => '-',
        };
        if show_inode {
            let inode = inodes[index].as_deref().unwrap_or("?");
            out.push_str(&" ".repeat(inode_width.saturating_sub(table::width(inode))));
            out.push_str(inode);
            out.push(' ');
        }
        out.push(type_char);
        out.push_str(entry.permissions.as_deref().unwrap_or(""));
        if show_ownership {
            let links = links[index].as_deref().unwrap_or("?");
            out.push_str("  ");
            out.push_str(&" ".repeat(links_width.saturating_sub(table::width(links))));
            out.push_str(links);
            let owner = owners[index];
            out.push_str("  ");
            out.push_str(owner);
            out.push_str(&" ".repeat(owner_width.saturating_sub(table::width(owner))));
            let group = groups[index];
            out.push_str("  ");
            out.push_str(group);
            out.push_str(&" ".repeat(group_width.saturating_sub(table::width(group))));
        }
        out.push_str("  ");
        let size = sizes[index].as_deref().unwrap_or("");
        out.push_str(&" ".repeat(size_width.saturating_sub(table::width(size))));
        out.push_str(size);
        out.push_str("  ");
        if let Some(time) = entry.modified.as_ref().map(Modified::text) {
            out.push_str(&paint(
                &time,
                Some(theme.status.muted.to_style()),
                style.color,
            ));
        }
        out.push_str("  ");
        if show_git {
            out.push_str(git_code(entry.git.as_deref()));
            out.push_str("  ");
        }
        let name = table::cell_text(&entry.name);
        out.push_str(&paint(&name, entry.kind.style(theme), style.color));
        if entry.kind == ListingKind::Symlink
            && let Some(target) = &entry.target
        {
            let target = table::cell_text(target);
            if !target.is_empty() {
                out.push_str(" -> ");
                out.push_str(&target);
            }
        }
        out.push('\n');
    }
    out
}

/// The two characters of git's own status vocabulary a listing shows, in the
/// second position because that is the side `ls` reads.
fn git_code(status: Option<&str>) -> &'static str {
    match status {
        Some("modified") => ".M",
        Some("new") | Some("added") => ".A",
        Some("deleted") => ".D",
        Some("renamed") => ".R",
        Some("typechange") => ".T",
        Some("untracked") => "??",
        Some("conflicted") => "UU",
        Some("clean") | Some("ignored") | Some(_) | None => "  ",
    }
}

/// A quantity of bytes as a human-readable size. A size that is not a
/// positive number has no bytes to show.
fn format_size_field(value: &Val) -> String {
    format_size_human(size_bytes(value))
}

/// The bytes a size value counts, or zero when it is not a positive number.
fn size_bytes(value: &Val) -> u64 {
    match value {
        Val::Int(size) => u64::try_from(*size).unwrap_or(0),
        Val::Float(size) if size.is_finite() && *size > 0.0 => *size as u64,
        _ => 0,
    }
}

/// A size cell: its digits painted as a number and its unit muted.
/// `bytes_per_unit` is how many bytes the value counts each, so a value in
/// kibibytes shows the bytes it adds up to.
fn size_cell(value: &Val, bytes_per_unit: u64, theme: &fshell_core::theme::Theme) -> Cell {
    let (digits, unit) = split_size(format_size_human(
        size_bytes(value).saturating_mul(bytes_per_unit),
    ));
    Cell::runs(&[
        (digits, Some(theme.syntax.number.to_style())),
        (unit, Some(theme.status.muted.to_style())),
    ])
}

/// A human-readable size split into its digits and its unit, so a table can
/// paint the unit apart from the number.
fn split_size(text: String) -> (String, String) {
    match text.char_indices().next_back() {
        Some((index, _)) => (text[..index].to_string(), text[index..].to_string()),
        None => (text, String::new()),
    }
}

/// A count with a separator between the digits of every group of three.
fn format_count(value: &Val) -> String {
    group_thousands(&plain_number(value))
}

/// `text` with a separator between the digits of every group of three of its
/// whole part.
fn group_thousands(text: &str) -> String {
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let (whole, fraction) = match digits.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (digits, None),
    };
    let mut out = String::from(sign);
    for (index, digit) in whole.char_indices() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    if let Some(fraction) = fraction {
        out.push('.');
        out.push_str(fraction);
    }
    out
}

/// A percentage written with its sign, whatever it means.
fn percent_text(value: &Val) -> String {
    let percent = percent_value(value);
    if percent.fract() == 0.0 {
        format!("{}%", percent as i64)
    } else {
        format!("{percent}%")
    }
}

fn percent_value(value: &Val) -> f64 {
    match value {
        Val::Int(percent) => *percent as f64,
        Val::Float(percent) => *percent,
        _ => 0.0,
    }
}

/// A plain percentage, painted as a number: it is not a share of a finite
/// resource, so no value of it is worth warning about.
fn format_percent(value: &Val, theme: &fshell_core::theme::Theme) -> (String, nu_ansi_term::Style) {
    (percent_text(value), theme.syntax.number.to_style())
}

/// A percentage of a finite resource, painted by how full it is: from 85 it
/// is worth a warning, and from 95 an error.
fn format_capacity_percent(
    value: &Val,
    theme: &fshell_core::theme::Theme,
) -> (String, nu_ansi_term::Style) {
    let percent = percent_value(value);
    let style = if percent >= 95.0 {
        theme.status.error.to_style()
    } else if percent >= 85.0 {
        theme.status.warning.to_style()
    } else {
        theme.syntax.number.to_style()
    };
    (percent_text(value), style)
}

/// A number exactly as it is written: no grouping and no unit.
fn plain_number(value: &Val) -> String {
    match value {
        Val::Int(number) => number.to_string(),
        Val::Float(number) => number.to_string(),
        _ => String::new(),
    }
}

fn format_size_human(size: u64) -> String {
    const UNITS: &[&str] = &["B", "K", "M", "G", "T", "P"];
    let mut s = size as f64;
    let mut unit_idx = 0;
    while s >= 1024.0 && unit_idx < UNITS.len() - 1 {
        s /= 1024.0;
        unit_idx += 1;
    }
    if unit_idx == 0 {
        format!("{}{}", s as u64, UNITS[unit_idx])
    } else {
        format!("{:.1}{}", s, UNITS[unit_idx])
    }
}

fn format_datetime_ls_style(dt: &chrono::DateTime<Utc>) -> String {
    let six_months_secs: i64 = 6 * 30 * 24 * 60 * 60;
    let is_recent = (dt.timestamp() - Utc::now().timestamp()).abs() < six_months_secs;
    let local = dt.with_timezone(&Local);
    if is_recent {
        local.format("%b %e %H:%M").to_string()
    } else {
        format_datetime_date(dt)
    }
}

/// A timestamp as a table cell reads it: how long ago it was, and the date it
/// fell on once that is a month back. A timestamp ahead of `now` has no
/// "ago" to its name, so it shows its date.
fn format_datetime_relative(dt: &chrono::DateTime<Utc>, now: &chrono::DateTime<Utc>) -> String {
    const MONTH: i64 = 30 * 24 * 60 * 60;
    let elapsed = now.signed_duration_since(*dt).num_seconds();
    match elapsed {
        ..=-60 => format_datetime_date(dt),
        -59..=59 => "just now".to_string(),
        60..=3_599 => format!("{}m ago", elapsed / 60),
        3_600..=86_399 => format!("{}h ago", elapsed / 3_600),
        86_400..MONTH => format!("{}d ago", elapsed / 86_400),
        MONTH.. => format_datetime_date(dt),
    }
}

/// The date `dt` fell on, in the form the long listing writes a year.
fn format_datetime_date(dt: &chrono::DateTime<Utc>) -> String {
    dt.with_timezone(&Local).format("%b %e  %Y").to_string()
}

/// Whether output written through the shell's own standard output reaches a
/// person.
///
/// This is the single decision every statement path asks before it chooses
/// between the rendering a person reads and the bytes the value is. Each
/// condition rules out a consumer that is not a person:
///
/// - `output` set: the statement's output goes to a sink the shell owns, not
///   to its standard output;
/// - `is_captured`: a `$( … )` substitution, an async job or a nested stage
///   collects the output rather than showing it;
/// - `posix_explicit` and `InterpMode::Posix`: the POSIX contract fixes the
///   bytes a command writes, so a shell answering to it must not reformat
///   them even at a terminal;
/// - `is_stdout_a_tty`: redirected output is data another program reads;
/// - `term_supports_ui`: a dumb or unnamed terminal cannot draw a table.
pub fn to_person(env: &Env) -> bool {
    env.output.is_none()
        && !env.is_captured
        && !env.posix_explicit
        && env.options.read().interp_mode != crate::frontend::InterpMode::Posix
        && crate::is_stdout_a_tty()
        && crate::term_supports_ui()
}

/// A value written where a person reads it: a record or a list laid out as the
/// text they are shown in, a blob as its bytes, and every scalar as its text
/// and a newline.
pub fn write_value(
    writer: &mut impl std::io::Write,
    value: &Val,
    env: &Env,
) -> std::io::Result<()> {
    match value {
        Val::Map(_) | Val::List(_) => {
            let text =
                render_val_to_string(value, None, &env.active_theme(), &env.render_settings());
            writer.write_all(text.as_bytes())
        }
        Val::Blob(bytes) => writer.write_all(bytes),
        Val::String(text) => {
            writer.write_all(text.as_bytes())?;
            writer.write_all(b"\n")
        }
        other => {
            writer.write_all(other.to_text().as_bytes())?;
            writer.write_all(b"\n")
        }
    }
}

/// A run of records written where a person reads them: the producer's own
/// listing when it keeps one, the generic record table otherwise.
///
/// The caller decides that a person is reading ([`to_person`]) and has already
/// buffered the consecutive records of one table; the style and kinds are read
/// from the environment here.
pub fn write_records(
    writer: &mut impl std::io::Write,
    pipeline: &Pipeline,
    rows: &[Val],
    env: &Env,
) -> std::io::Result<()> {
    let theme = env.active_theme();
    let style = TableStyle::stdout(&env.render_settings());
    let text = match listing_layout(pipeline, env, rows) {
        Some(layout) => render_listing(rows, layout, &theme, style),
        None => render_table_records(
            rows,
            producer_field_kinds(pipeline, env).as_ref(),
            &theme,
            style,
        ),
    };
    writer.write_all(text.as_bytes())
}

/// The kinds of the fields `pipeline` emits, when its producer declares what
/// they hold.
fn producer_field_kinds(pipeline: &Pipeline, env: &Env) -> Option<FieldKinds> {
    let fields = crate::shape::producer_fields(pipeline, env)?;
    Some(
        fields
            .iter()
            .map(|field| (ustr(field.name), field.kind))
            .collect(),
    )
}

pub fn format_val_compact(val: &Val, theme: &fshell_core::theme::Theme) -> String {
    compact_style(val, theme)
        .paint(compact_text(val))
        .to_string()
}

fn compact_text(val: &Val) -> String {
    match val {
        Val::Null => "null".to_string(),
        Val::Bool(b) => b.to_string(),
        Val::Int(i) => i.to_string(),
        Val::Float(f) => f.to_string(),
        Val::String(s) => s.clone(),
        Val::DateTime(dt) => dt.to_rfc3339(),
        Val::List(l) => format!("[{}]", counted(l.len(), "item", "items")),
        Val::Map(m) => format!("{{{}}}", counted(m.len(), "field", "fields")),
        Val::Blob(b) => String::from_utf8_lossy(b).into_owned(),
        other => format!("{:?}", other),
    }
}

/// The style a value is painted in where the compact text is styled.
fn compact_style(val: &Val, theme: &fshell_core::theme::Theme) -> nu_ansi_term::Style {
    match val {
        Val::Null => theme.status.muted.to_style(),
        Val::Bool(_) => theme.syntax.keyword.to_style_bold(),
        Val::Int(_) | Val::Float(_) => theme.syntax.number.to_style(),
        Val::String(_) | Val::Blob(_) => theme.syntax.string.to_style(),
        Val::DateTime(_) => theme.syntax.type_name.to_style_bold(),
        Val::List(_) | Val::Map(_) => theme.status.muted.to_style(),
        _ => nu_ansi_term::Style::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{CommandSpec, Contract, Signature};
    use fshell_core::FxIndexMap;

    fn record(fields: &[(&str, Val)]) -> Val {
        let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
        for (key, value) in fields {
            map.insert(ustr(key), value.clone());
        }
        Val::Map(map)
    }

    fn text(value: &str) -> Val {
        Val::String(value.into())
    }

    fn style(width: usize) -> TableStyle {
        TableStyle {
            width,
            height: 24,
            unicode: true,
            color: false,
        }
    }

    fn render(records: &[Val], style: TableStyle) -> String {
        render_with(records, None, style)
    }

    /// A table of records whose producer declared the kinds of these fields.
    fn render_with(records: &[Val], kinds: Option<&FieldKinds>, style: TableStyle) -> String {
        render_table_records(
            records,
            kinds,
            &fshell_core::theme::Theme::default_theme(),
            style,
        )
    }

    fn kinds(fields: &[(&str, Kind)]) -> FieldKinds {
        fields
            .iter()
            .map(|(name, kind)| (ustr(name), *kind))
            .collect()
    }

    fn single(record: &Val, kinds: Option<&FieldKinds>, style: TableStyle) -> String {
        let Val::Map(map) = record else {
            unreachable!("a single record is a map: {record:?}");
        };
        render_single_record(
            map,
            kinds,
            &fshell_core::theme::Theme::default_theme(),
            style,
        )
    }

    fn listing() -> Vec<Val> {
        vec![
            record(&[
                ("name", text("LANGUAGE.md")),
                ("size", Val::Int(41984)),
                ("modified", text("Nov 22 19:26")),
            ]),
            record(&[
                ("name", text("BUILTINS.md")),
                ("size", Val::Int(36562)),
                ("modified", text("Nov 22 19:52")),
            ]),
            record(&[
                ("name", text("PERFORMANCE-AUDIT.md")),
                ("size", Val::Int(31126)),
                ("modified", text("Nov 21 20:31")),
            ]),
            record(&[
                ("name", text("ARCHITECTURE.md")),
                ("size", Val::Int(30095)),
                ("modified", text("Nov 22 19:47")),
            ]),
        ]
    }

    #[test]
    fn records_are_drawn_as_a_closed_box_under_their_header() {
        let expected = [
            "╭──────────────────────┬───────┬──────────────╮",
            "│ name                 │  size │ modified     │",
            "├──────────────────────┼───────┼──────────────┤",
            "│ LANGUAGE.md          │ 41.0K │ Nov 22 19:26 │",
            "│ BUILTINS.md          │ 35.7K │ Nov 22 19:52 │",
            "│ PERFORMANCE-AUDIT.md │ 30.4K │ Nov 21 20:31 │",
            "│ ARCHITECTURE.md      │ 29.4K │ Nov 22 19:47 │",
            "╰──────────────────────┴───────┴──────────────╯",
            "  4 records · 136.5K",
            "",
        ]
        .join("\n");
        assert_eq!(render(&listing(), style(100)), expected);
    }

    #[test]
    fn ascii_glyphs_replace_the_box_drawing_characters() {
        let expected = [
            "+----------------------+-------+--------------+",
            "| name                 |  size | modified     |",
            "+----------------------+-------+--------------+",
            "| LANGUAGE.md          | 41.0K | Nov 22 19:26 |",
            "| BUILTINS.md          | 35.7K | Nov 22 19:52 |",
            "| PERFORMANCE-AUDIT.md | 30.4K | Nov 21 20:31 |",
            "| ARCHITECTURE.md      | 29.4K | Nov 22 19:47 |",
            "+----------------------+-------+--------------+",
            "  4 records · 136.5K",
            "",
        ]
        .join("\n");
        let style = TableStyle {
            unicode: false,
            ..style(100)
        };
        assert_eq!(render(&listing(), style), expected);
    }

    #[test]
    fn numeric_columns_and_their_headers_are_right_aligned() {
        let records = vec![
            record(&[("n", Val::Int(1))]),
            record(&[("n", Val::Int(1000))]),
        ];
        let expected = [
            "╭──────╮",
            "│    n │",
            "├──────┤",
            "│    1 │",
            "│ 1000 │",
            "╰──────╯",
            "  2 records",
            "",
        ]
        .join("\n");
        assert_eq!(render(&records, style(40)), expected);
    }

    #[test]
    fn boolean_columns_render_centred_glyphs() {
        let records = vec![
            record(&[("active", Val::Bool(true))]),
            record(&[("active", Val::Bool(false))]),
        ];
        let expected = [
            "╭────────╮",
            "│ active │",
            "├────────┤",
            "│   ✓    │",
            "│   ·    │",
            "╰────────╯",
            "  2 records",
            "",
        ]
        .join("\n");
        assert_eq!(render(&records, style(40)), expected);
    }

    #[test]
    fn a_missing_field_leaves_an_empty_cell() {
        let records = vec![
            record(&[("name", text("a")), ("note", text("x"))]),
            record(&[("name", text("bb"))]),
        ];
        let out = render(&records, style(40));
        assert!(out.contains("│ bb   │      │"), "{out}");
        assert!(!out.contains('—'), "{out}");
    }

    #[test]
    fn sizes_are_shown_in_kibibytes_without_a_gap() {
        let records = vec![
            record(&[("size", Val::Int(41984))]),
            record(&[("size", Val::Int(512))]),
        ];
        let out = render(&records, style(40));
        assert!(out.contains("│ 41.0K │"), "{out}");
        assert!(out.contains("│  512B │"), "{out}");
        assert!(!out.contains("41.0 K"), "{out}");
    }

    #[test]
    fn the_caption_counts_records_files_and_total_size() {
        let last = |out: &str| out.lines().last().unwrap_or_default().to_string();

        let one = vec![record(&[("name", text("a")), ("size", Val::Int(2048))])];
        assert_eq!(last(&render(&one, style(60))), "  1 record · 2.0K");

        let many = vec![
            record(&[("name", text("a")), ("size", Val::Int(2048))]),
            record(&[("name", text("b")), ("size", Val::Int(1024))]),
        ];
        assert_eq!(last(&render(&many, style(60))), "  2 records · 3.0K");

        let mixed = vec![
            record(&[("name", text("a")), ("type", text("file"))]),
            record(&[("name", text("b")), ("type", text("file"))]),
            record(&[("name", text("c")), ("type", text("dir"))]),
        ];
        assert_eq!(last(&render(&mixed, style(60))), "  2 files · 1 directory");

        let one_file = vec![record(&[("name", text("a")), ("type", text("file"))])];
        assert_eq!(last(&render(&one_file, style(60))), "  1 file");

        let directories = vec![record(&[("name", text("a")), ("type", text("dir"))])];
        assert_eq!(last(&render(&directories, style(60))), "  1 directory");

        let untyped = vec![record(&[("name", text("a"))])];
        assert_eq!(last(&render(&untyped, style(60))), "  1 record");

        let commands = vec![
            record(&[("name", text("cd")), ("type", text("builtin"))]),
            record(&[("name", text("git")), ("type", text("external"))]),
        ];
        assert_eq!(last(&render(&commands, style(60))), "  2 records");
    }

    #[test]
    fn a_stacked_record_shares_its_line_between_its_fields() {
        let rows = vec![vec![
            Cell::plain("LANGUAGE.md", None),
            Cell::plain("documentation", None),
            Cell::plain("reference", None),
        ]];
        let cases = [
            (12, "  … · … · …\n"),
            (20, "  LAN… · doc… · ref…\n"),
            (40, "  LANGUAGE.… · documenta… · reference\n"),
        ];
        for (width, expected) in cases {
            let out = render_stack(&rows, style(width));
            assert_eq!(out, expected, "at width {width}");
            for line in out.lines() {
                assert!(table::width(line) <= width, "{width}: {line:?}");
            }
        }
    }

    #[test]
    fn a_caption_is_cut_to_the_width_it_is_drawn_in() {
        let boxed: Vec<Val> = (0..20).map(|_| record(&[("name", text("a"))])).collect();
        let out = render(&boxed, style(10));
        assert_eq!(out.lines().last(), Some("  20 reco…"), "{out:?}");

        let stacked: Vec<Val> = (0..20)
            .map(|_| record(&[("name", text("a")), ("note", text("b"))]))
            .collect();
        let out = render(&stacked, style(8));
        assert_eq!(out.lines().last(), Some("20 reco…"), "{out:?}");

        for width in [8, 10] {
            let records = if width == 8 { &stacked } else { &boxed };
            for line in render(records, style(width)).lines() {
                assert!(table::width(line) <= width, "{width}: {line:?}");
            }
        }
    }

    #[test]
    fn a_narrow_table_gives_up_its_box_and_then_the_columns() {
        let records = listing();

        let boxed = render(&records, style(100));
        assert!(boxed.starts_with('╭'), "{boxed}");

        let ruled = render(&records, style(30));
        assert!(!ruled.contains('│'), "{ruled}");
        assert!(ruled.contains('─'), "{ruled}");

        let stacked = render(&records, style(20));
        assert!(
            !stacked.contains('│') && !stacked.contains('╭'),
            "{stacked}"
        );
        assert!(
            stacked.lines().any(|line| line == "  LAN… · 41.… · Nov…"),
            "{stacked}"
        );
    }

    #[test]
    fn a_multi_line_value_stays_on_its_record_line() {
        let records = vec![record(&[("message", text("first\nsecond\n\nthird"))])];
        let out = render(&records, style(40));
        assert!(out.contains("│ first second third │"), "{out}");
    }

    #[test]
    fn no_line_of_a_table_ends_in_whitespace() {
        let cases = [
            style(100),
            style(30),
            style(20),
            TableStyle {
                color: true,
                ..style(100)
            },
            TableStyle {
                unicode: false,
                ..style(100)
            },
        ];
        for case in cases {
            for line in render(&listing(), case).lines() {
                assert_eq!(line.trim_end(), line, "{line:?} ends in whitespace");
            }
        }
    }

    #[test]
    fn colour_never_changes_the_text_of_a_table() {
        let plain = render(&listing(), style(100));
        let coloured = render(
            &listing(),
            TableStyle {
                color: true,
                ..style(100)
            },
        );
        assert!(coloured.contains('\x1b'), "{coloured:?}");
        assert_eq!(fshell_tty::ansi::strip(&coloured), plain);
    }
    #[test]
    fn no_records_says_so() {
        assert_eq!(render(&[], style(40)), "no records\n");
    }

    #[test]
    fn records_without_fields_show_only_their_caption() {
        let records = vec![record(&[]), record(&[])];
        assert_eq!(render(&records, style(40)), "  2 records\n");
    }

    #[test]
    fn a_rule_never_leaves_trailing_whitespace_on_a_row() {
        let records = vec![
            record(&[
                ("name", text("LANGUAGE.md")),
                ("size", Val::Int(41984)),
                ("modified", text("Nov 22 19:26")),
            ]),
            record(&[
                ("name", text("PERMANENT-UPDATE.md")),
                ("size", Val::Int(36562)),
            ]),
        ];
        let expected = [
            "name            size  modified",
            "─────────────  ─────  ────────────",
            "LANGUAGE.md    41.0K  Nov 22 19:26",
            "PERMANENT-UP…  35.7K",
            "",
            "2 records · 76.7K",
            "",
        ]
        .join("\n");
        let out = render(&records, style(34));
        assert_eq!(out, expected);
        let coloured = render(
            &records,
            TableStyle {
                color: true,
                ..style(34)
            },
        );
        for line in out.lines().chain(coloured.lines()) {
            assert_eq!(line.trim_end(), line, "{line:?} ends in whitespace");
        }
    }

    #[test]
    fn a_rule_row_whose_last_field_is_absent_strips_to_the_plain_line() {
        let records = vec![
            record(&[("name", text("LANGUAGE.md")), ("note", text("reference"))]),
            record(&[("name", text("b.md"))]),
        ];
        let plain = render(&records, style(22));
        assert!(!plain.contains('│'), "{plain}");
        let coloured = render(
            &records,
            TableStyle {
                color: true,
                ..style(22)
            },
        );
        assert!(coloured.contains('\x1b'), "{coloured:?}");
        assert_eq!(fshell_tty::ansi::strip(&coloured), plain);
        for line in coloured.lines() {
            assert_eq!(line.trim_end(), line, "{line:?} ends in whitespace");
        }
    }

    #[test]
    fn ascii_boolean_glyphs_are_x_and_dot() {
        let records = vec![
            record(&[("active", Val::Bool(true))]),
            record(&[("active", Val::Bool(false))]),
        ];
        let expected = [
            "+--------+",
            "| active |",
            "+--------+",
            "|   x    |",
            "|   .    |",
            "+--------+",
            "  2 records",
            "",
        ]
        .join("\n");
        let out = render(
            &records,
            TableStyle {
                unicode: false,
                ..style(40)
            },
        );
        assert_eq!(out, expected);
    }

    #[test]
    fn every_line_fits_the_width_it_was_given() {
        let long_cell = vec![record(&[(
            "name",
            text("a cell far wider than the table it is drawn in"),
        )])];
        let stacked = vec![
            record(&[
                ("name", text("a cell far wider than its table")),
                ("note", text("a note also far wider than the table")),
            ]),
            record(&[
                ("name", text("second record")),
                ("note", text("another note beyond the width")),
            ]),
        ];
        let cases = [
            (100, listing()),
            (30, listing()),
            (12, long_cell),
            (12, stacked.clone()),
            (15, stacked),
        ];
        for (width, records) in cases {
            for unicode in [true, false] {
                let out = render(
                    &records,
                    TableStyle {
                        width,
                        height: 24,
                        unicode,
                        color: false,
                    },
                );
                for line in out.lines() {
                    assert!(table::width(line) <= width, "{width}: {line:?}");
                }
            }
        }
    }

    #[test]
    fn a_tall_boxed_table_repeats_its_header_every_screenful() {
        let records: Vec<Val> = (0..20)
            .map(|index| record(&[("name", text(&format!("row{index:02}")))]))
            .collect();
        let out = render(
            &records,
            TableStyle {
                height: 8,
                ..style(40)
            },
        );
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[0].starts_with('╭'), "{out}");
        assert_eq!(lines[lines.len() - 1], "  20 records", "{out}");
        assert!(lines[lines.len() - 2].starts_with('╰'), "{out}");
        assert_eq!(
            out.lines()
                .filter(|line| line.starts_with("│ name"))
                .count(),
            4,
            "{out}"
        );
        for index in 0..20 {
            let row = format!("│ row{index:02}");
            assert_eq!(out.matches(&row).count(), 1, "row {index}:\n{out}");
        }
    }

    #[test]
    fn a_tall_ruled_table_repeats_its_header_every_screenful() {
        let records: Vec<Val> = (0..20)
            .map(|index| {
                record(&[
                    ("name", text(&format!("record-{index:02}"))),
                    ("size", Val::Int(41984)),
                    ("modified", text("Nov 22 19:26")),
                ])
            })
            .collect();
        let out = render(
            &records,
            TableStyle {
                height: 8,
                ..style(33)
            },
        );
        assert!(!out.contains('│'), "{out}");
        assert_eq!(
            out.lines().filter(|line| line.starts_with("name")).count(),
            4,
            "{out}"
        );
        for index in 0..20 {
            let row = format!("record-{index:02}");
            assert_eq!(out.matches(&row).count(), 1, "record {index}:\n{out}");
        }
    }

    #[test]
    fn every_record_of_a_tall_stacked_table_still_takes_its_line() {
        let records: Vec<Val> = (0..20)
            .map(|index| {
                record(&[
                    ("name", text(&format!("row{index:02}"))),
                    ("note", text("a note")),
                ])
            })
            .collect();
        let out = render(
            &records,
            TableStyle {
                height: 4,
                ..style(20)
            },
        );
        for index in 0..20 {
            let row = format!("row{index:02}");
            assert_eq!(out.matches(&row).count(), 1, "row {index}:\n{out}");
        }
    }

    #[test]
    fn no_line_of_a_narrow_table_exceeds_its_width() {
        let records = vec![record(&[(
            "name",
            text("a cell far wider than the table it is drawn in"),
        )])];
        for width in [20, 40] {
            let out = render(&records, style(width));
            let lines: Vec<&str> = out.lines().collect();
            for line in &lines[..lines.len() - 1] {
                assert_eq!(table::width(line), width, "{width}: {line:?}");
            }
            assert!(
                lines[0].starts_with('╭') && lines[0].ends_with('╮'),
                "{width}: {out}"
            );
            let bottom = lines[lines.len() - 2];
            assert!(
                bottom.starts_with('╰') && bottom.ends_with('╯'),
                "{width}: {out}"
            );
            assert!(out.contains(table::ELLIPSIS), "{width}: {out}");
        }
    }

    fn wide_record(names: &[&str]) -> Val {
        let fields: Vec<(&str, Val)> = names
            .iter()
            .map(|name| (*name, text("a value far wider than the line")))
            .collect();
        record(&fields)
    }

    #[test]
    fn a_stacked_record_keeps_its_line_within_the_width_it_was_given() {
        let records = vec![wide_record(&[
            "filesystem",
            "mount",
            "type",
            "size",
            "used",
            "available",
            "use_percent",
            "inodes",
            "inodes_used",
            "inodes_free",
            "inode_percent",
            "read_only",
        ])];
        for width in [20, 40] {
            let out = render(&records, style(width));
            assert!(!out.contains('│'), "{width}: {out}");
            assert!(out.starts_with("  "), "{width}: {out}");
            assert!(out.contains(table::ELLIPSIS), "{width}: {out}");
            for line in out.lines() {
                assert!(table::width(line) <= width, "{width}: {line:?}");
            }
        }
    }

    #[test]
    fn a_timestamp_reads_as_how_long_ago_it_was() {
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("a valid timestamp");
        let ago = |seconds: i64| now - chrono::Duration::seconds(seconds);
        let cases = [
            (now, "just now"),
            (ago(59), "just now"),
            (ago(60), "1m ago"),
            (ago(5 * 60), "5m ago"),
            (ago(3 * 60 * 60), "3h ago"),
            (ago(2 * 24 * 60 * 60), "2d ago"),
            (ago(29 * 24 * 60 * 60), "29d ago"),
        ];
        for (dt, expected) in cases {
            assert_eq!(format_datetime_relative(&dt, &now), expected);
        }

        let old = ago(30 * 24 * 60 * 60);
        assert_eq!(
            format_datetime_relative(&old, &now),
            old.with_timezone(&Local).format("%b %e  %Y").to_string(),
            "a timestamp a month old shows its date"
        );
    }

    #[test]
    fn a_datetime_cell_reads_as_a_relative_time() {
        let now = Utc::now();
        let records = vec![
            record(&[(
                "modified",
                Val::DateTime(now - chrono::Duration::minutes(5)),
            )]),
            record(&[("modified", Val::DateTime(now - chrono::Duration::days(2)))]),
        ];
        let out = render_with(
            &records,
            Some(&kinds(&[("modified", Kind::DateTime)])),
            style(40),
        );
        assert!(out.contains("5m ago"), "{out}");
        assert!(out.contains("2d ago"), "{out}");
    }

    #[test]
    fn a_nested_list_or_map_is_a_marker_not_its_json() {
        let records = vec![record(&[
            ("a", Val::Int(1)),
            ("b", record(&[("c", Val::Int(2))])),
            ("d", Val::List(vec![Val::Int(3), Val::Int(4)])),
            ("e", Val::List(vec![Val::Int(5)])),
        ])];
        let out = render(&records, style(80));
        assert!(out.contains("{1 field}"), "{out}");
        assert!(out.contains("[2 items]"), "{out}");
        assert!(out.contains("[1 item]"), "{out}");
        assert!(!out.contains('"'), "no JSON reaches a cell:\n{out}");
        assert!(
            !out.contains("c:"),
            "the nested record is not flattened:\n{out}"
        );
    }

    #[test]
    fn a_record_without_values_still_takes_a_line() {
        let records: Vec<Val> = (0..5)
            .map(|_| record(&[("name", Val::Null), ("note", Val::Null)]))
            .collect();
        // Five record lines, the separator before the caption, the caption.
        assert_eq!(render(&records, style(9)), "\n\n\n\n\n\n5 records\n");
    }

    #[test]
    fn a_negative_size_shows_no_bytes() {
        let ints = vec![record(&[("size", Val::Int(-1))])];
        let expected = [
            "╭──────╮",
            "│ size │",
            "├──────┤",
            "│   0B │",
            "╰──────╯",
            "  1 record · 0B",
            "",
        ]
        .join("\n");
        assert_eq!(render(&ints, style(40)), expected);

        let floats = vec![record(&[("size", Val::Float(-2.5))])];
        assert!(render(&floats, style(40)).contains("│   0B │"));
    }

    fn colored(style: TableStyle) -> TableStyle {
        TableStyle {
            color: true,
            ..style
        }
    }

    #[test]
    fn a_quantity_of_bytes_paints_its_unit_apart_from_its_digits() {
        let kinds = kinds(&[("size", Kind::Bytes)]);
        let kibibytes = vec![record(&[("size", Val::Int(41984))])];
        let plain = render_with(&kibibytes, Some(&kinds), style(40));
        assert!(plain.contains("│ 41.0K │"), "{plain:?}");

        let theme = fshell_core::theme::Theme::default_theme();
        let digits = theme.syntax.number.to_style().paint("41.0").to_string();
        let unit = theme.status.muted.to_style().paint("K").to_string();
        let coloured = render_with(&kibibytes, Some(&kinds), colored(style(40)));
        assert!(
            coloured.contains(&format!("{digits}{unit}")),
            "{coloured:?}"
        );
        assert_eq!(fshell_tty::ansi::strip(&coloured), plain);

        let bytes = vec![record(&[("size", Val::Int(512))])];
        assert!(
            render_with(&bytes, Some(&kinds), style(40)).contains("512B │"),
            "a size below a kibibyte keeps its bytes"
        );
    }

    #[test]
    fn a_quantity_of_kibibytes_is_the_bytes_it_counts() {
        let kinds = kinds(&[("rss", Kind::Kibibytes)]);
        let records = vec![record(&[("rss", Val::Int(831_248))])];
        let plain = render_with(&records, Some(&kinds), style(40));
        assert!(plain.contains("│ 811.8M │"), "{plain:?}");

        let theme = fshell_core::theme::Theme::default_theme();
        let digits = theme.syntax.number.to_style().paint("811.8").to_string();
        let unit = theme.status.muted.to_style().paint("M").to_string();
        let coloured = render_with(&records, Some(&kinds), colored(style(40)));
        assert!(
            coloured.contains(&format!("{digits}{unit}")),
            "{coloured:?}"
        );
        assert_eq!(fshell_tty::ansi::strip(&coloured), plain);
    }

    #[test]
    fn the_same_number_of_kibibytes_and_bytes_are_sizes_apart() {
        let kinds = kinds(&[("rss", Kind::Kibibytes), ("vsize", Kind::Bytes)]);
        let record = record(&[("rss", Val::Int(41_984)), ("vsize", Val::Int(41_984))]);
        let expected = [
            "╭───────┬───────╮",
            "│   rss │ 41.0M │",
            "│ vsize │ 41.0K │",
            "╰───────┴───────╯",
            "",
        ]
        .join("\n");
        assert_eq!(single(&record, Some(&kinds), style(40)), expected);
    }

    #[test]
    fn a_count_is_grouped_in_thousands() {
        let kinds = kinds(&[("pid", Kind::Count)]);
        let records = vec![
            record(&[("pid", Val::Int(573796))]),
            record(&[("pid", Val::Int(42))]),
        ];
        let out = render_with(&records, Some(&kinds), style(40));
        assert!(out.contains("│ 573,796 │"), "{out:?}");
        assert!(out.contains("│      42 │"), "{out:?}");
    }

    #[test]
    fn a_plain_percentage_is_never_a_warning() {
        let theme = fshell_core::theme::Theme::default_theme();
        let kinds = kinds(&[("cpu", Kind::Percent)]);
        for percent in [12, 98] {
            let records = vec![record(&[("cpu", Val::Int(percent))])];
            let plain = render_with(&records, Some(&kinds), style(40));
            assert!(
                plain.contains(&format!("{percent}% │")),
                "the value is a percentage: {plain:?}"
            );
            let coloured = render_with(&records, Some(&kinds), colored(style(40)));
            assert!(
                coloured.contains(
                    &theme
                        .syntax
                        .number
                        .to_style()
                        .paint(format!("{percent}%"))
                        .to_string()
                ),
                "{percent}%: {coloured:?}"
            );
        }
    }

    #[test]
    fn a_percentage_of_a_finite_resource_warns_as_it_fills() {
        let theme = fshell_core::theme::Theme::default_theme();
        let kinds = kinds(&[("use_percent", Kind::CapacityPercent)]);
        for (percent, expected) in [
            (12, theme.syntax.number.to_style()),
            (85, theme.status.warning.to_style()),
            (95, theme.status.error.to_style()),
            (98, theme.status.error.to_style()),
        ] {
            let records = vec![record(&[("use_percent", Val::Int(percent))])];
            let plain = render_with(&records, Some(&kinds), style(40));
            assert!(
                plain.contains(&format!("{percent}% │")),
                "the value is a percentage: {plain:?}"
            );
            let coloured = render_with(&records, Some(&kinds), colored(style(40)));
            assert!(
                coloured.contains(&expected.paint(format!("{percent}%")).to_string()),
                "{percent}%: {coloured:?}"
            );
        }
    }

    #[test]
    fn a_field_with_no_known_kind_is_written_as_text() {
        let amount = vec![record(&[("amount", Val::Int(41984))])];
        let plain = render(&amount, style(40));
        assert!(
            plain.contains("41984") && !plain.contains("41.0K"),
            "a count with no kind is not a quantity of bytes: {plain:?}"
        );

        let size = vec![record(&[("size", Val::Int(41984))])];
        assert!(
            render(&size, style(40)).contains("41.0K"),
            "a record set whose producer is unknown keeps the size it always had"
        );

        let text = kinds(&[("size", Kind::Text)]);
        let declared = render_with(&size, Some(&text), style(40));
        assert!(
            declared.contains("│ 41984 │"),
            "a declared text field is text whatever it is called: {declared:?}"
        );
    }

    #[test]
    fn a_single_record_is_a_grid_of_its_fields() {
        let kinds = kinds(&[
            ("filesystem", Kind::Path),
            ("use_percent", Kind::CapacityPercent),
        ]);
        let record = record(&[
            ("filesystem", text("/dev/disk1s1")),
            ("use_percent", Val::Int(98)),
        ]);
        let expected = [
            "╭─────────────┬──────────────╮",
            "│  filesystem │ /dev/disk1s1 │",
            "│ use_percent │ 98%          │",
            "╰─────────────┴──────────────╯",
            "",
        ]
        .join("\n");
        assert_eq!(single(&record, Some(&kinds), style(40)), expected);
    }

    #[test]
    fn a_single_record_without_room_for_its_columns_writes_a_field_a_line() {
        let kinds = kinds(&[
            ("filesystem", Kind::Path),
            ("use_percent", Kind::CapacityPercent),
        ]);
        let record = record(&[
            ("filesystem", text("/dev/disk1s1")),
            ("use_percent", Val::Int(98)),
        ]);
        let expected = ["  filesystem: /dev/…", "  use_percent: 98%", ""].join("\n");
        assert_eq!(single(&record, Some(&kinds), style(20)), expected);
    }

    #[test]
    fn a_single_record_whose_fields_are_all_empty_still_renders_its_box() {
        let record = record(&[("name", Val::Null), ("note", Val::Null)]);
        let expected = [
            "╭──────┬──╮",
            "│ name │  │",
            "│ note │  │",
            "╰──────┴──╯",
            "",
        ]
        .join("\n");
        assert_eq!(single(&record, None, style(40)), expected);
    }

    #[test]
    fn every_line_of_a_kind_or_a_single_record_fits_its_width() {
        let kinds = kinds(&[
            ("name", Kind::Path),
            ("size", Kind::Bytes),
            ("pid", Kind::Count),
            ("use_percent", Kind::CapacityPercent),
        ]);
        let rows = vec![
            record(&[
                ("name", text("a directory with a long name")),
                ("size", Val::Int(41984)),
                ("pid", Val::Int(573796)),
                ("use_percent", Val::Int(98)),
            ]),
            record(&[
                ("name", text("b")),
                ("size", Val::Int(-1)),
                ("pid", Val::Int(7)),
                ("use_percent", Val::Int(4)),
            ]),
        ];
        let one = record(&[
            (
                "a very long key indeed",
                text("and a value at least as long"),
            ),
            ("size", Val::Int(41984)),
            ("use_percent", Val::Int(98)),
        ]);
        for width in [20, 30, 40, 60, 120] {
            let table = render_with(&rows, Some(&kinds), style(width));
            for line in table.lines() {
                assert!(table::width(line) <= width, "{width}: {line:?}");
                assert_eq!(line.trim_end(), line, "{width}: {line:?}");
            }
        }
        for width in [10, 20, 30, 40, 120] {
            for line in single(&one, Some(&kinds), style(width)).lines() {
                assert!(table::width(line) <= width, "{width}: {line:?}");
                assert_eq!(line.trim_end(), line, "{width}: {line:?}");
            }
        }
    }

    #[test]
    fn a_cell_carries_the_style_of_each_of_its_runs() {
        let theme = fshell_core::theme::Theme::default_theme();
        let number = theme.syntax.number.to_style();
        let muted = theme.status.muted.to_style();
        let cell = Cell::runs(&[
            ("41.0".to_string(), Some(number)),
            ("K".to_string(), Some(muted)),
        ]);
        assert_eq!(cell.text(), "41.0K");
        assert_eq!(cell.width(), 5);
        assert_eq!(
            cell.paint_visible(&cell.text(), true),
            format!("{}{}", number.paint("41.0"), muted.paint("K"))
        );
        assert_eq!(cell.paint_visible(&cell.text(), false), "41.0K");
    }
    fn listed(entries: &[(&str, &str, bool, i64)]) -> Vec<Val> {
        entries
            .iter()
            .map(|(name, kind, symlink, size)| {
                let mut fields = vec![
                    ("name", text(name)),
                    ("type", text(kind)),
                    ("size", Val::Int(*size)),
                ];
                if *symlink {
                    fields.push(("is_symlink", Val::Bool(true)));
                }
                record(&fields)
            })
            .collect()
    }

    #[test]
    fn a_listing_is_a_grid_filled_down_each_column_and_then_across() {
        let entries = listed(&[
            ("alpha", "file", false, 1024),
            ("beta", "file", true, 1024),
            ("gamma.txt", "file", false, 1024),
            ("crates", "dir", false, 1024),
            ("epsilon", "file", false, 1024),
            ("zeta", "file", false, 1024),
        ]);
        let out = render_listing(
            &entries,
            ListingLayout::Grid,
            &fshell_core::theme::Theme::default_theme(),
            style(28),
        );
        let expected = [
            "alpha  gamma.txt  epsilon",
            "beta@  crates/    zeta",
            "",
            "1 directory · 5 files · 6.0K",
            "",
        ]
        .join("\n");
        assert_eq!(out, expected);
        for line in out.lines() {
            assert!(table::width(line) <= 28, "{line:?} is wider than 28");
            assert_eq!(line.trim_end(), line, "{line:?} ends in whitespace");
        }
    }

    #[test]
    fn a_grid_of_directories_already_first_keeps_one_blank_line_between_the_groups() {
        let entries = listed(&[
            ("alpha", "dir", false, 1024),
            ("beta", "dir", false, 1024),
            ("gamma", "file", false, 1024),
            ("delta", "file", false, 1024),
        ]);
        let out = render_listing(
            &entries,
            ListingLayout::Grid,
            &fshell_core::theme::Theme::default_theme(),
            style(40),
        );
        let expected = [
            "alpha/  beta/",
            "",
            "gamma  delta",
            "",
            "2 directories · 2 files · 4.0K",
            "",
        ]
        .join("\n");
        assert_eq!(out, expected);
    }

    #[test]
    fn a_listing_of_several_operands_heads_each_group_once() {
        let entries = vec![
            record(&[
                ("directory", text("one")),
                ("name", text("a.txt")),
                ("type", text("file")),
                ("size", Val::Int(1)),
            ]),
            record(&[
                ("directory", text("two")),
                ("name", text("b.txt")),
                ("type", text("file")),
                ("size", Val::Int(2)),
                ("is_executable", Val::Bool(true)),
            ]),
        ];
        let out = render_listing(
            &entries,
            ListingLayout::OnePerLine,
            &fshell_core::theme::Theme::default_theme(),
            style(40),
        );
        let expected = ["one:", "a.txt", "", "two:", "b.txt", "", "2 files · 3B", ""].join("\n");
        assert_eq!(out, expected);
    }

    #[test]
    fn a_tree_listing_heads_its_root_and_indents_each_entry_by_its_depth() {
        let entries = vec![
            record(&[
                ("directory", text(".")),
                ("name", text("alpha.txt")),
                ("type", text("file")),
                ("depth", Val::Int(0)),
                ("size", Val::Int(1024)),
            ]),
            record(&[
                ("directory", text(".")),
                ("name", text("one")),
                ("type", text("dir")),
                ("depth", Val::Int(0)),
                ("size", Val::Int(96)),
            ]),
            record(&[
                ("directory", text(".")),
                ("name", text("one/a.txt")),
                ("type", text("file")),
                ("depth", Val::Int(1)),
                ("size", Val::Int(8)),
            ]),
        ];
        let out = render_listing(
            &entries,
            ListingLayout::Tree,
            &fshell_core::theme::Theme::default_theme(),
            style(40),
        );
        let expected = [
            ".",
            "alpha.txt",
            "one/",
            "  one/a.txt",
            "",
            "1 directory · 2 files · 1.1K",
            "",
        ]
        .join("\n");
        assert_eq!(out, expected);
    }

    fn long_listing() -> Vec<Val> {
        vec![
            record(&[
                ("name", text("ARCHITECTURE.md")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(31130)),
                ("last_modified", text("Nov 22 23:50")),
                ("git_status", text("modified")),
            ]),
            record(&[
                ("name", text("BUILTINS.md")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(37376)),
                ("last_modified", text("Nov 23 00:04")),
                ("git_status", text("modified")),
            ]),
            record(&[
                ("name", text("CONFIGURATION.md")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(17920)),
                ("last_modified", text("Nov 22 13:41")),
                ("git_status", text("clean")),
            ]),
            record(&[
                ("name", text("crates")),
                ("type", text("dir")),
                ("permissions", text("rwxr-xr-x")),
                ("size", Val::Int(96)),
                ("last_modified", text("Nov 22 19:26")),
            ]),
            record(&[
                ("name", text("LATEST.md")),
                ("type", text("file")),
                ("permissions", text("rwxr-xr-x")),
                ("size", Val::Int(12)),
                ("last_modified", text("Nov 20 10:02")),
                ("is_symlink", Val::Bool(true)),
                ("target", text("ARCHITECTURE.md")),
            ]),
        ]
    }

    #[test]
    fn a_long_listing_writes_each_field_in_its_own_column() {
        let out = render_listing(
            &long_listing(),
            ListingLayout::Long,
            &fshell_core::theme::Theme::default_theme(),
            style(100),
        );
        let expected = [
            "-rw-r--r--  30.4K  Nov 22 23:50  .M  ARCHITECTURE.md",
            "-rw-r--r--  36.5K  Nov 23 00:04  .M  BUILTINS.md",
            "-rw-r--r--  17.5K  Nov 22 13:41      CONFIGURATION.md",
            "drwxr-xr-x    96B  Nov 22 19:26      crates",
            "lrwxr-xr-x    12B  Nov 20 10:02      LATEST.md -> ARCHITECTURE.md",
            "",
            "1 directory · 4 files · 84.5K",
            "",
        ]
        .join("\n");
        assert_eq!(out, expected);
    }

    #[test]
    fn a_long_listing_shows_ownership_in_aligned_columns() {
        let entries = vec![
            record(&[
                ("name", text("ARCHITECTURE.md")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(31130)),
                ("last_modified", text("Nov 22 23:50")),
                ("git_status", text("modified")),
                ("links", Val::Int(1)),
                ("owner", text("francesco")),
                ("group", text("staff")),
            ]),
            record(&[
                ("name", text("BUILTINS.md")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(37376)),
                ("last_modified", text("Nov 23 00:04")),
                ("git_status", text("modified")),
                ("links", Val::Int(1)),
                ("owner", text("francesco")),
                ("group", text("staff")),
            ]),
            record(&[
                ("name", text("CONFIGURATION.md")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(17920)),
                ("last_modified", text("Nov 22 13:41")),
                ("git_status", text("clean")),
                ("links", Val::Int(1)),
                ("owner", text("alice")),
                ("group", text("wheel")),
            ]),
            record(&[
                ("name", text("crates")),
                ("type", text("dir")),
                ("permissions", text("rwxr-xr-x")),
                ("size", Val::Int(96)),
                ("last_modified", text("Nov 22 19:26")),
                ("links", Val::Int(8)),
                ("owner", text("francesco")),
                ("group", text("staff")),
            ]),
            record(&[
                ("name", text("LATEST.md")),
                ("type", text("file")),
                ("permissions", text("rwxr-xr-x")),
                ("size", Val::Int(12)),
                ("last_modified", text("Nov 20 10:02")),
                ("is_symlink", Val::Bool(true)),
                ("target", text("ARCHITECTURE.md")),
                ("links", Val::Int(1)),
                ("owner", text("francesco")),
                ("group", text("staff")),
            ]),
        ];
        let out = render_listing(
            &entries,
            ListingLayout::Long,
            &fshell_core::theme::Theme::default_theme(),
            style(100),
        );
        let expected = [
            "-rw-r--r--  1  francesco  staff  30.4K  Nov 22 23:50  .M  ARCHITECTURE.md",
            "-rw-r--r--  1  francesco  staff  36.5K  Nov 23 00:04  .M  BUILTINS.md",
            "-rw-r--r--  1  alice      wheel  17.5K  Nov 22 13:41      CONFIGURATION.md",
            "drwxr-xr-x  8  francesco  staff    96B  Nov 22 19:26      crates",
            "lrwxr-xr-x  1  francesco  staff    12B  Nov 20 10:02      LATEST.md -> ARCHITECTURE.md",
            "",
            "1 directory · 4 files · 84.5K",
            "",
        ]
        .join("\n");
        assert_eq!(out, expected);
    }

    #[test]
    fn an_unreadable_owner_or_group_shows_a_question_mark() {
        let entries = vec![
            record(&[
                ("name", text("a")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(1024)),
                ("last_modified", text("Nov 22 23:50")),
                ("links", Val::Int(1)),
                ("owner", text("francesco")),
                ("group", text("staff")),
            ]),
            record(&[
                ("name", text("b")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(1024)),
                ("last_modified", text("Nov 22 23:50")),
                ("links", Val::Int(1)),
            ]),
        ];
        let out = render_listing(
            &entries,
            ListingLayout::Long,
            &fshell_core::theme::Theme::default_theme(),
            style(100),
        );
        let expected = [
            "-rw-r--r--  1  francesco  staff  1.0K  Nov 22 23:50  a",
            "-rw-r--r--  1  ?          ?      1.0K  Nov 22 23:50  b",
            "",
            "2 files · 2.0K",
            "",
        ]
        .join("\n");
        assert_eq!(out, expected);
    }

    #[test]
    fn a_long_listing_without_any_git_status_has_no_git_column() {
        let entries = vec![
            record(&[
                ("name", text("a")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(1024)),
                ("last_modified", text("Nov 22 23:50")),
            ]),
            record(&[
                ("name", text("b")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(1024)),
                ("last_modified", text("Nov 22 23:50")),
            ]),
        ];
        let out = render_listing(
            &entries,
            ListingLayout::Long,
            &fshell_core::theme::Theme::default_theme(),
            style(100),
        );
        let expected = [
            "-rw-r--r--  1.0K  Nov 22 23:50  a",
            "-rw-r--r--  1.0K  Nov 22 23:50  b",
            "",
            "2 files · 2.0K",
            "",
        ]
        .join("\n");
        assert_eq!(out, expected);
    }

    #[test]
    fn a_clean_entry_is_blank_beside_an_entry_that_changed() {
        let entries = vec![
            record(&[
                ("name", text("a")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(1024)),
                ("last_modified", text("Nov 22 23:50")),
                ("git_status", text("clean")),
            ]),
            record(&[
                ("name", text("b")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(1024)),
                ("last_modified", text("Nov 22 23:50")),
                ("git_status", text("modified")),
            ]),
        ];
        let out = render_listing(
            &entries,
            ListingLayout::Long,
            &fshell_core::theme::Theme::default_theme(),
            style(100),
        );
        let expected = [
            "-rw-r--r--  1.0K  Nov 22 23:50      a",
            "-rw-r--r--  1.0K  Nov 22 23:50  .M  b",
            "",
            "2 files · 2.0K",
            "",
        ]
        .join("\n");
        assert_eq!(out, expected);
    }

    #[test]
    fn a_listing_of_only_unremarkable_entries_has_no_git_column() {
        let entries = vec![
            record(&[
                ("name", text("a")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(1024)),
                ("last_modified", text("Nov 22 23:50")),
                ("git_status", text("clean")),
            ]),
            record(&[
                ("name", text("b")),
                ("type", text("file")),
                ("permissions", text("rw-r--r--")),
                ("size", Val::Int(1024)),
                ("last_modified", text("Nov 22 23:50")),
                ("git_status", text("ignored")),
            ]),
        ];
        let out = render_listing(
            &entries,
            ListingLayout::Long,
            &fshell_core::theme::Theme::default_theme(),
            style(100),
        );
        let expected = [
            "-rw-r--r--  1.0K  Nov 22 23:50  a",
            "-rw-r--r--  1.0K  Nov 22 23:50  b",
            "",
            "2 files · 2.0K",
            "",
        ]
        .join("\n");
        assert_eq!(out, expected);
    }

    #[test]
    fn a_datetime_is_written_with_the_tables_own_time_formatter() {
        let dt = chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("a valid timestamp");
        let expected = format_datetime_ls_style(&dt);
        let entries = vec![record(&[
            ("name", text("a")),
            ("type", text("file")),
            ("permissions", text("rw-r--r--")),
            ("size", Val::Int(1024)),
            ("last_modified", Val::DateTime(dt)),
        ])];
        let out = render_listing(
            &entries,
            ListingLayout::Long,
            &fshell_core::theme::Theme::default_theme(),
            style(100),
        );
        assert!(
            out.lines()
                .next()
                .is_some_and(|line| line.contains(&expected)),
            "{out:?}"
        );
    }

    fn parsed_pipeline(source: &str) -> fshell_core::Pipeline {
        let statements = fshell_core::Parser::new(source)
            .with_source(std::sync::Arc::new(fshell_core::span::SourceFile::eval(
                source,
            )))
            .parse_statements()
            .expect("a valid pipeline");
        assert_eq!(statements.len(), 1, "{source}");
        match statements[0].unpack() {
            fshell_core::Stmt::Expr(expression) => match expression.unpack() {
                fshell_core::Expr::Pipeline(pipeline) => pipeline.clone(),
                other => unreachable!("{source} is not a pipeline: {other:?}"),
            },
            other => unreachable!("{source} is not an expression: {other:?}"),
        }
    }

    /// A shell in which `ls` is registered as the one listing producer
    /// `listing_layout` reads.
    fn shell() -> Env {
        let env = Env::for_command();
        env.register_command(&LS, |_, _, _, _, _| Ok(()));
        env
    }

    static LS: CommandSpec = CommandSpec {
        name: "ls",
        aliases: &[],
        summary: "",
        description: "",
        signature: Signature::NONE,
        examples: &[],
        related: &[],
        contract: Contract {
            presentation: listing_form,
            ..Contract::NONE
        },
    };

    fn listing_form(words: &[Val]) -> Presentation {
        Presentation::Listing {
            one_per_line: words.iter().any(|word| word.to_text() == "-1"),
            tree: words.iter().any(|word| word.to_text() == "--tree"),
        }
    }

    fn layout_of(source: &str, env: &Env, permissions: bool) -> Option<ListingLayout> {
        let mut fields = vec![
            ("name", text("a")),
            ("type", text("file")),
            ("size", Val::Int(1)),
        ];
        if permissions {
            fields.push(("permissions", text("rw-r--r--")));
        }
        let rows = vec![record(&fields)];
        listing_layout(&parsed_pipeline(source), env, &rows)
    }

    #[test]
    fn the_stages_that_keep_a_listing_choose_its_form() {
        use ListingLayout::{Grid, Long, OnePerLine, Tree};

        let env = shell();
        let cases = [
            ("ls", false, Some(Grid)),
            ("ls | limit 5", false, Some(Grid)),
            ("ls | filter size > 0", false, Some(Grid)),
            ("ls | sort name", false, Some(Grid)),
            ("ls | sort size", false, Some(Long)),
            ("ls | map name", false, None),
            ("ls | mark foo", false, None),
            ("ls | count", false, None),
            ("ls | traverse friends", false, None),
            ("ls | @json", false, None),
            ("ls -1", false, Some(OnePerLine)),
            ("ls -1 | sort name", false, Some(OnePerLine)),
            ("ls -1 | sort size", false, Some(Long)),
            ("ls -1 | map name", false, None),
            ("ls --tree", false, Some(Tree)),
            ("ls --tree -1", false, Some(Tree)),
            ("ls --tree | limit 5", false, Some(Tree)),
            ("ls --tree | map name", false, None),
            ("ls -l", true, Some(Long)),
            ("ls -l | limit 5", true, Some(Long)),
            ("ls -1 -l", true, Some(Long)),
            ("ps | limit 5", false, None),
        ];
        for (source, permissions, expected) in cases {
            assert_eq!(
                layout_of(source, &env, permissions),
                expected,
                "{source} with permissions={permissions}"
            );
        }
    }

    #[test]
    fn a_command_that_declines_a_presentation_keeps_the_record_table() {
        let env = shell();
        let rows = vec![record(&[("name", text("a"))])];
        assert_eq!(
            listing_layout(&parsed_pipeline("ls | map name"), &env, &rows),
            None
        );
        let table = render_table_records(
            &rows,
            None,
            &fshell_core::theme::Theme::default_theme(),
            style(40),
        );
        assert!(table.starts_with('╭'), "{table}");
    }
}
