// Keep bytes until a blank line terminates the SSE event, including split UTF-8.
#[derive(Default)]
pub struct SseDecoder {
    line: Vec<u8>,
    data: Vec<u8>,
    cr: bool,
}

impl SseDecoder {
    pub fn push(&mut self, byte: u8) -> Option<Vec<u8>> {
        let cr = std::mem::replace(&mut self.cr, byte == b'\r');
        if cr && byte == b'\n' {
            return None;
        }
        if !matches!(byte, b'\r' | b'\n') {
            self.line.push(byte);
        } else if self.line.is_empty() {
            if self.data.pop().is_some() {
                return Some(std::mem::take(&mut self.data));
            }
        } else {
            if let Some(data) = self.line.strip_prefix(b"data:") {
                self.data
                    .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
                self.data.push(b'\n');
            } else if self.line == b"data" {
                self.data.push(b'\n');
            }
            self.line.clear();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn framing_ignores_comments_and_preserves_multiline_unicode() {
        let mut events = SseDecoder::default();
        let data = ": ping\r\ndata: {\r\ndata:\"text\":\"привет\"}\r\n\r\ndata: [DONE]\n\n";
        let result = data
            .bytes()
            .filter_map(|b| events.push(b))
            .collect::<Vec<_>>();
        assert_eq!(result, ["{\n\"text\":\"привет\"}".as_bytes(), b"[DONE]"]);
    }
}
