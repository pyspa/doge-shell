//! Choose source brace alternatives before splitting each one on IFS.

use crate::parser::expansion::{first_brace_list, unescape_glob_metacharacters};
use crate::shell::field_split::{
    ExpandedSegment, IfsSpec, PatternKind, SplitField, split_segments,
};

type Position = (usize, usize);

/// Keep expansions opaque to brace syntax. In particular, a value may contain
/// commas, produce several fields, or preserve an explicitly quoted empty.
/// Reusing its segments also means a substitution runs only once.
pub(super) fn split_argument_fields(
    segments: &[ExpandedSegment],
    ifs: &IfsSpec,
) -> Vec<SplitField> {
    if !segments.iter().any(|s| {
        matches!(s.pattern_kind, PatternKind::Source { brace: true, .. }) && s.pattern.contains('{')
    }) {
        return split_segments(segments, ifs);
    }
    // Even a plain literal between two expansions can supply the comma.
    let chars = segments
        .iter()
        .enumerate()
        .filter(|(_, s)| matches!(s.pattern_kind, PatternKind::Source { .. }))
        .flat_map(|(i, s)| s.pattern.char_indices().map(move |(j, c)| ((i, j), c)));
    let Some((open, commas, close)) = first_brace_list(chars) else {
        return split_segments(segments, ifs);
    };

    let mut fields = Vec::new();
    let mut left = open;
    for right in commas.into_iter().chain([close]) {
        let mut choice = Vec::new();
        append_range(&mut choice, segments, (0, 0), open);
        append_range(&mut choice, segments, (left.0, left.1 + 1), right);
        append_range(
            &mut choice,
            segments,
            (close.0, close.1 + 1),
            (segments.len(), 0),
        );
        fields.extend(split_argument_fields(&choice, ifs));
        left = right;
    }
    fields
}

/// Only unquoted source segments can be cut by a brace delimiter. Copy
/// intervening segments intact, including empty quotes and positional
/// argument boundaries. An empty piece of source contributes no field.
fn append_range(
    out: &mut Vec<ExpandedSegment>,
    segments: &[ExpandedSegment],
    start: Position,
    end: Position,
) {
    for (i, segment) in segments.iter().enumerate().take(end.0 + 1).skip(start.0) {
        if (i != start.0 || start.1 == 0) && i != end.0 {
            out.push(segment.clone());
            continue;
        }
        let from = if i == start.0 { start.1 } else { 0 };
        let to = if i == end.0 {
            end.1
        } else {
            segment.pattern.len()
        };
        let pattern = &segment.pattern[from..to];
        if !pattern.is_empty() {
            out.push(ExpandedSegment::protected(
                unescape_glob_metacharacters(pattern),
                pattern.to_owned(),
                segment.pattern_kind,
                false,
            ));
        }
    }
}
