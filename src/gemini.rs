use std::io::{BufRead, BufReader, Read};

use serde_json::{json, Value};

pub trait Translator {
    fn translate_stream(
        &self,
        text: &str,
        on_chunk: &mut dyn FnMut(&str),
    ) -> Result<String, String>;

    /// Translate several texts at once, returning exactly one
    /// translation per input text, in the same order. Providers may
    /// combine the texts into a single request; the default issues
    /// one request per text and fails the whole batch on the first
    /// error (the caller then falls back to per-text requests, where
    /// the failure is isolated to the text that caused it).
    fn translate_batch(&self, texts: &[&str]) -> Result<Vec<String>, String> {
        texts
            .iter()
            .map(|text| self.translate_stream(text, &mut |_| {}))
            .collect()
    }
}

/// A block whose text is at most this many characters may share one
/// API request with its neighbours. A short block's request time is
/// dominated by per-request latency (TTFT) rather than generation,
/// so merging short blocks removes whole request round-trips; a
/// longer block generates long enough to keep its own request.
pub const SMALL_BLOCK_MAX_CHARS: usize = 120;

/// A batch holds at most this many blocks, so one batch's generation
/// time stays comparable to a single medium block's request and
/// several batches can still run in parallel under
/// MAX_PARALLEL_TRANSLATIONS. Together with SMALL_BLOCK_MAX_CHARS
/// this also bounds a batch's source text (currently 480 characters
/// at most), so no separate character cap is needed.
pub const BATCH_MAX_BLOCKS: usize = 4;

/// One unit of translation work: a single block on its own request,
/// or a run of consecutive small blocks sharing one request. The
/// indices are block indices in reading order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranslationJob {
    Single(usize),
    Batch(Vec<usize>),
}

/// Group consecutive small blocks into batches. A large block always
/// gets its own job and breaks a run of small ones; a small block
/// with no small neighbour stays a Single job, so batching only ever
/// merges blocks that actually have company. A block whose text
/// contains the batch framing marker (`<<<`) is never batched: the
/// marker string inside a section could make the model restructure
/// its answer, and a mis-split answer must never be shown — such a
/// block keeps its own request, where no framing exists to collide
/// with.
pub fn plan_translation_jobs(texts: &[String]) -> Vec<TranslationJob> {
    fn flush(run: &mut Vec<usize>, jobs: &mut Vec<TranslationJob>) {
        match run.len() {
            0 => {}
            1 => jobs.push(TranslationJob::Single(run[0])),
            _ => jobs.push(TranslationJob::Batch(run.clone())),
        }
        run.clear();
    }

    let mut jobs = Vec::new();
    let mut run: Vec<usize> = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        let batchable = text.chars().count() <= SMALL_BLOCK_MAX_CHARS && !text.contains("<<<");
        if !batchable {
            flush(&mut run, &mut jobs);
            jobs.push(TranslationJob::Single(index));
            continue;
        }
        if run.len() >= BATCH_MAX_BLOCKS {
            flush(&mut run, &mut jobs);
        }
        run.push(index);
    }
    flush(&mut run, &mut jobs);
    jobs
}

/// Marker line introducing section `n` (1-based) of a batch request
/// and of its response. The splitter treats any response it cannot
/// map back exactly onto the requested sections as a failure, so a
/// malformed answer degrades to per-block requests instead of
/// showing wrong text; and plan_translation_jobs never batches a
/// block whose own text contains the marker string, so the framing
/// cannot collide with the content.
pub fn batch_marker(n: usize) -> String {
    format!("<<<{n}>>>")
}

/// The section number of a marker line, or None when the line is not
/// exactly a canonical marker (only the spelling `batch_marker`
/// produces counts).
fn marker_number(line: &str) -> Option<usize> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix("<<<")?.strip_suffix(">>>")?;
    let n: usize = inner.parse().ok()?;
    if batch_marker(n) == trimmed {
        Some(n)
    } else {
        None
    }
}

/// Join blocks into one batch request text: each block preceded by
/// its marker line.
pub fn join_batch_text(texts: &[&str]) -> String {
    let mut joined = String::new();
    for (i, text) in texts.iter().enumerate() {
        if i > 0 {
            joined.push('\n');
        }
        joined.push_str(&batch_marker(i + 1));
        joined.push('\n');
        joined.push_str(text);
    }
    joined
}

