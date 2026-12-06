/*
 * Copyright (C) Canonical, Ltd.
 *
 * This program is free software; you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation; version 3.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <http://www.gnu.org/licenses/>.
 *
 */

use std::collections::VecDeque;

/// Maximum retained normalized display tail per stream (8 KiB).
pub const LIVE_OUTPUT_TAIL_MAX_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
enum EscapeState {
    Normal,
    Esc,
    Csi(String),
}

/// Stateful per-stream display normalizer for ephemeral live CLI output previews.
///
/// Handles split multi-byte UTF-8 sequences across `read()` calls, `\r\n` vs. standalone `\r`
/// progress rewinds, `\b` (`\x08`) spinner updates, ANSI CSI sequences (including Multipass
/// `AnimatedSpinner`'s `\x1B[2K\x1B[0A\x1B[0E`), and enforces an 8 KiB cap on the retained
/// normalized display tail.
#[derive(Debug, Clone)]
pub struct LiveStreamNormalizer {
    max_bytes: usize,
    completed_lines: VecDeque<String>,
    completed_bytes: usize,
    current_line: String,
    utf8_pending: Vec<u8>,
    esc_state: EscapeState,
    pending_cr: bool,
}

impl Default for LiveStreamNormalizer {
    fn default() -> Self {
        Self::new(LIVE_OUTPUT_TAIL_MAX_BYTES)
    }
}

impl LiveStreamNormalizer {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes: max_bytes.max(1),
            completed_lines: VecDeque::new(),
            completed_bytes: 0,
            current_line: String::new(),
            utf8_pending: Vec::new(),
            esc_state: EscapeState::Normal,
            pending_cr: false,
        }
    }

    pub fn clear(&mut self) {
        self.completed_lines.clear();
        self.completed_bytes = 0;
        self.current_line.clear();
        self.utf8_pending.clear();
        self.esc_state = EscapeState::Normal;
        self.pending_cr = false;
    }

    pub fn push_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut combined;
        let mut slice: &[u8] = if self.utf8_pending.is_empty() {
            bytes
        } else {
            combined = Vec::with_capacity(self.utf8_pending.len() + bytes.len());
            combined.extend_from_slice(&self.utf8_pending);
            combined.extend_from_slice(bytes);
            self.utf8_pending.clear();
            &combined
        };

        while !slice.is_empty() {
            match std::str::from_utf8(slice) {
                Ok(valid) => {
                    self.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        // SAFETY: `from_utf8` verified `..valid_up_to` is valid UTF-8.
                        let valid = std::str::from_utf8(&slice[..valid_up_to]).unwrap_or("");
                        self.push_str(valid);
                    }
                    match err.error_len() {
                        Some(invalid_len) => {
                            self.push_char('\u{FFFD}');
                            slice = &slice[valid_up_to + invalid_len..];
                        }
                        None => {
                            // Incomplete trailing multi-byte sequence (1..=3 bytes): buffer it
                            // until the next `read()` call delivers the remaining bytes.
                            self.utf8_pending.extend_from_slice(&slice[valid_up_to..]);
                            break;
                        }
                    }
                }
            }
        }
        self.enforce_cap();
    }

    fn push_str(&mut self, s: &str) {
        for ch in s.chars() {
            self.push_char(ch);
        }
    }

    fn push_char(&mut self, ch: char) {
        if self.pending_cr {
            self.pending_cr = false;
            if ch == '\n' {
                self.commit_line();
                return;
            }
            // Standalone `\r` rewinds the current display line before rendering the next token.
            self.current_line.clear();
        }

        match &mut self.esc_state {
            EscapeState::Normal => match ch {
                '\x1B' => self.esc_state = EscapeState::Esc,
                '\r' => self.pending_cr = true,
                '\n' => self.commit_line(),
                '\x08' => {
                    self.current_line.pop();
                }
                c if c.is_control() && c != '\t' => {}
                c => self.current_line.push(c),
            },
            EscapeState::Esc => {
                if ch == '[' {
                    self.esc_state = EscapeState::Csi(String::new());
                } else {
                    self.esc_state = EscapeState::Normal;
                }
            }
            EscapeState::Csi(params) => {
                let code = ch as u32;
                if (0x40..=0x7E).contains(&code) {
                    let should_clear = matches!(ch, 'G' | 'E')
                        || (ch == 'K' && (params.is_empty() || params == "2" || params == "0"));
                    self.esc_state = EscapeState::Normal;
                    if should_clear {
                        self.current_line.clear();
                    }
                } else if params.len() < 32 {
                    params.push(ch);
                } else {
                    self.esc_state = EscapeState::Normal;
                }
            }
        }
    }

    fn commit_line(&mut self) {
        let mut line = std::mem::take(&mut self.current_line);
        line.push('\n');
        self.completed_bytes += line.len();
        self.completed_lines.push_back(line);
    }

    fn enforce_cap(&mut self) {
        while self.completed_bytes + self.current_line.len() > self.max_bytes {
            if let Some(oldest) = self.completed_lines.pop_front() {
                self.completed_bytes = self.completed_bytes.saturating_sub(oldest.len());
            } else {
                // Single current line alone exceeds `max_bytes`: trim front on a UTF-8 char boundary.
                let excess = self.current_line.len().saturating_sub(self.max_bytes);
                if excess == 0 {
                    break;
                }
                let mut cut = excess;
                while cut < self.current_line.len() && !self.current_line.is_char_boundary(cut) {
                    cut += 1;
                }
                self.current_line.drain(..cut);
                break;
            }
        }
    }

    pub fn render(&self) -> String {
        let mut out = String::with_capacity(self.completed_bytes + self.current_line.len());
        for line in &self.completed_lines {
            out.push_str(line);
        }
        out.push_str(&self.current_line);
        out
    }
}

