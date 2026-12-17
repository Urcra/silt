//! What a program run in a pseudo-terminal expects of the terminal.

/// A program asking where the cursor is, and the answer: the top left.
const CURSOR_ASKED: &[u8] = b"\x1b[6n";
pub(crate) const CURSOR_AT: &[u8] = b"\x1b[1;1R";

/// Spots a program asking where the cursor is. Windows' console asks first,
/// and shows nothing of the program until answered, as a terminal would.
#[derive(Default)]
pub(crate) struct CursorQuestions {
    /// The end of the last read, should a question be split across two.
    carried: Vec<u8>,
}

impl CursorQuestions {
    /// Whether `chunk`, read after what came before, asks for an answer.
    pub(crate) fn asked(&mut self, chunk: &[u8]) -> bool {
        self.carried.extend_from_slice(chunk);
        let asked = self.carried.windows(CURSOR_ASKED.len()).any(|window| window == CURSOR_ASKED);
        if asked {
            self.carried.clear();
        }
        self.carried.drain(..self.carried.len().saturating_sub(CURSOR_ASKED.len() - 1));
        asked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_spotted_once_even_split_across_reads() {
        let mut questions = CursorQuestions::default();
        assert!(!questions.asked(b"hello \x1b["));
        assert!(questions.asked(b"6n world"));
        assert!(!questions.asked(b" more"), "answered once");
        assert!(questions.asked(b"\x1b[6n"));
    }
}
