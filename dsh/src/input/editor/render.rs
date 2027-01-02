//! Writing the input line into the caller's frame buffer: the plain and
//! syntax-coloured paths (`print`/`write_colored_ranges_to`), the inline
//! completion suffix (`print_candidates`) and the colour accessors the REPL reads
//! back. Nothing here flushes -- see `print`'s note.
use super::*;

impl Input {
    /// Write the input line (and any ghost suffix) into `out`.
    ///
    /// `out` is the caller's frame buffer, not the terminal: it must not be
    /// flushed here. The redraw writes the clear sequence, the prompt mark, this
    /// line, the hint and the cursor restore into one buffer so the terminal sees
    /// a single atomic frame; flushing mid-way would split it across writes.
    pub fn print<W: Write>(&self, out: &mut W, ghost_suffix: Option<&str>) {
        self.print_with_suffix(
            out,
            ghost_suffix.map(|text| (text, self.config.ghost_color)),
        );
    }

    pub(crate) fn print_with_suffix(&self, out: &mut impl Write, suffix: Option<(&str, Color)>) {
        if let Some(color_ranges) = &self.color_ranges {
            // Write colored segments directly to reduce allocation
            self.write_colored_ranges_to(out, color_ranges).ok();
        } else {
            for (i, line) in self.as_str().split('\n').enumerate() {
                if i > 0 {
                    out.write_all(b"\r\n").ok();
                }
                out.write_fmt(format_args!("{}", line.with(self.config.fg_color)))
                    .ok();
            }
        }

        if let Some((text, color)) = suffix {
            write_suffix(out, text, color);
        }
    }

    /// Write colored string from color ranges directly to writer
    /// Note: color_ranges must be sorted by start position (ensured by compute_color_ranges)
    fn write_colored_ranges_to<W: Write>(
        &self,
        writer: &mut W,
        color_ranges: &[(usize, usize, ColorType)],
    ) -> std::io::Result<()> {
        use crossterm::style::Stylize;

        let input_str = self.as_str();
        let mut last_end = 0;

        // color_ranges is already sorted by start position in compute_color_ranges
        let mut ranges = color_ranges.iter().copied().peekable();
        while let Some((start, mut end, color_type)) = ranges.next() {
            if start < last_end || start >= end || input_str.get(start..end).is_none() {
                continue;
            }
            // Plain spaces have no foreground ink. Keep one ANSI run across
            // adjacent arguments, never across a newline or a history match.
            while color_type == ColorType::Argument
                && let Some(&(next, stop, ColorType::Argument)) = ranges.peek()
                && next < stop
                && input_str.get(next..stop).is_some()
                && input_str
                    .get(end..next)
                    .is_some_and(|gap| gap.bytes().all(|b| b == b' '))
            {
                end = stop;
                ranges.next();
            }
            let Some(colored_text) = input_str.get(start..end) else {
                continue;
            };
            // Add any uncolored text before this range
            if start > last_end {
                let prefix = &input_str[last_end..start];
                for (i, line) in prefix.split('\n').enumerate() {
                    if i > 0 {
                        write!(writer, "\r\n")?;
                    }
                    write!(writer, "{}", line.with(self.config.fg_color))?;
                }
            }

            // Add the colored text for this range
            let color = match color_type {
                ColorType::CommandExists => self.config.command_exists_color,
                ColorType::CommandNotExists => self.config.command_not_exists_color,
                ColorType::Argument => self.config.argument_color,
                ColorType::Variable => self.config.variable_color,
                ColorType::Assignment => self.config.assignment_color,
                ColorType::SingleQuote => self.config.single_quote_color,
                ColorType::DoubleQuote => self.config.double_quote_color,
                ColorType::Redirect => self.config.redirect_color,
                ColorType::Operator => self.config.operator_color,
                ColorType::Pipe => self.config.pipe_color,
                ColorType::Background => self.config.background_color,
                ColorType::ProcSubst => self.config.proc_subst_color,
                ColorType::Error => self.config.error_color,
                ColorType::ValidPath => self.config.valid_path_color,
                ColorType::HistoryMatch => self.config.history_match_fg_color,
            };

            for (i, line) in colored_text.split('\n').enumerate() {
                if i > 0 {
                    write!(writer, "\r\n")?;
                }
                if matches!(color_type, ColorType::HistoryMatch) {
                    write!(
                        writer,
                        "{}",
                        line.with(color).on(self.config.history_match_bg_color)
                    )?;
                } else {
                    write!(writer, "{}", line.with(color))?;
                }
            }

            // Update the last processed position
            last_end = end;
        }

        // Add any remaining uncolored text after the last range
        if last_end < input_str.len() {
            let suffix = &input_str[last_end..];
            for (i, line) in suffix.split('\n').enumerate() {
                if i > 0 {
                    write!(writer, "\r\n")?;
                }
                write!(writer, "{}", line.with(self.config.fg_color))?;
            }
        }

        Ok(())
    }

