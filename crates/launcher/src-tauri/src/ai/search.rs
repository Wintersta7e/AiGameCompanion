//! The report of an answer's web search, stored with the answer, and the
//! gate that decides whether a request may search.

use serde::{Deserialize, Serialize};

use super::Provider;

/// Whether a request searches the web: never for a recap, which answers from
/// the chat alone. No provider can search here yet, so a search request is
/// refused with the text the overlay shows.
pub(crate) fn search_gate(provider: Provider, search: bool, recap: bool) -> Result<bool, String> {
    if !search || recap {
        return Ok(false);
    }
    Err(format!(
        "{} can't search the web here. Turn off Search to ask without it.",
        provider.label()
    ))
}

/// Why the check of a CLI's stream stopped its request. A name in it is the
/// CLI's own word: shown to the user, never logged.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Guard {
    /// Claude used this tool, which the request did not ask for.
    Tool(String),
    /// Claude runs in this permission mode.
    Mode(String),
    /// Claude sent part of an answer before it said what it runs with.
    BeforeInit,
    /// Claude never said what it runs with.
    NoInit,
    /// Codex started a step of this kind, one of a fixed list.
    Step(&'static str),
    /// Codex used a tool this build does not know: it may read a file, and
    /// what it reads goes to the provider.
    NewTool,
}

impl Guard {
    /// The error the user sees.
    pub(super) fn message(&self) -> String {
        match self {
            Self::Tool(name) => format!(
                "Stopped: the Claude CLI used a tool Sage did not ask for ({}).",
                shown_name(name)
            ),
            Self::Mode(name) => format!(
                "Stopped: the Claude CLI ran in a mode Sage did not ask for ({}).",
                shown_name(name)
            ),
            Self::BeforeInit => {
                "Stopped: the Claude CLI answered before it reported its tool settings.".to_owned()
            }
            Self::NoInit => "Stopped: the Claude CLI did not report its tool settings.".to_owned(),
            Self::Step(kind) => {
                format!("Stopped: Codex started a {kind} step, which Sage does not allow.")
            }
            Self::NewTool => "Stopped: Codex used a tool this version of Sage does not know. \
                 An update of Sage or another provider helps."
                .to_owned(),
        }
    }

    fn reason(&self) -> String {
        match self {
            Self::Tool(_) => "unrequested tool".to_owned(),
            Self::Mode(_) => "permission mode".to_owned(),
            Self::BeforeInit => "content before init".to_owned(),
            Self::NoInit => "no init frame".to_owned(),
            Self::Step(kind) => format!("item type {kind}"),
            Self::NewTool => "unknown tool".to_owned(),
        }
    }
}

/// A name a CLI reported, fit to be read in an error.
fn shown_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
    if name.is_empty() {
        "no name".to_owned()
    } else {
        name
    }
}

/// The log line of a request its stream's check stopped.
pub(super) fn guard_line(request_id: u64, cli: &str, guard: &Guard) -> String {
    format!(
        "Request {request_id}: {cli} guard stopped the request: {}",
        guard.reason()
    )
}

/// The log line of a step whose kind this build does not know.
pub(super) fn unknown_step_line(request_id: u64, cli: &str) -> String {
    format!("Request {request_id}: {cli} took an unknown step")
}

/// The permission modes the log may name.
const CLAUDE_MODES: [&str; 7] = [
    "default",
    "manual",
    "acceptEdits",
    "bypassPermissions",
    "plan",
    "dontAsk",
    "auto",
];

/// The log line of what Claude says it runs with: how many tools and MCP
/// servers, and by name only the tool the request asked for.
pub(super) fn surface_line(
    request_id: u64,
    tools: usize,
    asked_for: Option<&str>,
    servers: usize,
    mode: &str,
) -> String {
    let mode = CLAUDE_MODES
        .into_iter()
        .find(|known| *known == mode)
        .unwrap_or("other");
    format!(
        "Request {request_id}: Claude surface: tools {tools} [{}], MCP servers {servers}, mode {mode}",
        asked_for.unwrap_or_default()
    )
}

