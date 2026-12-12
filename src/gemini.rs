use std::io::{BufRead, BufReader, Read};

use serde_json::{json, Value};

pub trait Translator {
    fn translate_stream(
        &self,
        text: &str,
        on_chunk: &mut dyn FnMut(&str),
    ) -> Result<String, String>;
}

/// Maximum number of blocks translated in parallel in one session.
/// The session spawns at most this many worker threads, and the shared
/// HTTP agent keeps up to this many idle connections per host so a
/// burst of block requests reuses connections instead of paying a
/// fresh TCP+TLS setup (~41 ms) for every block.
pub const MAX_PARALLEL_TRANSLATIONS: usize = 10;

pub struct GeminiTranslator {
    pub api_key: String,
    pub model: String,
    pub base_url: String,
    /// One shared agent for the translator's whole lifetime. Sharing it
    /// across threads keeps a single connection pool (ureq::Agent is
    /// Send + Sync and its clones share the pool), so sequential and
    /// parallel block requests reuse connections. The free `ureq::post`
    /// helper would build a throwaway agent — and a throwaway pool —
    /// on every call.
    agent: ureq::Agent,
}

impl GeminiTranslator {
    pub fn new(api_key: String, model: String) -> Self {
        let agent = ureq::AgentBuilder::new()
            .max_idle_connections_per_host(MAX_PARALLEL_TRANSLATIONS)
            .build();
        Self {
            api_key,
            model,
            base_url: "https://generativelanguage.googleapis.com".to_string(),
            agent,
        }
    }
}

pub const SYSTEM_INSTRUCTION: &str = "You are a translator. Translate the user's English text into Japanese. Output only the Japanese translation. No explanation, no alternatives, no romaji.";

/// Character budget for a compact translation: about 1.2x the source's
/// character count, rounded up. Japanese renderings of English prose
/// naturally land near the source length; the budget asks the model to
/// prefer concise phrasing so the result fits the space the English
/// occupied, without dropping meaning.
pub fn concise_target_chars(source_chars: usize) -> usize {
    ((source_chars as u64 * 6 + 4) / 5) as usize
}

/// The system instruction for one block: the base output-only rule plus
/// a concrete compactness target derived from that block's own length.
pub fn system_instruction_for(text: &str) -> String {
    let target = concise_target_chars(text.chars().count());
    format!(
        "{SYSTEM_INSTRUCTION} Keep the translation compact: aim for at most about {target} characters. Prefer concise phrasing and natural abbreviation where it does not change the meaning."
    )
}

pub fn build_request_body(text: &str) -> Value {
    json!({
        "systemInstruction": {
            "parts": [{ "text": system_instruction_for(text) }]
        },
        "contents": [
            {
                "parts": [{ "text": text }]
            }
        ]
    })
}

pub fn format_api_error(code: u16, body: &str) -> String {
    let body = body.trim();
    if body.is_empty() {
        format!("Gemini API error: HTTP {}", code)
    } else {
        let truncated: String = body.chars().take(500).collect();
        format!("Gemini API error: HTTP {}: {}", code, truncated)
    }
}

pub fn parse_sse_chunk_line(line: &str) -> Option<String> {
    let payload = line.strip_prefix("data:").unwrap_or(line).trim();
    if payload.is_empty() || payload == "[DONE]" {
        return None;
    }
    let value: Value = serde_json::from_str(payload).ok()?;
    let mut text = String::new();
    if let Some(parts) = value
        .pointer("/candidates/0/content/parts")
        .and_then(|p| p.as_array())
    {
        for part in parts {
            if let Some(t) = part.get("text").and_then(|t| t.as_str()) {
                text.push_str(t);
            }
        }
    }
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

impl Translator for GeminiTranslator {
    fn translate_stream(
        &self,
        text: &str,
        on_chunk: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        if self.api_key.is_empty() {
            return Err("APIキーが未設定です".into());
        }
        let base = self.base_url.trim_end_matches('/');
        let url = format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
            base, self.model
        );
        let body = build_request_body(text).to_string();

        let response = self
            .agent
            .post(&url)
            .timeout(std::time::Duration::from_secs(60))
            .set("x-goog-api-key", &self.api_key)
            .set("Content-Type", "application/json")
            .send_string(&body);

        let reader = match response {
            Ok(r) => r.into_reader(),
            Err(ureq::Error::Status(code, resp)) => {
                let mut body = String::new();
                let _ = resp.into_reader().take(4096).read_to_string(&mut body);
                return Err(format_api_error(code, &body));
            }
            Err(ureq::Error::Transport(e)) => return Err(e.to_string()),
        };

        let mut reader = BufReader::new(reader);
        let mut line = String::new();
        let mut full = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            if let Some(delta) = parse_sse_chunk_line(&line) {
                full.push_str(&delta);
                on_chunk(&delta);
            }
        }
        if full.trim().is_empty() {
            // A stream can complete without any transport error while
            // carrying no text at all (a safety block answers with
            // promptFeedback only). Returning Ok("") would make the
            // caller treat the block as translated and paint nothing
            // over the already-covered English, so an empty result is
            // an error and flows through the failure path instead.
            return Err("Gemini API returned no translation text (empty response)".to_string());
        }
        Ok(full)
    }
}

pub struct MockTranslator;

