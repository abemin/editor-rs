//! Highlighted ranges (Mark All) that follow the text as it is edited.

use crate::buffer::EditBatch;
use std::ops::Range;

/// Moves marks through one batch of edits. A mark that an edit touches
/// is removed; marks before or after an edit keep marking the same text.
pub fn shift_marks(marks: &mut Vec<Range<usize>>, batch: &EditBatch) {
    marks.retain_mut(|mark| {
        let mut delta: isize = 0;
        for edit in &batch.0 {
            if edit.range.end <= mark.start {
                delta += edit.text.chars().count() as isize - edit.range.len() as isize;
            } else if edit.range.start >= mark.end {
                break;
            } else {
                return false;
            }
        }
        mark.start = mark.start.saturating_add_signed(delta);
        mark.end = mark.end.saturating_add_signed(delta);
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Edit;

    fn batch(edits: &[(Range<usize>, &str)]) -> EditBatch {
        EditBatch(
            edits
                .iter()
                .map(|(range, text)| Edit {
                    range: range.clone(),
                    text: text.to_string(),
                })
                .collect(),
        )
    }

    #[test]
    fn marks_after_an_insert_move_with_the_text() {
        let mut marks = vec![2..4, 10..12];
        shift_marks(&mut marks, &batch(&[(5..5, "xyz")]));
        assert_eq!(marks, vec![2..4, 13..15]);
    }

    #[test]
    fn marks_after_a_delete_move_back() {
        let mut marks = vec![0..1, 8..10];
        shift_marks(&mut marks, &batch(&[(3..6, "")]));
        assert_eq!(marks, vec![0..1, 5..7]);
    }

    #[test]
    fn an_edit_inside_or_overlapping_a_mark_removes_it() {
        let mut marks = vec![2..6, 8..10, 12..14];
        shift_marks(&mut marks, &batch(&[(3..4, "Q"), (9..13, "")]));
        assert!(marks.is_empty(), "{marks:?}");
    }

    #[test]
    fn edits_touching_only_the_edges_keep_the_mark() {
        let mut marks = vec![4..6];
        shift_marks(&mut marks, &batch(&[(2..4, "z"), (6..6, "!")]));
        assert_eq!(marks, vec![3..5]);
    }

    #[test]
    fn several_edits_in_one_batch_add_up() {
        let mut marks = vec![20..22];
        shift_marks(
            &mut marks,
            &batch(&[(0..0, "ab"), (5..8, ""), (10..10, "c")]),
        );
        assert_eq!(marks, vec![20..22]);
    }
}