/// The system instruction for a batch: the base output-only rule, the
/// section format the model must mirror, and one compactness target
/// for the batch as a whole, derived from the summed block lengths
/// the same way a single block's target is derived from its own.
pub fn batch_system_instruction_for(texts: &[&str]) -> String {
    let total: usize = texts.iter().map(|t| t.chars().count()).sum();
    let target = concise_target_chars(total);
    format!(
        "{SYSTEM_INSTRUCTION} The text is divided into numbered sections, each introduced by a marker line such as <<<1>>>. Translate every section into Japanese and output the translations in exactly the same format: the same marker lines in the same order, each followed by that section's translation, and nothing else. Keep the translations compact: aim for at most about {target} characters in total."
    )
}

pub fn build_batch_request_body(texts: &[&str]) -> Value {
    json!({
        "systemInstruction": {
            "parts": [{ "text": batch_system_instruction_for(texts) }]
        },
        "contents": [
            {
                "parts": [{ "text": join_batch_text(texts) }]
            }
        ]
    })
}

/// Split a batch response back into one translation per section.
/// Returns None unless the response carries exactly the markers for
/// sections 1..=expected, in order, each followed by a non-empty
/// translation: a response that cannot be mapped back cleanly must
/// never be shown, so anything else (a missing, duplicated or
/// out-of-order marker, text before the first marker, an empty
/// section) is a failure the caller falls back from.
pub fn split_batch_response(response: &str, expected: usize) -> Option<Vec<String>> {
    if expected == 0 {
        return None;
    }
    let mut sections: Vec<Vec<String>> = Vec::new();
    let mut current: Option<Vec<String>> = None;
    let mut markers_seen = 0usize;
    for line in response.lines() {
        if let Some(n) = marker_number(line) {
            // Markers must arrive strictly in order 1, 2, 3, ...:
            // the only acceptable marker is the (markers_seen + 1)-th.
            // Anything else is a deviation from the format.
            markers_seen += 1;
            if n != markers_seen {
                return None;
            }
            if let Some(done) = current.take() {
                sections.push(done);
            }
            current = Some(Vec::new());
        } else if let Some(lines) = &mut current {
            lines.push(line.to_string());
        } else if !line.trim().is_empty() {
            return None;
        }
    }
    if let Some(done) = current.take() {
        sections.push(done);
    }
    if sections.len() != expected {
        return None;
    }
    let mut out = Vec::with_capacity(expected);
    for lines in &sections {
        let text = lines.join("\n").trim().to_string();
        if text.is_empty() {
            return None;
        }
        out.push(text);
    }
    Some(out)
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

impl GeminiTranslator {
    /// POST one request body and stream the response text out through
    /// `on_chunk`, returning the assembled text. Shared by the
    /// single-block and batch paths so both get the same request
    /// shape and error surfacing (a status error carries the response
    /// body). What an empty assembled text means is each caller's own
    /// decision, so it is not judged here.
    fn post_stream(&self, body: &Value, on_chunk: &mut dyn FnMut(&str)) -> Result<String, String> {
        if self.api_key.is_empty() {
            return Err("APIキーが未設定です".into());
        }
        let base = self.base_url.trim_end_matches('/');
        let url = format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
            base, self.model
        );
        let body = body.to_string();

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
        Ok(full)
    }
}

