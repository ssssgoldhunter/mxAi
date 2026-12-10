use serde_json::Value;

pub enum Event {
    Data(Value),
    Done,
}

#[derive(Default)]
pub struct SseDecoder {
    bytes: Vec<u8>,
    data: Vec<u8>,
}

impl SseDecoder {
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Event>, &'static str> {
        self.bytes.extend_from_slice(chunk);
        let mut consumed = 0;
        let mut events = Vec::new();
        while let Some(end) = self.bytes[consumed..]
            .iter()
            .position(|&byte| byte == b'\n')
        {
            let line = &self.bytes[consumed..consumed + end];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() && !self.data.is_empty() {
                let event = if self.data == b"[DONE]" {
                    Event::Done
                } else {
                    Event::Data(
                        serde_json::from_slice(&self.data).map_err(|_| "SSE 帧包含无效 JSON")?,
                    )
                };
                events.push(event);
                self.data.clear();
            } else if let Some(data) = line.strip_prefix(b"data:") {
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                self.data
                    .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
            }
            consumed += end + 1;
        }
        self.bytes.drain(..consumed);
        if self.bytes.len() + self.data.len() > 8 * 1024 * 1024 {
            return Err("SSE 帧过大");
        }
        Ok(events)
    }
}
