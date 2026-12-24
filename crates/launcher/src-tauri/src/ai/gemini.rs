//! Direct Gemini streaming client (no proxy). Builds a `streamGenerateContent`
//! request from the chat history, an optional system instruction, and an
//! optional inline PNG screenshot, then forwards each decoded text chunk to a
//! caller-supplied callback.

use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};

use super::ChatMessage;

pub(super) const GEMINI_ENDPOINT: &str = "https://generativelanguage.googleapis.com/v1beta/models";
const MAX_STREAM_BYTES: usize = 2 * 1024 * 1024;
const MAX_OUTPUT_TOKENS: u32 = 4_096;
/// How much of a refused request's body is read for Google's reason.
const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;
/// How much of a provider's own error text is shown to the user.
pub(super) const MAX_ERROR_MESSAGE_CHARS: usize = 300;

/// The Gemini API key. The model is resolved separately by `resolve_model`: the
/// one chosen in Settings, then the legacy `config.toml` value, then the default.
#[derive(Debug)]
pub(super) struct GeminiConfig {
    pub api_key: String,
}

#[derive(Default, Deserialize)]
struct LauncherConfig {
    #[serde(default)]
    api: ApiConfig,
}

#[derive(Default, Deserialize)]
struct ApiConfig {
    #[serde(default)]
    gemini: FileGeminiConfig,
}

#[derive(Default, Deserialize)]
struct FileGeminiConfig {
    #[serde(default, alias = "key")]
    api_key: String,
    #[serde(default)]
    model: String,
}

/// A request content part: either text or inline base64 image data. Serialized
/// untagged so each variant maps directly onto Gemini's `parts[]` schema.
#[derive(Serialize)]
#[serde(untagged)]
enum Part {
    Text { text: String },
    InlineData { inline_data: InlineData },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InlineData {
    mime_type: String,
    data: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GeminiRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    system_instruction: Option<SystemInstruction>,
    contents: Vec<Content>,
    generation_config: GenerationConfig,
}

#[derive(Serialize)]
struct SystemInstruction {
    parts: Vec<Part>,
}

#[derive(Serialize)]
struct Content {
    role: &'static str,
    parts: Vec<Part>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GenerationConfig {
    max_output_tokens: u32,
}

#[derive(Deserialize)]
struct GeminiResponse {
    #[serde(default)]
    candidates: Vec<Candidate>,
    #[serde(default, rename = "promptFeedback")]
    prompt_feedback: Option<PromptFeedback>,
}

#[derive(Deserialize)]
struct Candidate {
    // A candidate carrying only `finishReason` (safety block, token limit) has
    // no `content`. Making it required meant the frame failed to deserialize
    // and was discarded as "unparseable", so a blocked prompt surfaced as the
    // generic "Empty response from API." with no hint of why.
    #[serde(default)]
    content: CandidateContent,
    #[serde(default, rename = "finishReason")]
    finish_reason: Option<String>,
}

#[derive(Deserialize, Default)]
struct PromptFeedback {
    #[serde(rename = "blockReason")]
    block_reason: Option<String>,
}

#[derive(Deserialize, Default)]
struct CandidateContent {
    #[serde(default)]
    parts: Vec<ResponsePart>,
}

#[derive(Deserialize)]
struct ResponsePart {
    text: Option<String>,
}

/// The model used when neither Settings nor the legacy file names one. Older
/// Flash models are closed to newly created keys.
const DEFAULT_MODEL: &str = "gemini-3.6-flash";

/// Load the Gemini API key. It prefers OS secret storage (set via Settings),
/// falling back to a legacy `config.toml` next to the executable, so that file
/// is optional.
pub(super) fn load_config() -> Result<GeminiConfig, String> {
    let api_key = crate::secrets::gemini_key()
        .or_else(|| file_key(program_dir().as_deref()))
        .ok_or_else(|| "Gemini API key is not set. Add it in Settings.".to_owned())?;
    Ok(GeminiConfig { api_key })
}

/// The key in the legacy `config.toml` in `dir`, trimmed; a blank one is none.
fn file_key(dir: Option<&std::path::Path>) -> Option<String> {
    let file = read_config_file(dir);
    let key = file.api.gemini.api_key.trim();
    (!key.is_empty()).then(|| key.to_owned())
}

/// The model named in the legacy `config.toml` in `dir`, trimmed, or `""`.
/// Read on its own so a missing key never hides it.
pub(super) fn file_model(dir: Option<&std::path::Path>) -> String {
    read_config_file(dir).api.gemini.model.trim().to_owned()
}

/// The model a request names: the Settings choice, else the legacy file's,
/// else the default. Blank values count as no choice.
pub(crate) fn resolve_model(settings_model: &str, file_model: &str) -> String {
    [settings_model.trim(), file_model.trim()]
        .into_iter()
        .find(|model| !model.is_empty())
        .unwrap_or(DEFAULT_MODEL)
        .to_owned()
}

/// The folder of the running executable, which holds the legacy `config.toml`.
pub(super) fn program_dir() -> Option<std::path::PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
}

/// Read the legacy `config.toml` in `dir`, if present. Missing or malformed
/// files (which could leak the key in a parse error) yield defaults.
fn read_config_file(dir: Option<&std::path::Path>) -> LauncherConfig {
    dir.map(|dir| dir.join("config.toml"))
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|source| toml::from_str(&source).ok())
        .unwrap_or_default()
}

