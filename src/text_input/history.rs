//! 多行脚本的有界撤销和重做。

use std::{collections::VecDeque, ops::Range};

use gpui::SharedString;

use super::EditSnapshot;

const MAX_EDITS: usize = 200;
const HISTORY_BYTES: usize = 512 * 1024;

struct Edit {
    start: usize,
    removed: String,
    inserted: String,
    before: Range<usize>,
    after: Range<usize>,
    reversed_before: bool,
    reversed_after: bool,
}

impl Edit {
    fn bytes(&self) -> usize {
        self.removed.len() + self.inserted.len()
    }
}

#[derive(Default)]
pub(super) struct History {
    past: VecDeque<Edit>,
    future: Vec<Edit>,
    bytes: usize,
}

impl History {
    pub(super) fn record(
        &mut self,
        before: EditSnapshot,
        after: &str,
        selection: Range<usize>,
        reversed: bool,
    ) {
        if before.content.as_ref() == after {
            return;
        }
        let common_prefix: usize = before
            .content
            .chars()
            .zip(after.chars())
            .take_while(|(a, b)| a == b)
            .map(|(ch, _)| ch.len_utf8())
            .sum();
        let before_tail = &before.content[common_prefix..];
        let after_tail = &after[common_prefix..];
        let common_suffix: usize = before_tail
            .chars()
            .rev()
            .zip(after_tail.chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(ch, _)| ch.len_utf8())
            .sum();
        let edit = Edit {
            start: common_prefix,
            removed: before_tail[..before_tail.len() - common_suffix].to_owned(),
            inserted: after_tail[..after_tail.len() - common_suffix].to_owned(),
            before: before.selection,
            after: selection,
            reversed_before: before.reversed,
            reversed_after: reversed,
        };
        self.future.clear();
        let size = edit.bytes();
        if size > HISTORY_BYTES {
            self.past.clear();
            self.bytes = 0;
            return;
        }
        while self.bytes + size > HISTORY_BYTES || self.past.len() >= MAX_EDITS {
            let Some(old) = self.past.pop_front() else {
                break;
            };
            self.bytes -= old.bytes();
        }
        self.bytes += size;
        self.past.push_back(edit);
    }

    pub(super) fn apply(
        &mut self,
        current: &str,
        undo: bool,
    ) -> Option<(SharedString, Range<usize>, bool)> {
        let edit = if undo {
            self.past.pop_back()
        } else {
            self.future.pop()
        }?;
        let (length, replacement, selection, reversed) = if undo {
            (
                edit.inserted.len(),
                &edit.removed,
                edit.before.clone(),
                edit.reversed_before,
            )
        } else {
            (
                edit.removed.len(),
                &edit.inserted,
                edit.after.clone(),
                edit.reversed_after,
            )
        };
        let mut next = current.to_owned();
        next.replace_range(edit.start..edit.start + length, replacement);
        if undo {
            self.bytes -= edit.bytes();
            self.future.push(edit);
        } else {
            self.bytes += edit.bytes();
            self.past.push_back(edit);
        }
        Some((next.into(), selection, reversed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_edits_restore_selection_and_new_edits_clear_redo() {
        let mut history = History::default();
        history.record(
            EditSnapshot {
                content: "甲🙂\n乙".into(),
                selection: 3..7,
                reversed: true,
            },
            "甲你好\n乙",
            9..9,
            false,
        );
        let (before, selection, reversed) = history.apply("甲你好\n乙", true).unwrap();
        assert_eq!(before.as_ref(), "甲🙂\n乙");
        assert_eq!(selection, 3..7);
        assert!(reversed);

        let (after, selection, reversed) = history.apply(&before, false).unwrap();
        assert_eq!(after.as_ref(), "甲你好\n乙");
        assert_eq!(selection, 9..9);
        assert!(!reversed);

        history.apply(&after, true).unwrap();
        history.record(
            EditSnapshot {
                content: before,
                selection: 3..7,
                reversed: true,
            },
            "甲新\n乙",
            6..6,
            false,
        );
        assert!(history.apply("甲新\n乙", false).is_none());
        assert_eq!(
            history.apply("甲新\n乙", true).unwrap().0.as_ref(),
            "甲🙂\n乙"
        );
    }
}
