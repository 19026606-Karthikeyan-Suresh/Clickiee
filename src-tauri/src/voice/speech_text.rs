//! Turns answer text (markdown, streamed) into sentences worth reading aloud.
//!
//! Code blocks, URLs, table rules and markdown symbols are dropped; list
//! items and headings become sentences; masked secrets are read as "hidden".
//! [`SpeechFeed`] cuts a growing answer at sentence ends outside code blocks,
//! so speech can start before the answer finishes, and stops after
//! [`MAX_SPOKEN`] characters.

use super::{MAX_SPOKEN, SPOKEN_TAIL};

/// What a masked secret is read as. Matches `services::privacy::MASK`.
const MASK: &str = "[REDACTED_SECRET]";

/// Markdown → plain, speakable text on one line.
pub fn speakable(markdown: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut fenced = false;
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || is_rule(trimmed) {
            continue;
        }
        let line = strip_prefix(trimmed);
        // Table rows read as comma-separated cells.
        let line = if line.contains('|') {
            line.split('|').map(str::trim).filter(|cell| !cell.is_empty()).collect::<Vec<_>>().join(", ")
        } else {
            line.to_owned()
        };
        let text = inline(&line);
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.chars().all(|c| !c.is_alphanumeric()) {
            continue;
        }
        let ends = text.ends_with(['.', '!', '?', ':', ';', ',']);
        parts.push(if ends { text } else { format!("{text}.") });
    }
    parts.join(" ")
}

/// Splits plain text after `.`, `!` or `?` followed by a space.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    for (i, c) in text.char_indices() {
        let next = bytes.get(i + 1).copied();
        if matches!(c, '.' | '!' | '?') && next.is_none_or(|b| b == b' ') {
            let sentence = text[start..=i].trim();
            if !sentence.is_empty() {
                out.push(sentence.to_owned());
            }
            start = i + 1;
        }
    }
    let rest = text[start..].trim();
    if !rest.is_empty() {
        out.push(rest.to_owned());
    }
    out
}

/// Feeds a streamed answer to the speaker a few sentences at a time.
#[derive(Debug, Default)]
pub struct SpeechFeed {
    /// Bytes of the raw answer already turned into speech.
    consumed: usize,
    /// Characters handed to the speaker so far.
    spoken: usize,
    capped: bool,
}

impl SpeechFeed {
    /// New complete sentences in `answer` (the whole text so far).
    pub fn push(&mut self, answer: &str) -> Vec<String> {
        match cut(answer, self.consumed) {
            Some(end) => self.take(answer, end),
            None => Vec::new(),
        }
    }

    /// Everything left once the answer is complete.
    pub fn finish(&mut self, answer: &str) -> Vec<String> {
        self.take(answer, answer.len())
    }

    fn take(&mut self, answer: &str, end: usize) -> Vec<String> {
        if self.capped || end <= self.consumed || !answer.is_char_boundary(self.consumed) || !answer.is_char_boundary(end) {
            return Vec::new();
        }
        let chunk = speakable(&answer[self.consumed..end]);
        self.consumed = end;
        let mut out = Vec::new();
        for sentence in sentences(&chunk) {
            let length = sentence.chars().count();
            if self.spoken + length > MAX_SPOKEN {
                self.capped = true;
                out.push(SPOKEN_TAIL.to_owned());
                break;
            }
            self.spoken += length;
            out.push(sentence);
        }
        out
    }
}

/// The last place after `from` where the answer can be cut: just after a
/// sentence end or a line break, and never inside a code block.
fn cut(answer: &str, from: usize) -> Option<usize> {
    let mut fenced = answer.get(..from)?.lines().filter(|line| is_fence(line)).count() % 2 == 1;
    let mut best = None;
    let mut position = from;
    for line in answer[from..].split_inclusive('\n') {
        let complete = line.ends_with('\n');
        if is_fence(line) && complete {
            fenced = !fenced;
        } else if !fenced {
            let mut end = None;
            if complete {
                end = Some(line.len());
            } else {
                for (i, c) in line.char_indices() {
                    if matches!(c, '.' | '!' | '?') && line.as_bytes().get(i + 1) == Some(&b' ') {
                        end = Some(i + 1);
                    }
                }
            }
            if let Some(end) = end {
                best = Some(position + end);
            }
        }
        if !fenced && complete {
            best = Some(position + line.len());
        }
        position += line.len();
    }
    best
}

fn is_fence(line: &str) -> bool {
    let line = line.trim();
    line.starts_with("```") || line.starts_with("~~~")
}

/// Horizontal rules and table separator rows.
fn is_rule(line: &str) -> bool {
    !line.is_empty()
        && line.chars().all(|c| matches!(c, '-' | '*' | '_' | '=' | '|' | ':' | ' '))
        && line.chars().filter(|c| matches!(c, '-' | '*' | '_' | '=')).count() >= 3
}