/// Map a chat message role onto a Gemini content role (`user` / `model`).
fn gemini_role(role: &str) -> &'static str {
    match role {
        "assistant" | "model" => "model",
        _ => "user",
    }
}

/// Build the request body: one content per chat turn, the screenshot attached to
/// the most recent user turn, and the system prompt when there is one.
fn build_request(
    messages: &[ChatMessage],
    system_prompt: &str,
    screenshot: Option<String>,
) -> GeminiRequest {
    let mut contents: Vec<Content> = messages
        .iter()
        .map(|message| Content {
            role: gemini_role(&message.role),
            parts: vec![Part::Text {
                text: message.content.clone(),
            }],
        })
        .collect();

    if let Some(data) = screenshot
        && let Some(last_user) = contents
            .iter_mut()
            .rev()
            .find(|content| content.role == "user")
    {
        last_user.parts.push(Part::InlineData {
            inline_data: InlineData {
                mime_type: "image/png".to_owned(),
                data,
            },
        });
    }

    let system_instruction = if system_prompt.trim().is_empty() {
        None
    } else {
        Some(SystemInstruction {
            parts: vec![Part::Text {
                text: system_prompt.to_owned(),
            }],
        })
    };

    GeminiRequest {
        system_instruction,
        contents,
        generation_config: GenerationConfig {
            max_output_tokens: MAX_OUTPUT_TOKENS,
        },
    }
}

/// Where a request goes and how long it may take.
struct Target<'a> {
    endpoint: &'a str,
    /// The longest wait for any byte of the response, reset by each one.
    read: Duration,
    /// The longest the whole request may take, however steadily it streams.
    total: Duration,
}

/// Stream a Gemini response from `endpoint`, passing each complete Gemini text
/// chunk to `on_chunk`.
///
/// `screenshot` is a base64-encoded PNG attached to the most recent user turn.
pub(super) async fn stream<F>(
    endpoint: &str,
    messages: &[ChatMessage],
    system_prompt: &str,
    screenshot: Option<String>,
    model: &str,
    api_key: &str,
    on_chunk: F,
) -> Result<(), String>
where
    F: FnMut(String) -> Result<(), String>,
{
    let target = Target {
        endpoint,
        read: super::GEMINI_READ_TIMEOUT,
        total: super::REQUEST_TOTAL_TIMEOUT,
    };
    stream_to(
        &target,
        messages,
        system_prompt,
        screenshot,
        model,
        api_key,
        on_chunk,
    )
    .await
}

/// `stream`, sent to `target`.
async fn stream_to<F>(
    target: &Target<'_>,
    messages: &[ChatMessage],
    system_prompt: &str,
    screenshot: Option<String>,
    model: &str,
    api_key: &str,
    mut on_chunk: F,
) -> Result<(), String>
where
    F: FnMut(String) -> Result<(), String>,
{
    if messages
        .iter()
        .all(|message| message.content.trim().is_empty())
    {
        return Err("Question cannot be empty.".to_owned());
    }
    validate_model(model)?;

    let request = build_request(messages, system_prompt, screenshot);
    let url = format!("{}/{model}:streamGenerateContent?alt=sse", target.endpoint);
    // An idle limit, restarted by every byte, under a total cap: a single
    // total deadline cut answers that were still streaming.
    let client = reqwest::Client::builder()
        .read_timeout(target.read)
        .timeout(target.total)
        .build()
        .map_err(|error| format!("failed to create HTTP client: {error}"))?;
    let response = client
        .post(url)
        .header("x-goog-api-key", api_key)
        .header("content-type", "application/json")
        .json(&request)
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                super::TIMED_OUT.to_owned()
            } else {
                format!("Network error: {error}")
            }
        })?;

    let status = response.status();
    if !status.is_success() {
        let body = read_error_body(response).await;
        return Err(http_error_message(status.as_u16(), &body, api_key));
    }

    let mut stream = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut total_bytes = 0usize;
    let mut received_text = false;

    while let Some(result) = stream.next().await {
        let bytes = result.map_err(|error| {
            if error.is_timeout() {
                super::TIMED_OUT.to_owned()
            } else {
                format!("Stream error: {error}")
            }
        })?;
        total_bytes = total_bytes
            .checked_add(bytes.len())
            .ok_or_else(|| "Response too large. Stream aborted.".to_owned())?;
        if total_bytes > MAX_STREAM_BYTES {
            return Err("Response too large. Stream aborted.".to_owned());
        }
        buffer.extend_from_slice(&bytes);
        process_sse_lines(&mut buffer, &mut received_text, &mut on_chunk)?;
    }

    if !buffer.is_empty() {
        buffer.push(b'\n');
        process_sse_lines(&mut buffer, &mut received_text, &mut on_chunk)?;
    }

    if received_text {
        Ok(())
    } else {
        Err("Empty response from API.".to_owned())
    }
}

