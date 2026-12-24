//! The report of an answer's web search, stored with the answer, and the
//! gate that decides whether a request may search.

use serde::{Deserialize, Serialize};

use super::Provider;
use crate::commands::settings::checked_link;

/// Why a search is refused to a provider that cannot search, as the overlay
/// shows it.
pub(crate) const CANNOT_SEARCH: &str = "Search works with Claude and OpenAI.";

/// Whether an answer of `provider` can draw on a web search.
pub(crate) const fn can_search(provider: Provider) -> bool {
    match provider {
        Provider::Claude | Provider::Openai => true,
        Provider::Gemini => false,
    }
}

/// Who can search the web, for the switch in the overlay.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct SearchSupport {
    /// The providers `can_search` allows.
    pub(crate) can_search: Vec<Provider>,
    /// Why the switch is off with any other.
    pub(crate) cannot_search: &'static str,
}

/// What `can_search` says, as the pages are told.
pub(super) fn support() -> SearchSupport {
    SearchSupport {
        can_search: Provider::ALL
            .into_iter()
            .filter(|provider| can_search(*provider))
            .collect(),
        cannot_search: CANNOT_SEARCH,
    }
}

/// Whether a request searches the web: only when asked to, and never for a
/// recap, which answers from the chat alone.
pub(crate) const fn search_gate(
    provider: Provider,
    search: bool,
    recap: bool,
) -> Result<bool, &'static str> {
    if !search || recap {
        Ok(false)
    } else if can_search(provider) {
        Ok(true)
    } else {
        Err(CANNOT_SEARCH)
    }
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

/// How many queries, and how many pages, are kept of what one request's stream
/// names. An address that cannot be read costs a log line, so this also bounds
/// what a stream can write to the log.
const MAX_FOUND: usize = 32;
/// How much is kept of each text in them, in characters. No address this long
/// is ever accepted, so one cut here is still refused.
const MAX_FOUND_CHARS: usize = 4096;

/// What a CLI's stream told of its web search, as it came.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct SearchFindings {
    pub(super) queries: Vec<String>,
    /// Title and address of each page.
    pub(super) sources: Vec<(String, String)>,
    pub(super) failed: bool,
}

impl SearchFindings {
    pub(super) fn add_query(&mut self, query: &str) {
        if self.queries.len() < MAX_FOUND {
            self.queries.push(kept(query));
        }
    }

    /// Take the `title` and `url` of `page`; one without an address is none.
    pub(super) fn add_page(&mut self, page: &serde_json::Value) {
        let text_of = |key| page.get(key).and_then(serde_json::Value::as_str);
        let Some(url) = text_of("url") else {
            return;
        };
        if self.sources.len() < MAX_FOUND {
            let title = text_of("title").unwrap_or_default();
            self.sources.push((kept(title), kept(url)));
        }
    }
}

fn kept(text: &str) -> String {
    text.chars().take(MAX_FOUND_CHARS).collect()
}

/// The most queries and pages a report holds.
const MAX_QUERIES: usize = 10;
const MAX_SOURCES: usize = 8;
/// The longest query or title in a report, in characters.
const MAX_TEXT_CHARS: usize = 200;

/// A reported text as one readable line.
fn clean(text: &str) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    text.trim().chars().take(MAX_TEXT_CHARS).collect()
}

/// The report of an answer: none if it was asked without search.
pub(super) fn build_report(
    search: bool,
    hints: bool,
    findings: &SearchFindings,
) -> Option<SearchReport> {
    if !search {
        return None;
    }
    let mut queries = Vec::new();
    for query in &findings.queries {
        let query = clean(query);
        if queries.len() < MAX_QUERIES && !query.is_empty() && !queries.contains(&query) {
            queries.push(query);
        }
    }
    let mut sources: Vec<SearchSource> = Vec::new();
    for (title, address) in &findings.sources {
        if sources.len() == MAX_SOURCES {
            break;
        }
        // Checked again as stored, the form the app is asked to open.
        let Ok(url) = checked_link(address).and_then(|url| checked_link(url.as_str())) else {
            continue;
        };
        if sources.iter().any(|source| source.url == url.as_str()) {
            continue;
        }
        let host = url.host_str().unwrap_or_default().to_owned();
        let title = clean(title);
        sources.push(SearchSource {
            title: if title.is_empty() {
                host.clone()
            } else {
                title
            },
            url: url.into(),
            host,
        });
    }
    let report = SearchReport {
        searched: !queries.is_empty() || !findings.sources.is_empty(),
        queries,
        sources,
        suggestion_html: String::new(),
        note: if findings.failed {
            SearchNote::Failed
        } else {
            SearchNote::None
        },
        hints,
    };
    Some(fit(report, MAX_SEARCH_REPORT_BYTES))
}