/// Deliberately long Japanese used by the verification harness: a block
/// whose source carries the marker phrase gets a translation far too
/// long for its rectangle, so the fit rule's shrink / sideways /
/// downward stages actually trigger on screen.
pub const MOCK_LONG_TEXT: &str = "これは検証のために用意された、わざと長く書かれた翻訳文です。元の英語の段落よりもはるかに多くの文字数があり、そのままの大きさでは元の範囲の中に収まりきりません。文字を段階的に小さくしてもなお収まらない場合には、窓を横方向へ広げることで全体を表示できるはずです。この文章は、その挙動を確認するためだけに存在します。意味のある情報は含まれていませんが、長さだけは十分に確保されています。";

impl Translator for MockTranslator {
    fn translate_stream(
        &self,
        text: &str,
        on_chunk: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        let text = if text.contains("intentionally wordy") {
            MOCK_LONG_TEXT
        } else {
            "これはテスト用の翻訳です。"
        };
        on_chunk(text);
        Ok(text.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_request_body_has_expected_shape() {
        let v = build_request_body("Hello there");
        let system = v
            .pointer("/systemInstruction/parts/0/text")
            .and_then(|t| t.as_str())
            .unwrap();
        assert!(system.contains("Japanese"));
        // The base output-only rule leads, unweakened; the per-block
        // compactness target follows it.
        assert!(system.starts_with(SYSTEM_INSTRUCTION));
        assert!(system.contains("at most about 14 characters"));
        assert_eq!(
            v.pointer("/contents/0/parts/0/text")
                .and_then(|t| t.as_str())
                .unwrap(),
            "Hello there"
        );
        assert!(v.get("generationConfig").is_none());
    }

    #[test]
    fn concise_target_is_about_one_point_two_times_the_source() {
        assert_eq!(concise_target_chars(0), 0);
        assert_eq!(concise_target_chars(1), 2);
        assert_eq!(concise_target_chars(5), 6);
        assert_eq!(concise_target_chars(10), 12);
        assert_eq!(concise_target_chars(11), 14); // 13.2 rounds up
        assert_eq!(concise_target_chars(100), 120);
        assert_eq!(concise_target_chars(101), 122); // 121.2 rounds up
    }

    #[test]
    fn system_instruction_keeps_output_only_rule_and_adds_target() {
        let instruction = system_instruction_for("1234567890");
        assert!(instruction.starts_with(SYSTEM_INSTRUCTION));
        assert!(instruction.contains("Output only the Japanese translation"));
        assert!(instruction.contains("at most about 12 characters"));
    }

    #[test]
    fn format_api_error_includes_body_and_truncates() {
        assert_eq!(format_api_error(400, ""), "Gemini API error: HTTP 400");
        assert_eq!(
            format_api_error(400, "  bad request "),
            "Gemini API error: HTTP 400: bad request"
        );
        let long = "x".repeat(600);
        assert_eq!(
            format_api_error(500, &long),
            format!("Gemini API error: HTTP 500: {}", "x".repeat(500))
        );
    }

    #[test]
    fn parse_sse_chunk_line_extracts_text() {
        let line = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"こんにちは\"}],\"role\":\"model\"}}]}";
        assert_eq!(parse_sse_chunk_line(line).as_deref(), Some("こんにちは"));
    }

    #[test]
    fn parse_sse_chunk_line_concatenates_parts() {
        let line = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"こん\"},{\"text\":\"にちは\"}]}}]}";
        assert_eq!(parse_sse_chunk_line(line).as_deref(), Some("こんにちは"));
    }

    #[test]
    fn parse_sse_chunk_line_returns_none_for_empty_or_missing_candidates() {
        assert_eq!(parse_sse_chunk_line(""), None);
        assert_eq!(parse_sse_chunk_line("   "), None);
        assert_eq!(parse_sse_chunk_line("data: [DONE]"), None);
        assert_eq!(
            parse_sse_chunk_line("data: {\"promptFeedback\":{\"blockReason\":\"OTHER\"}}"),
            None
        );
        assert_eq!(parse_sse_chunk_line("event: message"), None);
    }

    #[test]
    fn parallel_cap_is_ten() {
        // The approved performance change: up from 4. The worker-thread
        // count in the session and the agent's per-host idle pool both
        // derive from this constant.
        assert_eq!(MAX_PARALLEL_TRANSLATIONS, 10);
    }

    #[test]
    fn new_sets_default_base_url() {
        let t = GeminiTranslator::new("k".into(), "m".into());
        assert_eq!(t.base_url, "https://generativelanguage.googleapis.com");
        assert_eq!(t.api_key, "k");
        assert_eq!(t.model, "m");
    }

    #[test]
    fn empty_api_key_is_an_error() {
        let t = GeminiTranslator::new(String::new(), "m".into());
        assert_eq!(
            t.translate_stream("hi", &mut |_| {}),
            Err("APIキーが未設定です".to_string())
        );
    }

    #[test]
    fn mock_translator_emits_single_chunk() {
        let t = MockTranslator;
        let mut chunks: Vec<String> = Vec::new();
        let full = t
            .translate_stream("hello", &mut |c| chunks.push(c.to_string()))
            .unwrap();
        assert_eq!(full, "これはテスト用の翻訳です。");
        assert_eq!(chunks, vec!["これはテスト用の翻訳です。".to_string()]);
    }

    #[test]
    fn mock_translator_returns_long_text_for_the_wordy_marker() {
        let t = MockTranslator;
        let full = t
            .translate_stream("This paragraph is intentionally wordy.", &mut |_| {})
            .unwrap();
        assert_eq!(full, MOCK_LONG_TEXT);
        // Long enough to overflow a typical block even at the fit floor.
        assert!(full.chars().count() > 150);
    }
}