    pub fn fg_color(&self) -> Color {
        self.config.fg_color
    }

    pub fn command_exists_color(&self) -> Color {
        self.config.command_exists_color
    }

    pub fn command_not_exists_color(&self) -> Color {
        self.config.command_not_exists_color
    }

    pub fn argument_color(&self) -> Color {
        self.config.argument_color
    }

    pub fn completion_color(&self) -> Color {
        self.config.completion_color
    }

    pub fn ghost_color(&self) -> Color {
        self.config.ghost_color
    }

    /// Append the inline completion candidate to the caller's frame buffer.
    /// Like [`Input::print`], this must not flush — see that method's note.
    pub fn print_candidates<W: Write>(&mut self, out: &mut W, completion: String) {
        let current_byte = self.byte_index();
        let is_end = current_byte == self.input.len();

        write_suffix(out, &completion, self.config.completion_color);

        if !is_end {
            let tmp = &self.input[current_byte..];
            out.write_fmt(format_args!("{}", tmp.with(self.config.fg_color)))
                .ok();
        }
    }

    pub fn split_current_pos(&self) -> Option<(&str, &str)> {
        let current_byte = self.byte_index();
        if current_byte == self.input.len() {
            None
        } else {
            let pre = &self.input[..current_byte];
            let post = &self.input[current_byte..];
            Some((pre, post))
        }
    }
}

fn write_suffix(out: &mut impl Write, suffix: &str, color: Color) {
    for (i, line) in suffix.split('\n').enumerate() {
        if i > 0 {
            out.write_all(b"\r\n").ok();
        }
        write!(out, "{}", line.with(color)).ok();
    }
}

#[test]
fn stability_color_ranges() {
    use crossterm::style::Stylize;
    let mut input = Input::new(InputConfig::default());
    input.reset("a日🐕".into());
    let expected = format!(
        "{}{}",
        "a".with(input.config.error_color),
        "日🐕".with(input.config.fg_color)
    );
    for invalid in [(0, 1), (0, 4), (4, 1), (2, 4), (1, 3), (9, 10), (4, 4)] {
        let mut buf = Vec::new();
        input
            .write_colored_ranges_to(
                &mut buf,
                &[
                    (0, 1, ColorType::Error),
                    (invalid.0, invalid.1, ColorType::Argument),
                ],
            )
            .unwrap();
        assert_eq!(buf, expected.as_bytes());
    }
}

#[test]
fn contiguous_argument_colors_share_one_run_but_keep_line_breaks() {
    let mut input = Input::new(InputConfig::default());
    input.reset("ab  cd\nef".into());
    let mut buf = Vec::new();
    input
        .write_colored_ranges_to(
            &mut buf,
            &[
                (0, 2, ColorType::Argument),
                (4, 6, ColorType::Argument),
                (7, 9, ColorType::Argument),
            ],
        )
        .unwrap();
    let rendered = String::from_utf8(buf).unwrap();
    assert!(rendered.contains("ab  cd"));
    assert!(rendered.contains("\r\n"));
    assert!(rendered.contains("ef"));
}