/// Drops heading, quote and list markers.
fn strip_prefix(line: &str) -> &str {
    let mut line = line.trim_start_matches(['#', '>']).trim_start();
    if let Some(rest) = line.strip_prefix(['-', '*', '+'])
        && rest.starts_with(' ')
    {
        line = rest.trim_start();
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits > 0
        && let Some(rest) = line[digits..].strip_prefix(['.', ')'])
        && rest.starts_with(' ')
    {
        line = rest.trim_start();
    }
    line
}

/// Links keep their text; images their alt text; URLs, code ticks and
/// emphasis marks go; masked secrets become "hidden".
fn inline(line: &str) -> String {
    let line = line.replace(MASK, "hidden");
    let mut out = String::with_capacity(line.len());
    let mut rest = line.as_str();
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|i| open + i) else { break };
        let Some(end) = rest[close..].find(')').map(|i| close + i) else { break };
        let label_start = if open > 0 && rest[..open].ends_with('!') { open - 1 } else { open };
        out.push_str(&rest[..label_start]);
        out.push_str(&rest[open + 1..close]);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    let words: Vec<String> = out
        .split_whitespace()
        .filter(|word| {
            let word = word.trim_start_matches(['(', '<', '"', '\'']);
            !(word.starts_with("http://") || word.starts_with("https://") || word.starts_with("www."))
        })
        .map(|word| {
            let word = word.replace(['`', '*'], "").replace("~~", "");
            word.trim_matches('_').to_owned()
        })
        .filter(|word| !word.is_empty())
        .collect();
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_becomes_plain_sentences() {
        let text = "## Steps\n1. Open **Format**\n2. Choose `Font`\n- Pick a _size_\n> Note: it saves.";
        assert_eq!(speakable(text), "Steps. Open Format. Choose Font. Pick a size. Note: it saves.");
    }

    #[test]
    fn code_blocks_rules_and_tables_rows_are_dropped() {
        let text = "Run this:\n```powershell\nGet-Item x\n```\n---\n| A | B |\n|---|---|\n| 1 | 2 |\nDone";
        assert_eq!(speakable(text), "Run this: A, B. 1, 2. Done.");
    }

    #[test]
    fn links_keep_their_text_and_urls_go() {
        let text = "See [the docs](https://x.test/a) or https://y.test now ![logo](a.png)";
        assert_eq!(speakable(text), "See the docs or now logo.");
    }

    #[test]
    fn masked_secrets_are_read_as_hidden() {
        assert_eq!(speakable("Your key is [REDACTED_SECRET]."), "Your key is hidden.");
    }

    #[test]
    fn identifiers_keep_inner_underscores() {
        assert_eq!(speakable("Set snake_case_name"), "Set snake_case_name.");
    }

    #[test]
    fn sentences_split_on_ends_followed_by_a_space() {
        assert_eq!(sentences("It costs 3.5 dollars. Really? Yes!"), ["It costs 3.5 dollars.", "Really?", "Yes!"]);
        assert_eq!(sentences("no end"), ["no end"]);
    }

    #[test]
    fn the_feed_waits_for_a_complete_sentence() {
        let mut feed = SpeechFeed::default();
        assert!(feed.push("Open the Fo").is_empty());
        assert_eq!(feed.push("Open the Format menu. Then cho"), ["Open the Format menu."]);
        assert_eq!(feed.push("Open the Format menu. Then choose Font.\n"), ["Then choose Font."]);
        assert!(feed.finish("Open the Format menu. Then choose Font.\n").is_empty());
    }

    #[test]
    fn the_feed_never_cuts_inside_a_code_block() {
        let mut feed = SpeechFeed::default();
        let partial = "Try this:\n```\nls. -la. x\n";
        assert_eq!(feed.push(partial), ["Try this:"]);
        let whole = "Try this:\n```\nls. -la. x\n```\nThat lists files. ";
        assert_eq!(feed.push(whole), ["That lists files."]);
    }

    #[test]
    fn finish_speaks_the_unfinished_tail() {
        let mut feed = SpeechFeed::default();
        assert!(feed.push("Almost there").is_empty());
        assert_eq!(feed.finish("Almost there"), ["Almost there."]);
    }

    #[test]
    fn long_answers_stop_with_a_pointer_to_the_screen() {
        let mut feed = SpeechFeed::default();
        let answer = "This sentence has some words in it. ".repeat(80);
        let spoken = feed.finish(&answer);
        assert_eq!(spoken.last().unwrap(), SPOKEN_TAIL);
        let total: usize = spoken[..spoken.len() - 1].iter().map(|s| s.chars().count()).sum();
        assert!(total <= MAX_SPOKEN);
        assert!(feed.finish(&answer).is_empty());
    }

    #[test]
    fn multibyte_text_is_cut_on_char_boundaries() {
        let mut feed = SpeechFeed::default();
        assert_eq!(feed.push("Café ouvert. Ensuite é"), ["Café ouvert."]);
        assert_eq!(feed.finish("Café ouvert. Ensuite été"), ["Ensuite été."]);
    }
}