/// Read at most `MAX_ERROR_BODY_BYTES` of a refused response, stopping early
/// instead of draining the whole stream. A read error ends it with what arrived.
async fn read_error_body(response: reqwest::Response) -> String {
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    while let Some(Ok(bytes)) = stream.next().await {
        body.extend_from_slice(&bytes);
        if body.len() >= MAX_ERROR_BODY_BYTES {
            break;
        }
    }
    body.truncate(MAX_ERROR_BODY_BYTES);
    String::from_utf8_lossy(&body).into_owned()
}

/// What a refused request tells the user: the status, Google's own reason when
/// the body carries one (the key blanked out, cut to a readable length), then
/// what to do about it.
fn http_error_message(status: u16, body: &str, api_key: &str) -> String {
    let mut out = format!("Gemini refused the request (HTTP {status})");
    let message = stream_error_message(body)
        .map(|message| {
            let message = if api_key.is_empty() {
                message
            } else {
                message.replace(api_key, "[key]")
            };
            message
                .trim()
                .chars()
                .take(MAX_ERROR_MESSAGE_CHARS)
                .collect::<String>()
        })
        .filter(|message| !message.is_empty());
    if let Some(message) = message {
        out.push_str(": ");
        out.push_str(&message);
    }
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    let hint = match status {
        400 | 404 => {
            Some("If this model isn't available for your key, choose another in Settings.")
        }
        401 | 403 => Some("Check the Gemini key in Settings."),
        429 => Some("Rate limited. Try again later."),
        500..=599 => Some("Gemini is having trouble. Try again."),
        _ => None,
    };
    if let Some(hint) = hint {
        out.push(' ');
        out.push_str(hint);
    }
    out
}

pub(crate) fn validate_model(model: &str) -> Result<(), String> {
    if model.is_empty()
        || !model.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '.' | '_')
        })
    {
        return Err("Invalid Gemini model name. Use ASCII letters, digits, hyphens, dots and underscores only.".to_owned());
    }
    Ok(())
}

/// Emit the text of every complete SSE line in `buffer`. `received_text`
/// spans the whole response, so a stop reason that arrives after the text is
/// not reported as an answer that never started.
fn process_sse_lines<F>(
    buffer: &mut Vec<u8>,
    received_text: &mut bool,
    on_chunk: &mut F,
) -> Result<(), String>
where
    F: FnMut(String) -> Result<(), String>,
{
    while let Some(newline_position) = buffer.iter().position(|&byte| byte == b'\n') {
        let line_bytes = buffer
            .get(..newline_position)
            .map_or_default(<[u8]>::to_vec);
        buffer.drain(..=newline_position);
        let Ok(line) = String::from_utf8(line_bytes) else {
            tracing::warn!("SSE: non-UTF-8 line dropped");
            continue;
        };
        let Some(json) = line.trim().strip_prefix("data: ") else {
            continue;
        };

        if let Ok(response) = serde_json::from_str::<GeminiResponse>(json) {
            // Tell the user WHY nothing came back, rather than letting a safety
            // block or a token-limit stop fall through to "Empty response".
            if let Some(reason) = response
                .prompt_feedback
                .as_ref()
                .and_then(|feedback| feedback.block_reason.as_deref())
            {
                return Err(format!("Gemini blocked this request ({reason})."));
            }
            // Any reason but STOP (token limit, safety, recitation) means the
            // answer is not complete, even when this frame carries text.
            let stopped_early = response
                .candidates
                .iter()
                .filter_map(|candidate| candidate.finish_reason.as_deref())
                .find(|reason| *reason != "STOP")
                .map(str::to_owned);
            let text = response
                .candidates
                .into_iter()
                .flat_map(|candidate| candidate.content.parts)
                .filter_map(|part| part.text)
                .collect::<String>();
            if text.is_empty() {
                if let Some(message) = stream_error_message(json) {
                    return Err(format!("API error: {message}"));
                }
                if stopped_early.as_deref() == Some("MAX_TOKENS") && !*received_text {
                    return Err("Gemini hit its output limit before writing anything.".to_owned());
                }
            } else {
                *received_text = true;
                on_chunk(text)?;
            }
            if let Some(reason) = stopped_early {
                return Err(format!("Gemini stopped early ({reason})."));
            }
        } else {
            if let Some(message) = stream_error_message(json) {
                return Err(format!("API error: {message}"));
            }
            tracing::debug!("SSE: skipping unparseable JSON chunk");
        }
    }
    Ok(())
}