/// Shared, bounded in-memory display tail for the active mutation command's `stdout` and `stderr`.
#[derive(Debug, Default)]
pub struct LiveCommandOutput {
    stdout: LiveStreamNormalizer,
    stderr: LiveStreamNormalizer,
}

impl LiveCommandOutput {
    pub fn new() -> Self {
        Self {
            stdout: LiveStreamNormalizer::new(LIVE_OUTPUT_TAIL_MAX_BYTES),
            stderr: LiveStreamNormalizer::new(LIVE_OUTPUT_TAIL_MAX_BYTES),
        }
    }

    pub fn clear(&mut self) {
        self.stdout.clear();
        self.stderr.clear();
    }

    pub fn push_stdout(&mut self, bytes: &[u8]) {
        self.stdout.push_bytes(bytes);
    }

    pub fn push_stderr(&mut self, bytes: &[u8]) {
        self.stderr.push_bytes(bytes);
    }

    pub fn snapshot(&self) -> (String, String) {
        (self.stdout.render(), self.stderr.render())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animated_spinner_and_backspaces_produce_clean_text() {
        let mut norm = LiveStreamNormalizer::default();
        // Real AnimatedSpinner sequence from src/client/cli/cmd/animated_spinner.cpp.
        norm.push_bytes(b"\x1B[2K\x1B[0A\x1B[0ELaunching pbt-vm1 \x08|");
        norm.push_bytes(b"\x08/\x08-\x08\\\x08 ");
        norm.push_bytes(b"\x1B[2K\x1B[0A\x1B[0ELaunched: pbt-vm1\n");
        assert_eq!(norm.render(), "Launched: pbt-vm1\n");
    }

    #[test]
    fn crlf_and_standalone_cr_progress_overwrite() {
        let mut norm = LiveStreamNormalizer::default();
        norm.push_bytes(
            b"Retrieving image: 10%\rRetrieving image: 55%\rRetrieving image: 100%\r\n",
        );
        norm.push_bytes(b"Preparing image\r\nDone");
        assert_eq!(
            norm.render(),
            "Retrieving image: 100%\nPreparing image\nDone"
        );
    }

    #[test]
    fn split_multibyte_utf8_across_reads_decodes_losslessly() {
        let mut norm = LiveStreamNormalizer::default();
        // "✓ résumé 🚀" split right in the middle of 3-byte and 4-byte UTF-8 sequences.
        let full = "✓ résumé 🚀\n".as_bytes();
        norm.push_bytes(&full[..2]);
        norm.push_bytes(&full[2..6]);
        norm.push_bytes(&full[6..11]);
        norm.push_bytes(&full[11..]);
        assert_eq!(norm.render(), "✓ résumé 🚀\n");
    }

    #[test]
    fn retained_tail_caps_at_8_kib_on_boundaries() {
        let mut norm = LiveStreamNormalizer::default();
        let line = "abcdefghij".repeat(10); // 100 bytes + '\n' = 101 bytes
        for i in 0..200 {
            norm.push_bytes(format!("{i:04}:{line}\n").as_bytes());
        }
        let rendered = norm.render();
        assert!(rendered.len() <= LIVE_OUTPUT_TAIL_MAX_BYTES);
        assert!(rendered.contains("0199:"));
        assert!(!rendered.contains("0000:"));
    }
}
