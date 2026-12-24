// The web search as the panel offers it, and the report of an answer's search
// as Rust stores it with the answer.

type SearchNote = 'none' | 'queriesOnly' | 'failed';

interface SearchSource {
  title: string;
  url: string;
  host: string;
}

export interface SearchReport {
  searched: boolean;
  queries: string[];
  sources: SearchSource[];
  suggestionHtml: string;
  note: SearchNote;
  hints: boolean;
}

/** Who can search the web, as the backend tells it; the page keeps no list of its own. */
export interface SearchSupport {
  can_search: string[];
  // Why the switch is off with any other provider.
  cannot_search: string;
}

/**
 * What the switch says it sends, before it is switched on.
 * @internal
 */
export const SEARCH_TOOLTIP =
  "Lets the answer draw on the web. The provider's search service gets searches the model writes from " +
  "your question, the game's name, earlier messages and the screenshot. " +
  'With some models it also gets parts of the chat itself.';

/** Under an answer asked with search on that never finished: a sent search cannot be taken back. */
export const SEARCH_MAY_BE_SENT = 'A web search may already have been sent.';

/**
 * The search switch for `provider`, given what the user last chose. With a
 * provider that cannot search it is off and says why; the choice itself stays.
 */
export function searchSwitch(
  support: SearchSupport,
  provider: string,
  wanted: boolean,
): { able: boolean; on: boolean; tip: string } {
  const able = support.can_search.includes(provider);
  return { able, on: able && wanted, tip: able ? SEARCH_TOOLTIP : support.cannot_search };
}

/** What an answer's search left to say beside its queries and pages; `''` for nothing. */
export function searchNoteText(report: SearchReport): string {
  if (report.note === 'failed') return 'A web search failed while this answer was written.';
  if (!report.searched) return "Didn't search the web for this answer.";
  return report.note === 'queriesOnly' ? 'The search did not name the pages it used.' : '';
}

// A line that says "Sources" and nothing else, with or without heading marks,
// bold and a colon. Four spaces or more would make it code.
const SOURCES_LINE =
  /^ {0,3}(?:#{1,6}[ \t]*)?(?:\*\*sources:?\*\*|__sources:?__|sources)(?:[ \t]*:)?$/iu;
const LIST_MARK = /^(?:[-*+]|\d{1,9}[.)])[ \t]+/u;
// A markdown link, or an address as it is; brackets may nest once in either part.
const LEADING_LINK =
  /^(?:\[(?:[^[\]\\]|\\.|\[(?:[^[\]\\]|\\.)*\])*\]\(https?:\/\/(?:[^\s()<>]|\([^\s()<>]*\))+(?:[ \t]+"[^"]*")?\)|<https?:\/\/[^\s<>]+>|https?:\/\/[^\s<>]+)[\s,;]*/iu;
/** A longer line is no list of links, and is not worth the search for one. */
const MAX_LINK_LINE = 4096;
// The start or end of a code block, also inside a list or a quote.
const FENCE = /^(?:[ \t>]|[-*+][ \t]|\d{1,9}[.)][ \t])*(`{3,}(?!`)|~{3,}(?!~))(.*)$/gmu;

function holdsOnlyLinks(line: string): boolean {
  if (line.length > MAX_LINK_LINE) return false;
  let rest = line.trim().replace(LIST_MARK, '');
  do {
    const next = rest.replace(LEADING_LINK, '');
    if (next.length === rest.length) return false;
    rest = next;
  } while (rest !== '');
  return true;
}

/** Whether `text` ends inside a code block that was never closed. */
function endsInCode(text: string): boolean {
  let open = '';
  for (const [, fence = '', after = ''] of text.matchAll(FENCE)) {
    if (open === '') {
      // Backticks later in the line make it code within a sentence.
      if (fence.startsWith('~') || !after.includes('`')) open = fence;
    } else if (fence.startsWith(open) && after.trim() === '') {
      open = '';
    }
  }
  return open !== '';
}

/**
 * The text to show of a finished answer. Some models end theirs with a list of
 * sources of their own, even when told not to. Where the panel lists the pages
 * itself, a last part that holds nothing but such a list is left out. The
 * answer itself keeps it: only what is shown gets shorter.
 */
export function shownAnswer(text: string, report: SearchReport | undefined): string {
  if (!report || report.sources.length === 0) return text;
  let links = 0;
  // From the last line up, so a long answer costs no more than its last part.
  for (let end = text.length; end > 0;) {
    const start = text.lastIndexOf('\n', end - 1) + 1;
    const line = text.slice(start, end);
    if (SOURCES_LINE.test(line.trimEnd())) {
      const kept = text.slice(0, start).trimEnd();
      return links === 0 || kept === '' || endsInCode(kept) ? text : kept;
    }
    if (line.trim() !== '') {
      if (!holdsOnlyLinks(line)) return text;
      links += 1;
    }
    end = start - 1;
  }
  return text;
}