/// What an answer's web search did: the queries it ran, the pages it drew
/// on, and the search suggestion the provider asks to be shown with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SearchReport {
    pub(crate) searched: bool,
    pub(crate) queries: Vec<String>,
    pub(crate) sources: Vec<SearchSource>,
    pub(crate) suggestion_html: String,
    pub(crate) note: SearchNote,
    pub(crate) hints: bool,
}

/// One page an answer drew on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SearchSource {
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) host: String,
}

/// What the report says beside its sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SearchNote {
    /// Nothing to add.
    None,
    /// The search ran but named no page.
    QueriesOnly,
    /// The search failed.
    Failed,
}

/// The largest search report kept with an answer, in bytes of compact JSON.
pub(crate) const MAX_SEARCH_REPORT_BYTES: usize = 32 * 1024;

/// What a saved answer drawn from a web search is sent again as, to a
/// provider other than the one that searched.
pub(crate) const OMITTED_ANSWER: &str = "[answer omitted]";

/// Whether an answer came from a Gemini web search: only such an answer is
/// shown with its search suggestion.
pub(crate) const fn is_grounded(report: &SearchReport) -> bool {
    !report.suggestion_html.is_empty()
}

/// The text a saved answer is sent again as: Gemini's search results go back
/// to Gemini only, so another provider gets `OMITTED_ANSWER` in their place.
pub(crate) fn resend_answer<'a>(
    next: Provider,
    answer: &'a str,
    report: Option<&SearchReport>,
) -> &'a str {
    if matches!(next, Provider::Gemini) || !report.is_some_and(is_grounded) {
        answer
    } else {
        OMITTED_ANSWER
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_gate_table() {
        for provider in [Provider::Gemini, Provider::Claude, Provider::Openai] {
            for search in [false, true] {
                for recap in [false, true] {
                    let gate = search_gate(provider, search, recap);
                    println!("{provider:?}, search {search}, recap {recap}: {gate:?}");
                    if search && !recap {
                        let Err(text) = gate else {
                            panic!("{provider:?} was let search");
                        };
                        assert!(text.contains(provider.label()), "{text}");
                    } else {
                        assert_eq!(
                            gate,
                            Ok(false),
                            "{provider:?}, search {search}, recap {recap}"
                        );
                    }
                }
            }
        }
    }

    /// Names a CLI made up reach the user, cut to a readable length, and
    /// never the log.
    #[test]
    fn guard_and_surface_lines_hold_no_reported_name() {
        let tool = "mcp__invented__send";
        for (guard, reason, named) in [
            (Guard::Tool(tool.to_owned()), "unrequested tool", tool),
            (Guard::Mode("yolo".to_owned()), "permission mode", "yolo"),
            (Guard::Mode(String::new()), "permission mode", "no name"),
            (Guard::BeforeInit, "content before init", "before"),
            (Guard::NoInit, "no init frame", "did not report"),
        ] {
            let line = guard_line(7, "Claude", &guard);
            println!("{line}\n{}", guard.message());
            assert_eq!(
                line,
                format!("Request 7: Claude guard stopped the request: {reason}")
            );
            assert!(guard.message().starts_with("Stopped: the Claude CLI "));
            assert!(guard.message().contains(named));
        }
        assert_eq!(
            guard_line(7, "Codex", &Guard::Step("file_change")),
            "Request 7: Codex guard stopped the request: item type file_change"
        );
        assert_eq!(
            guard_line(7, "Codex", &Guard::NewTool),
            "Request 7: Codex guard stopped the request: unknown tool"
        );
        assert_eq!(
            unknown_step_line(7, "Codex"),
            "Request 7: Codex took an unknown step"
        );
        let long = Guard::Tool(format!("a\n\u{1b}{}", "b".repeat(500))).message();
        assert!(long.contains("(abbb") && long.len() < 200, "{long}");

        assert_eq!(
            surface_line(7, 0, None, 0, "dontAsk"),
            "Request 7: Claude surface: tools 0 [], MCP servers 0, mode dontAsk"
        );
        assert_eq!(
            surface_line(7, 2, Some("WebSearch"), 1, "yolo"),
            "Request 7: Claude surface: tools 2 [WebSearch], MCP servers 1, mode other"
        );
    }

    fn report(searched: bool, suggestion_html: &str) -> SearchReport {
        SearchReport {
            searched,
            queries: Vec::new(),
            sources: Vec::new(),
            suggestion_html: suggestion_html.to_owned(),
            note: SearchNote::None,
            hints: false,
        }
    }

    #[test]
    fn grounded_answers_resend_only_to_gemini() {
        let grounded = report(true, "<div>foo</div>");
        let searched_without_suggestion = report(true, "");
        let not_searched = report(false, "");
        assert!(
            is_grounded(&grounded),
            "a suggestion makes a report grounded"
        );
        assert!(
            !is_grounded(&searched_without_suggestion),
            "no suggestion: not grounded"
        );
        assert!(!is_grounded(&not_searched), "no search: not grounded");

        let answer = "Go north.";
        for next in [Provider::Gemini, Provider::Claude, Provider::Openai] {
            for (name, report) in [
                ("grounded", Some(&grounded)),
                (
                    "searched, no suggestion",
                    Some(&searched_without_suggestion),
                ),
                ("not searched", Some(&not_searched)),
                ("no report", None),
            ] {
                let sent = resend_answer(next, answer, report);
                println!("{next:?}, {name}: {sent:?}");
                let expected = if name == "grounded" && !matches!(next, Provider::Gemini) {
                    OMITTED_ANSWER
                } else {
                    answer
                };
                assert_eq!(sent, expected, "{next:?}, {name}");
            }
        }
    }

    #[test]
    fn search_report_mirrors_rust() {
        let source = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../src/lib/utils/search.ts"
        ));
        let report = SearchReport {
            searched: true,
            queries: vec!["foo boss weakness".to_owned()],
            sources: vec![SearchSource {
                title: "Foo guide".to_owned(),
                url: "https://example.com/foo".to_owned(),
                host: "example.com".to_owned(),
            }],
            suggestion_html: "<div>foo boss weakness</div>".to_owned(),
            note: SearchNote::QueriesOnly,
            hints: true,
        };
        let json = serde_json::to_value(&report).unwrap();

        let rust = crate::util::json_fields(&json);
        let typescript = crate::util::ts_fields(source, "interface SearchReport {");
        println!("SearchReport: Rust {rust:?}");
        println!("SearchReport: TypeScript {typescript:?}");
        assert!(
            !rust.is_empty() && !typescript.is_empty(),
            "no fields read from Rust or TypeScript"
        );
        // No field is an Option, so the same list stands for both samples.
        let mismatches = crate::util::mirror_mismatches(&typescript, &rust, &rust, source);
        assert!(mismatches.is_empty(), "{mismatches:#?}");

        let rust = crate::util::json_fields(&serde_json::to_value(&report.sources[0]).unwrap());
        let typescript = crate::util::ts_fields(source, "interface SearchSource {");
        println!("SearchSource: Rust {rust:?}, TypeScript {typescript:?}");
        assert!(
            !rust.is_empty() && !typescript.is_empty(),
            "no fields read from Rust or TypeScript"
        );
        let mismatches = crate::util::mirror_mismatches(&typescript, &rust, &rust, source);
        assert!(mismatches.is_empty(), "{mismatches:#?}");

        let notes: Vec<String> = [
            SearchNote::None,
            SearchNote::QueriesOnly,
            SearchNote::Failed,
        ]
        .into_iter()
        .map(|note| {
            // A new variant fails to compile here; add it to the list too.
            match note {
                SearchNote::None | SearchNote::QueriesOnly | SearchNote::Failed => {}
            }
            serde_json::to_value(note)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
        let names: Vec<&str> = notes.iter().map(String::as_str).collect();
        println!("SearchNote: {names:?}");
        let mismatches = crate::util::alias_mismatches(source, "SearchNote", &names);
        assert!(mismatches.is_empty(), "{mismatches:#?}");

        let back: SearchReport = serde_json::from_value(json).unwrap();
        assert_eq!(
            back, report,
            "the report did not read back as it was written"
        );
    }
}