fn stream_error_message(json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    value
        .get("error")?
        .get("message")?
        .as_str()
        .map(str::to_owned)
}

#[cfg(test)]
pub(super) mod tests {
    use super::{
        ChatMessage, Part, build_request, file_key, file_model, http_error_message,
        process_sse_lines, program_dir, resolve_model, stream_error_message, validate_model,
    };
    use crate::ai::prompt::{PromptKind, assemble};

    #[test]
    fn resolve_model_precedence() {
        for (settings, file, expected) in [
            ("", "", "gemini-3.6-flash"),
            ("", "gemini-x", "gemini-x"),
            ("gemini-y", "gemini-x", "gemini-y"),
            ("  ", " gemini-x ", "gemini-x"),
        ] {
            assert_eq!(
                resolve_model(settings, file),
                expected,
                "settings {settings:?}, file {file:?}"
            );
        }
    }

    /// The `config.toml` beside the program still gives the key and the model it
    /// names; a blank key is no key, and a file that cannot be read gives nothing.
    #[test]
    fn the_legacy_file_gives_its_key_and_model() {
        let dir = std::env::temp_dir().join(format!("aigc-test-legacy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (source, key, model) in [
            (
                "[api.gemini]\napi_key = \" test-key \"\nmodel = \" gemini-x \"",
                Some("test-key"),
                "gemini-x",
            ),
            ("[api.gemini]\nkey = \"test-key\"", Some("test-key"), ""),
            (
                "[api.gemini]\napi_key = \"  \"\nmodel = \"gemini-x\"",
                None,
                "gemini-x",
            ),
            ("[api.gemini\napi_key = \"test-key\"", None, ""),
        ] {
            std::fs::write(dir.join("config.toml"), source).unwrap();
            let found = (file_key(Some(&dir)), file_model(Some(&dir)));
            assert_eq!(
                found,
                (key.map(str::to_owned), model.to_owned()),
                "{source}"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(file_key(Some(&dir)), None, "a key without a file");

        let program = std::env::current_exe().unwrap();
        let beside = program_dir().map(|dir| dir.join(program.file_name().unwrap()));
        assert_eq!(beside, Some(program), "the file is looked for elsewhere");
    }

    #[test]
    fn http_errors_explain_themselves() {
        const KEY: &str = "AIzaTESTKEY123";
        let body =
            |message: &str| serde_json::json!({ "error": { "message": message } }).to_string();
        let model_hint = "If this model isn't available for your key, choose another in Settings.";
        let key_hint = "Check the Gemini key in Settings.";

        let cases = [
            (
                403,
                body("API key not valid."),
                vec!["HTTP 403", "API key not valid.", key_hint],
            ),
            (
                401,
                body("Unauthorised."),
                vec!["HTTP 401", "Unauthorised.", key_hint],
            ),
            (
                404,
                body("models/gemini-nope-1 is not found."),
                vec!["HTTP 404", "gemini-nope-1", model_hint],
            ),
            (
                400,
                body("Bad model."),
                vec!["HTTP 400", "Bad model.", model_hint],
            ),
            (
                429,
                body("Quota exceeded."),
                vec!["HTTP 429", "Rate limited. Try again later."],
            ),
            (
                503,
                body("Overloaded."),
                vec!["HTTP 503", "Gemini is having trouble. Try again."],
            ),
            (418, body("Teapot."), vec!["HTTP 418", "Teapot."]),
        ];
        for (status, body, expected) in cases {
            let out = http_error_message(status, &body, KEY);
            println!("{out}");
            assert!(out.starts_with("Gemini refused the request (HTTP "));
            for part in expected {
                assert!(out.contains(part), "{out:?} should contain {part:?}");
            }
            assert!(!out.contains("config.toml"));
        }

        // One full stop, whether Google's message brings its own or not.
        for message in ["Teapot.", "Teapot"] {
            let teapot = http_error_message(418, &body(message), KEY);
            assert_eq!(teapot, "Gemini refused the request (HTTP 418): Teapot.");
        }

        let server = http_error_message(500, "<html>not json</html>", KEY);
        println!("{server}");
        assert!(server.contains("HTTP 500"));
        assert!(server.contains("Gemini is having trouble. Try again."));
        assert!(!server.contains(": "), "no message part without a message");
        assert!(!server.contains("config.toml"));

        long_and_leaking_messages_are_cut(KEY, body);
    }

    /// `http_errors_explain_themselves`' provider texts that may not pass as
    /// they are: one over the length cap, one repeating the key.
    fn long_and_leaking_messages_are_cut(key: &str, body: impl Fn(&str) -> String) {
        let long = http_error_message(400, &body(&"\u{e9}".repeat(1_000)), key);
        assert!(long.contains(&"\u{e9}".repeat(300)));
        assert!(!long.contains(&"\u{e9}".repeat(301)));
        assert!(!long.contains("config.toml"));

        let leaked = http_error_message(400, &body(&format!("API key {key} is not valid.")), key);
        println!("{leaked}");
        assert!(leaked.contains("API key [key] is not valid."));
        assert!(!leaked.contains(key));
        assert!(!leaked.contains("config.toml"));
    }

    #[test]
    fn validate_model_messages_name_no_file() {
        let error = validate_model("../x").expect_err("a path is not a model name");
        println!("{error}");
        assert!(error.contains("Gemini model name"));
        assert!(!error.contains("config.toml"));
        validate_model("gemini-3.6-flash").unwrap();
    }

    fn turn(role: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: role.to_owned(),
            content: content.to_owned(),
        }
    }

    #[test]
    fn request_carries_no_tools() {
        let chat = build_request(
            &[turn("user", "q1"), turn("model", "a1"), turn("user", "q2")],
            "Be brief.",
            Some("QUJD".into()),
        );
        let translation = build_request(
            &[turn("user", "Translate the text in this image.")],
            "You translate on-screen text.",
            Some("QUJD".into()),
        );
        for request in [chat, translation] {
            let value = serde_json::to_value(&request).expect("the request serialises");
            let text = value.to_string();
            println!("{text}");
            assert!(value.get("tools").is_none(), "the request carries tools");
            assert!(!text.contains(concat!("google", "_search")));
        }
    }

    /// Gemini knows the roles `user` and `model` only, and the screenshot
    /// belongs to the question, not to an older turn.
    #[test]
    fn roles_and_the_screenshot_go_where_gemini_expects_them() {
        let request = build_request(
            &[
                turn("user", "q1"),
                turn("assistant", "a1"),
                turn("user", "q2"),
            ],
            " ",
            Some("QUJD".into()),
        );
        let value = serde_json::to_value(&request).unwrap();
        let contents = value["contents"].as_array().unwrap();
        let roles: Vec<_> = contents.iter().map(|content| &content["role"]).collect();
        assert_eq!(roles, ["user", "model", "user"]);
        let parts: Vec<_> = contents
            .iter()
            .map(|content| content["parts"].as_array().map_or(0, Vec::len))
            .collect();
        assert_eq!(parts, [1, 1, 2], "the screenshot is on the last question");
        assert!(value.to_string().contains("QUJD"), "{value}");
        assert!(
            request.system_instruction.is_none(),
            "a blank prompt is sent"
        );
    }

    #[test]
    fn system_prompt_reaches_gemini_unchanged() {
        let prompt = assemble(PromptKind::Chat {
            hints: true,
            search: false,
        });
        println!("system prompt: {} bytes", prompt.len());
        let request = build_request(&[turn("user", "Where now?")], &prompt, None);
        let parts = request
            .system_instruction
            .expect("the request has a system instruction")
            .parts;
        assert_eq!(parts.len(), 1);
        assert!(
            matches!(parts.first(), Some(Part::Text { text }) if *text == prompt),
            "the system instruction is not the prompt as built"
        );
    }

    #[test]
    fn no_search_tool_in_sources() {
        for needle in [concat!("google", "_search"), concat!("Google", "Search")] {
            let (files, count) = crate::util::count_in_sources(needle, None);
            println!("scanned {files} files, found {count} occurrence(s) of {needle}");
            assert!(files > 0, "the source scan found no files");
            assert_eq!(count, 0, "no Gemini request may carry the search tool");
        }
    }

    #[test]
    fn buffers_split_utf8_and_emits_complete_text_chunks() {
        let line =
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hello \u{e9}\"}]}}]}\n";
        let bytes = line.as_bytes();
        let split = bytes.iter().position(|byte| *byte == 0xc3).unwrap_or(1) + 1;
        let mut buffer = bytes[..split].to_vec();
        let mut chunks = Vec::new();
        let mut received_text = false;

        process_sse_lines(&mut buffer, &mut received_text, &mut |chunk| {
            chunks.push(chunk);
            Ok(())
        })
        .expect("partial line should be buffered");
        assert!(!received_text);
        buffer.extend_from_slice(&bytes[split..]);
        process_sse_lines(&mut buffer, &mut received_text, &mut |chunk| {
            chunks.push(chunk);
            Ok(())
        })
        .expect("complete line should parse");
        assert!(received_text);
        assert_eq!(chunks, ["hello \u{e9}"]);
    }

    /// One SSE frame as Gemini streams it: `text` (none when empty) and a
    /// `finishReason` (none when absent).
    pub(in crate::ai) fn frame(text: &str, reason: Option<&str>) -> Vec<u8> {
        let mut candidate = serde_json::json!({"index": 0});
        if !text.is_empty() {
            candidate["content"] = serde_json::json!({"parts": [{"text": text}], "role": "model"});
        }
        if let Some(reason) = reason {
            candidate["finishReason"] = serde_json::json!(reason);
        }
        format!("data: {}\n", serde_json::json!({"candidates": [candidate]})).into_bytes()
    }

    /// A local stand-in for Gemini on port 0: it answers one request with
    /// `frames`, each sent after its delay, then ends the response.
    async fn sse_server(frames: Vec<(u64, Vec<u8>)>) -> String {
        server("200 OK", frames).await
    }

    /// `sse_server`, answering with `status`.
    async fn server(status: &'static str, frames: Vec<(u64, Vec<u8>)>) -> String {
        stand_in(status, frames, End::Complete).await.0
    }

    /// How the stand-in's response ends.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(in crate::ai) enum End {
        Complete,
        /// The connection closes in the middle of the response.
        Cut,
    }

    /// Read one whole HTTP request, its body included: closing a socket with
    /// bytes unread resets it, which can lose what was just sent.
    async fn read_request(sock: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt as _;
        let mut request = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = sock.read(&mut buf).await.unwrap();
            request.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&request).into_owned();
            let whole = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                let length = head
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .map_or(0, |(_, value)| value.trim().parse().unwrap());
                body.len() >= length
            });
            if n == 0 || whole {
                return text;
            }
        }
    }

    /// The local stand-in for Gemini: its address, and the request it got.
    pub(in crate::ai) async fn stand_in(
        status: &'static str,
        frames: Vec<(u64, Vec<u8>)>,
        end: End,
    ) -> (String, tokio::sync::oneshot::Receiver<String>) {
        use tokio::io::AsyncWriteExt as _;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (got, request) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Most tests do not look at the request.
            drop(got.send(read_request(&mut sock).await));
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-type: text/event-stream\r\n\
                 transfer-encoding: chunked\r\n\r\n"
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            for (delay_ms, frame) in frames {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                let mut chunk = format!("{:x}\r\n", frame.len()).into_bytes();
                chunk.extend_from_slice(&frame);
                chunk.extend_from_slice(b"\r\n");
                if sock.write_all(&chunk).await.is_err() {
                    return;
                }
            }
            if end == End::Complete {
                crate::util::log_if_err("end the response", sock.write_all(b"0\r\n\r\n").await);
            }
        });
        (endpoint, request)
    }

    /// Stream from `endpoint` with a read limit of `read_ms` and a total of
    /// `total_ms`; the text that arrived, the result and how long it took.
    async fn stream_with_limits(
        endpoint: &str,
        read_ms: u64,
        total_ms: u64,
    ) -> (String, Result<(), String>, std::time::Duration) {
        let target = super::Target {
            endpoint,
            read: std::time::Duration::from_millis(read_ms),
            total: std::time::Duration::from_millis(total_ms),
        };
        let started = std::time::Instant::now();
        let mut text = String::new();
        let result = super::stream_to(
            &target,
            &[turn("user", "Where is the key?")],
            "",
            None,
            "gemini-test",
            "test-key",
            |chunk| {
                text.push_str(&chunk);
                Ok(())
            },
        )
        .await;
        (text, result, started.elapsed())
    }

    /// Six frames 400 ms apart: the answer takes well past the 1 s read limit
    /// and arrives whole, because each frame restarts it.
    #[tokio::test]
    async fn a_gemini_answer_that_keeps_streaming_outlives_the_read_limit() {
        let mut frames: Vec<(u64, Vec<u8>)> = (0..5)
            .map(|i| (400, frame(&format!("{i} "), None)))
            .collect();
        frames.push((400, frame("done", Some("STOP"))));
        let endpoint = sse_server(frames).await;
        let (text, result, took) = stream_with_limits(&endpoint, 1000, 10_000).await;
        println!("result {result:?} after {took:?}: {text:?}");
        assert_eq!(result, Ok(()));
        assert_eq!(text, "0 1 2 3 4 done");
    }

    /// An answer far longer than usual arrives whole, down to a last event that
    /// no newline ends.
    #[tokio::test]
    async fn a_long_answer_arrives_whole_to_its_last_event() {
        let long = "a".repeat(1_500_000);
        let mut last = frame(" The end.", Some("STOP"));
        assert_eq!(last.pop(), Some(b'\n'));
        let endpoint = sse_server(vec![(0, frame(&long, None)), (0, last)]).await;
        let (text, result, _) = stream_with_limits(&endpoint, 20_000, 20_000).await;
        println!("{result:?}: {} bytes", text.len());
        assert_eq!(result, Ok(()));
        assert!(text.starts_with(&long), "the long part was cut");
        assert_eq!(text.get(long.len()..), Some(" The end."));
    }

    /// An answer that grows past the cap ends with an error instead of filling
    /// the memory.
    #[tokio::test]
    async fn an_answer_over_the_size_cap_is_an_error() {
        let piece = frame(&"a".repeat(super::MAX_STREAM_BYTES / 2), None);
        let frames = vec![
            (0, piece.clone()),
            (0, piece),
            (0, frame("x", Some("STOP"))),
        ];
        let endpoint = sse_server(frames).await;
        let (_, result, _) = stream_with_limits(&endpoint, 20_000, 20_000).await;
        assert_eq!(
            result,
            Err("Response too large. Stream aborted.".to_owned())
        );
    }

    /// A refused request says why, whatever pieces the body arrives in, and none
    /// of it reaches the answer.
    #[tokio::test]
    async fn a_refused_request_says_why() {
        let body = br#"{"error":{"message":"API key not valid."}}"#;
        let (first, rest) = body.split_at(20);
        let frames = vec![(0, first.to_vec()), (50, rest.to_vec())];
        let endpoint = server("403 Forbidden", frames).await;
        let (text, result, _) = stream_with_limits(&endpoint, 1000, 10_000).await;
        let error = result.expect_err("a refused request is an error");
        assert!(error.contains("HTTP 403"), "{error}");
        assert!(error.contains("API key not valid."), "{error}");
        assert_eq!(text, "");
    }

    /// Google's reason can stand behind kilobytes of detail, and its JSON reads
    /// only when all of it arrived.
    #[tokio::test]
    async fn a_reason_in_a_long_refusal_is_still_read() {
        let details = "x".repeat(6000);
        let body =
            format!(r#"{{"error":{{"details":"{details}","message":"API key not valid."}}}}"#);
        let (first, rest) = body.as_bytes().split_at(3000);
        let frames = vec![(0, first.to_vec()), (50, rest.to_vec())];
        let endpoint = server("400 Bad Request", frames).await;
        let (_, result, _) = stream_with_limits(&endpoint, 20_000, 20_000).await;
        let error = result.expect_err("a refused request is an error");
        assert!(error.contains("HTTP 400"), "{error}");
        assert!(error.contains("API key not valid."), "{error}");
    }

    /// An answer without any text is an error, not an empty reply.
    #[tokio::test]
    async fn an_answer_with_no_text_is_an_error() {
        let endpoint = sse_server(vec![(0, b"data: {}\n".to_vec())]).await;
        let (text, result, _) = stream_with_limits(&endpoint, 1000, 10_000).await;
        assert_eq!(result, Err("Empty response from API.".to_owned()));
        assert_eq!(text, "");
    }

    /// A connection that closes mid-answer is an error, not the answer's end,
    /// and the text that came before it was passed on.
    #[tokio::test]
    async fn a_connection_cut_mid_answer_is_an_error() {
        let frames = vec![(0, frame("Go no", None))];
        let (endpoint, _request) = stand_in("200 OK", frames, End::Cut).await;
        let (text, result, _) = stream_with_limits(&endpoint, 20_000, 20_000).await;
        println!("result {result:?}: {text:?}");
        let error = result.expect_err("a cut answer is an error");
        assert!(error.starts_with("Stream error: "), "{error}");
        assert_eq!(text, "Go no");
    }

    /// One frame, then nothing: the request ends at the read limit with the
    /// timed-out message, not a decoding error.
    #[tokio::test]
    async fn a_stalled_gemini_answer_times_out() {
        let endpoint = sse_server(vec![
            (0, frame("First ", None)),
            (5000, frame("late", Some("STOP"))),
        ])
        .await;
        let (text, result, took) = stream_with_limits(&endpoint, 1000, 10_000).await;
        println!("result {result:?} after {took:?}: {text:?}");
        assert_eq!(result, Err("Request timed out. Try again.".to_owned()));
        assert!(
            took < std::time::Duration::from_millis(3000),
            "it waited {took:?}"
        );
    }

    /// A trickle that never ends still stops at the total limit.
    #[tokio::test]
    async fn a_gemini_answer_that_never_ends_stops_at_the_total_limit() {
        let frames = (0..10).map(|_| (400, frame("more ", None))).collect();
        let endpoint = sse_server(frames).await;
        let (_, result, took) = stream_with_limits(&endpoint, 1000, 1500).await;
        println!("result {result:?} after {took:?}");
        assert_eq!(result, Err("Request timed out. Try again.".to_owned()));
        assert!(
            took < std::time::Duration::from_millis(3000),
            "it waited {took:?}"
        );
    }

    /// Gemini sends its stop reason in the same frame as the last text when it
    /// stops mid-answer, or in a frame of its own after it. Only `STOP` ends a
    /// complete answer; the text that came stays on screen with the reason
    /// under it.
    #[test]
    fn an_answer_cut_short_ends_with_its_stop_reason() {
        for reason in ["MAX_TOKENS", "SAFETY", "RECITATION"] {
            let mut chunks = Vec::new();
            let mut received_text = false;
            let mut buffer = frame("First go to the", Some(reason));
            let result = process_sse_lines(&mut buffer, &mut received_text, &mut |chunk| {
                chunks.push(chunk);
                Ok(())
            });
            println!("{reason}: {result:?} {chunks:?}");
            assert_eq!(chunks, ["First go to the"], "{reason}");
            assert_eq!(
                result,
                Err(format!("Gemini stopped early ({reason}).")),
                "{reason}"
            );

            // The reason in a later read, after the text arrived.
            let mut received_text = false;
            let mut buffer = frame("First go to the", None);
            process_sse_lines(&mut buffer, &mut received_text, &mut |_| Ok(())).unwrap();
            let mut buffer = frame("", Some(reason));
            assert_eq!(
                process_sse_lines(&mut buffer, &mut received_text, &mut |_| Ok(())),
                Err(format!("Gemini stopped early ({reason}).")),
                "{reason} after the text"
            );
        }

        let mut received_text = false;
        let mut buffer = frame("", Some("MAX_TOKENS"));
        assert_eq!(
            process_sse_lines(&mut buffer, &mut received_text, &mut |_| Ok(())),
            Err("Gemini hit its output limit before writing anything.".to_owned())
        );

        let mut received_text = false;
        let mut buffer = frame("Done.", Some("STOP"));
        assert_eq!(
            process_sse_lines(&mut buffer, &mut received_text, &mut |_| Ok(())),
            Ok(())
        );
        assert!(received_text);
    }

    /// A translation streams the same frames: one cut short keeps the text
    /// that arrived beside its stop reason; one that failed before any text
    /// is only the error; a complete one has no reason.
    #[test]
    fn a_translation_cut_short_keeps_its_text() {
        let translate = |frames: &[Vec<u8>]| {
            let mut out = String::new();
            let mut received_text = false;
            let mut streamed = Ok(());
            for bytes in frames {
                let mut buffer = bytes.clone();
                streamed = process_sse_lines(&mut buffer, &mut received_text, &mut |chunk| {
                    out.push_str(&chunk);
                    Ok(())
                });
                if streamed.is_err() {
                    break;
                }
            }
            crate::ai::translation_outcome(&out, streamed)
        };
        for reason in ["MAX_TOKENS", "SAFETY", "RECITATION"] {
            let result = translate(&[frame(" Open the ", None), frame("gate ", Some(reason))]);
            println!("{reason}: {result:?}");
            assert_eq!(
                result,
                Ok(crate::ai::Translation {
                    text: "Open the gate".to_owned(),
                    cut_short: Some(format!("Gemini stopped early ({reason}).")),
                }),
                "{reason}"
            );
        }
        assert_eq!(
            translate(&[frame("", Some("MAX_TOKENS"))]),
            Err("Gemini hit its output limit before writing anything.".to_owned())
        );
        assert_eq!(
            translate(&[frame("", Some("SAFETY"))]),
            Err("Gemini stopped early (SAFETY).".to_owned())
        );
        assert_eq!(
            translate(&[frame("Open the gate", Some("STOP"))]),
            Ok(crate::ai::Translation {
                text: "Open the gate".to_owned(),
                cut_short: None,
            })
        );
    }

    #[test]
    fn rejects_unsafe_model_names() {
        validate_model("gemini-2.5-flash").unwrap();
        assert!(validate_model("../model").is_err());
    }

    #[test]
    fn detects_streamed_api_errors() {
        let json = r#"{"error":{"message":"quota exceeded"}}"#;
        assert_eq!(
            stream_error_message(json).as_deref(),
            Some("quota exceeded")
        );
    }
}