impl Translator for GeminiTranslator {
    fn translate_stream(
        &self,
        text: &str,
        on_chunk: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        let full = self.post_stream(&build_request_body(text), on_chunk)?;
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

    fn translate_batch(&self, texts: &[&str]) -> Result<Vec<String>, String> {
        if texts.len() < 2 {
            // Nothing to combine; keep the single-request behaviour
            // (including its empty-response error) for a lone text.
            return texts
                .iter()
                .map(|text| self.translate_stream(text, &mut |_| {}))
                .collect();
        }
        let full = self.post_stream(&build_batch_request_body(texts), &mut |_| {})?;
        if full.trim().is_empty() {
            // Same empty-response error as the single-block path (a
            // safety block answers with no text at all), so the log
            // names the real cause instead of a split failure.
            return Err("Gemini API returned no translation text (empty response)".to_string());
        }
        // An unsplittable response is an error, never a partial
        // result: the caller falls back to per-block requests.
        split_batch_response(&full, texts.len()).ok_or_else(|| {
            format!(
                "Gemini batch response could not be split into {} translations",
                texts.len()
            )
        })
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

    fn texts(sizes: &[usize]) -> Vec<String> {
        sizes.iter().map(|&n| "x".repeat(n)).collect()
    }

    #[test]
    fn plan_jobs_keeps_large_blocks_single() {
        let jobs = plan_translation_jobs(&texts(&[300, 41, 285]));
        assert_eq!(
            jobs,
            vec![
                TranslationJob::Single(0),
                TranslationJob::Single(1),
                TranslationJob::Single(2),
            ]
        );
    }

    #[test]
    fn plan_jobs_batches_consecutive_small_blocks() {
        let jobs = plan_translation_jobs(&texts(&[41, 30, 285, 50, 60]));
        assert_eq!(
            jobs,
            vec![
                TranslationJob::Batch(vec![0, 1]),
                TranslationJob::Single(2),
                TranslationJob::Batch(vec![3, 4]),
            ]
        );
    }

    #[test]
    fn plan_jobs_threshold_is_inclusive() {
        // Exactly at the limit a block is still small; one char over
        // and it keeps its own request (and breaks the run).
        let jobs = plan_translation_jobs(&texts(&[120, 120, 121, 120]));
        assert_eq!(
            jobs,
            vec![
                TranslationJob::Batch(vec![0, 1]),
                TranslationJob::Single(2),
                TranslationJob::Single(3),
            ]
        );
    }

    #[test]
    fn plan_jobs_caps_batch_size() {
        // Six small blocks: the block-count cap splits them 4 + 2.
        let jobs = plan_translation_jobs(&texts(&[10, 10, 10, 10, 10, 10]));
        assert_eq!(
            jobs,
            vec![
                TranslationJob::Batch(vec![0, 1, 2, 3]),
                TranslationJob::Batch(vec![4, 5]),
            ]
        );
        // Five blocks just under the small limit: the cap splits them
        // 4 + 1, and the leftover lone small block degrades to Single.
        // (4 blocks x 120 chars also bounds a batch's total source
        // text to 480 chars; there is no separate character cap.)
        let jobs = plan_translation_jobs(&texts(&[100, 100, 100, 100, 100]));
        assert_eq!(
            jobs,
            vec![
                TranslationJob::Batch(vec![0, 1, 2, 3]),
                TranslationJob::Single(4),
            ]
        );
    }

    #[test]
    fn plan_jobs_never_batches_text_containing_the_marker() {
        // A block carrying the framing string keeps its own request
        // and breaks the run, like a large block does.
        let input: Vec<String> = vec![
            "short one".to_string(),
            "type <<<2>>> to continue".to_string(),
            "another short".to_string(),
            "and one more".to_string(),
        ];
        assert_eq!(
            plan_translation_jobs(&input),
            vec![
                TranslationJob::Single(0),
                TranslationJob::Single(1),
                TranslationJob::Batch(vec![2, 3]),
            ]
        );
    }

    #[test]
    fn plan_jobs_handles_empty_and_single_inputs() {
        assert_eq!(plan_translation_jobs(&[]), vec![]);
        assert_eq!(
            plan_translation_jobs(&texts(&[10])),
            vec![TranslationJob::Single(0)]
        );
        assert_eq!(
            plan_translation_jobs(&texts(&[999])),
            vec![TranslationJob::Single(0)]
        );
    }

    #[test]
    fn join_batch_text_marks_each_section() {
        assert_eq!(
            join_batch_text(&["Hello", "World"]),
            "<<<1>>>\nHello\n<<<2>>>\nWorld"
        );
        assert_eq!(join_batch_text(&["Only"]), "<<<1>>>\nOnly");
        assert_eq!(join_batch_text(&[]), "");
    }

    #[test]
    fn build_batch_request_body_has_expected_shape() {
        let v = build_batch_request_body(&["Hello", "World"]);
        let system = v
            .pointer("/systemInstruction/parts/0/text")
            .and_then(|t| t.as_str())
            .unwrap();
        assert!(system.starts_with(SYSTEM_INSTRUCTION));
        assert!(system.contains("<<<1>>>"));
        // 10 source chars in total -> compactness target 12.
        assert!(system.contains("at most about 12 characters in total"));
        assert_eq!(
            v.pointer("/contents/0/parts/0/text")
                .and_then(|t| t.as_str())
                .unwrap(),
            "<<<1>>>\nHello\n<<<2>>>\nWorld"
        );
        assert!(v.get("generationConfig").is_none());
    }

    #[test]
    fn split_batch_response_roundtrips_a_wellformed_response() {
        let response = "<<<1>>>\nこんにちは\n<<<2>>>\n世界\n";
        assert_eq!(
            split_batch_response(response, 2),
            Some(vec!["こんにちは".to_string(), "世界".to_string()])
        );
    }

    #[test]
    fn split_batch_response_keeps_multiline_sections_together() {
        let response = "<<<1>>>\n一行目\n二行目\n<<<2>>>\n次の訳";
        assert_eq!(
            split_batch_response(response, 2),
            Some(vec!["一行目\n二行目".to_string(), "次の訳".to_string()])
        );
    }

    #[test]
    fn split_batch_response_tolerates_crlf_and_surrounding_blank_lines() {
        let response = "\r\n<<<1>>>\r\n訳文\r\n<<<2>>>\r\nもう一つ\r\n";
        assert_eq!(
            split_batch_response(response, 2),
            Some(vec!["訳文".to_string(), "もう一つ".to_string()])
        );
    }

    #[test]
    fn split_batch_response_rejects_unmappable_responses() {
        // Missing second section.
        assert_eq!(split_batch_response("<<<1>>>\n訳だけ", 2), None);
        // Out-of-order markers.
        assert_eq!(
            split_batch_response("<<<2>>>\n先に二つ目\n<<<1>>>\n一つ目", 2),
            None
        );
        // Duplicated marker.
        assert_eq!(
            split_batch_response("<<<1>>>\n一つ目\n<<<1>>>\nもう一度", 2),
            None
        );
        // A marker repeated after its section was already closed.
        assert_eq!(
            split_batch_response("<<<1>>>\n一\n<<<2>>>\n二\n<<<2>>>\n二の続き", 2),
            None
        );
        // A skipped section number.
        assert_eq!(split_batch_response("<<<1>>>\n一\n<<<3>>>\n三", 3), None);
        // Extra section beyond the expected count.
        assert_eq!(
            split_batch_response("<<<1>>>\n一\n<<<2>>>\n二\n<<<3>>>\n三", 2),
            None
        );
        // Preamble before the first marker.
        assert_eq!(
            split_batch_response("はい、翻訳です。\n<<<1>>>\n一\n<<<2>>>\n二", 2),
            None
        );
        // An empty section.
        assert_eq!(split_batch_response("<<<1>>>\n\n<<<2>>>\n二", 2), None);
        // No markers at all / empty response / zero expected.
        assert_eq!(split_batch_response("ただの文章", 2), None);
        assert_eq!(split_batch_response("", 2), None);
        assert_eq!(split_batch_response("<<<1>>>\n一", 0), None);
    }

    #[test]
    fn marker_number_accepts_only_the_canonical_spelling() {
        assert_eq!(marker_number("<<<1>>>"), Some(1));
        assert_eq!(marker_number("  <<<12>>>  "), Some(12));
        assert_eq!(marker_number("<<<01>>>"), None);
        assert_eq!(marker_number("<<< 1 >>>"), None);
        assert_eq!(marker_number("<<1>>"), None);
        assert_eq!(marker_number("<<<x>>>"), None);
        assert_eq!(marker_number("text <<<1>>>"), None);
    }

    #[test]
    fn default_batch_translates_each_text_separately() {
        let t = MockTranslator;
        let out = t.translate_batch(&["one", "two"]).unwrap();
        assert_eq!(
            out,
            vec![
                "これはテスト用の翻訳です。".to_string(),
                "これはテスト用の翻訳です。".to_string()
            ]
        );
    }

    #[test]
    fn gemini_batch_without_key_is_an_error() {
        let t = GeminiTranslator::new(String::new(), "m".into());
        assert_eq!(
            t.translate_batch(&["one", "two"]),
            Err("APIキーが未設定です".to_string())
        );
        assert_eq!(
            t.translate_batch(&["one"]),
            Err("APIキーが未設定です".to_string())
        );
    }
}