/// `report` without its last pages, then its last queries, until its JSON is at
/// most `limit` bytes. One that searched and has no page left says so.
fn fit(mut report: SearchReport, limit: usize) -> SearchReport {
    loop {
        if report.searched && report.sources.is_empty() && report.note == SearchNote::None {
            report.note = SearchNote::QueriesOnly;
        }
        let size = serde_json::to_vec(&report).map_or(0, |json| json.len());
        if size <= limit || (report.sources.pop().is_none() && report.queries.pop().is_none()) {
            return report;
        }
    }
}

/// The log line of a searching request's answer: counts, never a query, an
/// address or a title.
pub(super) fn search_line(request_id: u64, report: &SearchReport) -> String {
    format!(
        "Request {request_id}: search: queries {}, sources {}, searched {}",
        report.queries.len(),
        report.sources.len(),
        if report.searched { "yes" } else { "no" }
    )
}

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
                    let expected = match provider {
                        _ if !search || recap => Ok(false),
                        Provider::Claude | Provider::Openai => Ok(true),
                        Provider::Gemini => Err("Search works with Claude and OpenAI."),
                    };
                    assert_eq!(
                        gate, expected,
                        "{provider:?}, search {search}, recap {recap}"
                    );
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

    fn found(queries: &[&str], pages: &[(&str, &str)], failed: bool) -> SearchFindings {
        SearchFindings {
            queries: queries.iter().map(|query| (*query).to_owned()).collect(),
            sources: pages
                .iter()
                .map(|(title, url)| ((*title).to_owned(), (*url).to_owned()))
                .collect(),
            failed,
        }
    }

    fn built(findings: &SearchFindings) -> SearchReport {
        let report = build_report(true, false, findings).expect("a search has a report");
        println!("{report:?}");
        report
    }

    const PAGE: (&str, &str) = ("Foo guide", "https://example.com/foo");

    #[test]
    fn only_an_answer_asked_with_search_has_a_report() {
        let findings = found(&["foo"], &[PAGE], false);
        assert_eq!(build_report(false, true, &findings), None);
        for hints in [false, true] {
            let nothing = build_report(true, hints, &SearchFindings::default());
            let expected = SearchReport {
                hints,
                ..report(false, "")
            };
            assert_eq!(nothing, Some(expected), "no search is reported too");
        }
    }

    #[test]
    fn a_report_says_whether_the_search_found_anything() {
        use SearchNote::{Failed, None, QueriesOnly};
        let refused = ("Foo", "http://example.com/foo");
        for (queries, pages, failed, searched, note) in [
            (&["foo"][..], &[PAGE][..], false, true, None),
            (&["foo"], &[], false, true, QueriesOnly),
            (&[], &[PAGE], false, true, None),
            (&[], &[refused], false, true, QueriesOnly),
            (&[" \n"], &[], false, false, None),
            (&["foo"], &[], true, true, Failed),
            (&["foo"], &[PAGE], true, true, Failed),
            (&[], &[], true, false, Failed),
        ] {
            let report = built(&found(queries, pages, failed));
            assert_eq!(
                (report.searched, report.note),
                (searched, note),
                "{queries:?} {pages:?} failed {failed}"
            );
            assert_eq!(report.suggestion_html, "");
        }
    }

    #[test]
    fn a_reports_queries_are_clean_and_few() {
        let long = "x".repeat(300);
        let raw = [
            " foo\u{1b}\n boss ",
            "",
            "\t",
            "foo boss",
            "Foo boss",
            &long,
        ];
        let report = built(&found(&raw, &[], false));
        assert_eq!(report.queries, ["foo boss", "Foo boss", &"x".repeat(200)]);

        let many: Vec<String> = (0..15).map(|n| format!("query {n}")).collect();
        let twice: Vec<&str> = many.iter().chain(&many).map(String::as_str).collect();
        let report = built(&found(&twice, &[], false));
        assert_eq!(report.queries, many[..10], "the first ones, in order");
    }

    #[test]
    fn a_reports_pages_are_links_the_app_opens() {
        let long = format!("https://example.com/{}", "x".repeat(2048));
        // Short as written, but each letter becomes six bytes of the address.
        let grows = format!("https://example.com/{}", "\u{e9}".repeat(400));
        let title = format!(" a\u{7}b {}", "x".repeat(300));
        let report = built(&found(
            &[],
            &[
                ("Plain", "http://example.com/foo"),
                ("Script", "javascript:alert(1)"),
                ("Address", "https://192.0.2.1/foo"),
                ("Local", "https://localhost/foo"),
                ("Login", "https://user:pass@example.com/foo"),
                ("Long", &long),
                ("Grows", &grows),
                ("Nothing", ""),
                (&title, "HTTPS://Example.COM/a b"),
                ("Again", "https://example.com/a%20b"),
                ("\n ", "https://www.example.org"),
            ],
            false,
        ));
        let source = |title: &str, url: &str, host: &str| SearchSource {
            title: title.to_owned(),
            url: url.to_owned(),
            host: host.to_owned(),
        };
        let title = format!("ab {}", "x".repeat(197));
        assert_eq!(
            report.sources,
            [
                source(&title, "https://example.com/a%20b", "example.com"),
                source(
                    "www.example.org",
                    "https://www.example.org/",
                    "www.example.org"
                ),
            ]
        );

        let many: Vec<String> = (0..12)
            .map(|n| format!("https://example.com/{n}"))
            .collect();
        let pages: Vec<(&str, &str)> = many.iter().map(|url| ("Foo", url.as_str())).collect();
        let kept = built(&found(&[], &pages, false)).sources;
        let kept: Vec<&str> = kept.iter().map(|source| source.url.as_str()).collect();
        assert_eq!(kept, many[..8], "the first ones, in order");
    }

    /// Pages go before queries, the last one first, and a report that lost all
    /// its pages says so.
    #[test]
    fn a_report_is_cut_to_its_limit() {
        let size = |report: &SearchReport| serde_json::to_vec(report).unwrap().len();
        // Everything as long as it may be: only then is a report too large.
        let host = format!("{}example.com", format!("{}.", "x".repeat(57)).repeat(4));
        let urls: Vec<String> = (0..8)
            .map(|n| format!("https://{host}/{n}"))
            .map(|start| format!("{start}{}", "x".repeat(2048 - start.len())))
            .collect();
        let wide = "\u{1f3ae}".repeat(200);
        let pages: Vec<(&str, &str)> = urls
            .iter()
            .map(|url| (wide.as_str(), url.as_str()))
            .collect();
        let queries: Vec<String> = (0..10).map(|n| format!("{n}{wide}")).collect();
        let queries: Vec<&str> = queries.iter().map(String::as_str).collect();
        let report = built(&found(&queries, &pages, false));
        assert!(
            size(&report) <= MAX_SEARCH_REPORT_BYTES,
            "{}",
            size(&report)
        );
        assert_eq!(report.sources.len(), 7, "as many pages as fit");
        assert_eq!(report.sources[0].url, urls[0]);
        assert_eq!((report.queries.len(), report.note), (10, SearchNote::None));

        let limit = size(&report) - 1;
        assert_eq!(fit(report.clone(), limit).sources, report.sources[..6]);
        let report = SearchReport {
            queries: vec!["foo".to_owned(), "bar".to_owned()],
            ..report
        };
        let bare = fit(report.clone(), 200);
        assert_eq!(bare.queries, ["foo", "bar"], "queries go last");
        assert_eq!(
            (bare.sources.len(), bare.note),
            (0, SearchNote::QueriesOnly)
        );
        let limit = size(&bare) - 1;
        assert_eq!(fit(report.clone(), limit).queries, ["foo"]);
        assert_eq!(fit(report, 0).queries, [""; 0], "it ends at nothing");
    }

    /// A stream can name any number of pages, of any length.
    #[test]
    fn findings_are_bounded() {
        let mut findings = SearchFindings::default();
        let long = "x".repeat(10_000);
        let page = |title: &str, url: &str| serde_json::json!({ "title": title, "url": url });
        findings.add_page(&serde_json::json!({ "title": "no address" }));
        findings.add_page(&serde_json::json!("no page"));
        assert_eq!(findings, SearchFindings::default());
        findings.add_page(&page(&long, &format!("https://example.com/{long}")));
        findings.add_page(&serde_json::json!({ "url": "https://example.com/untitled" }));
        findings.add_query(&long);
        for n in 0..1000 {
            findings.add_query(&format!("query {n}"));
            findings.add_page(&page("Foo", &format!("no address {n}")));
        }
        assert_eq!((findings.queries.len(), findings.sources.len()), (32, 32));
        assert_eq!(findings.queries[0].len(), 4096);
        assert_eq!(findings.queries[1], "query 0", "the first ones are kept");
        let (title, url) = &findings.sources[0];
        assert_eq!((title.len(), url.len()), (4096, 4096));
        let report = built(&findings);
        let kept: Vec<&str> = report
            .sources
            .iter()
            .map(|page| page.url.as_str())
            .collect();
        assert_eq!(
            kept,
            ["https://example.com/untitled"],
            "a cut address is none"
        );
    }

    #[test]
    fn the_search_line_holds_only_counts() {
        let searched = built(&found(&["SECRET-QUERY", "foo"], &[PAGE], false));
        assert_eq!(
            search_line(7, &searched),
            "Request 7: search: queries 2, sources 1, searched yes"
        );
        assert_eq!(
            search_line(8, &report(false, "")),
            "Request 8: search: queries 0, sources 0, searched no"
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
    fn search_support_mirrors_rust() {
        let source = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../src/lib/utils/search.ts"
        ));
        let json = serde_json::to_value(support()).unwrap();
        let rust = crate::util::json_fields(&json);
        let typescript = crate::util::ts_fields(source, "interface SearchSupport {");
        assert_eq!(typescript.len(), 2, "{typescript:?}");
        let mismatches = crate::util::mirror_mismatches(&typescript, &rust, &rust, source);
        assert!(mismatches.is_empty(), "{mismatches:#?}");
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
