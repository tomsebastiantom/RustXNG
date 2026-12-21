// SPDX-License-Identifier: AGPL-3.0-or-later
//! Hostile and awkward documents must parse correctly within fixed bounds.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use http_body_util::BodyExt;
use rustxng::aggregator::Searcher;
use rustxng::budget::{Tokenizer, count_tokens};
use rustxng::content::{
    MAX_HTML_DEPTH, chunk_markdown, main_markdown, main_text_limited, parse_html, render_document,
};
use rustxng::engine::xml::{self, XmlDocument};
use rustxng::engine::xpath::{Node, XPath, XmlNode};
use rustxng::engine::{Engine, EngineItem, EngineRegistry, EngineResponse};
use rustxng::engines::arxiv::Arxiv;
use rustxng::extract::{Record, records_from_document};
use rustxng::fetch::PageReader;
use rustxng::query::Query;
use rustxng::settings::{EngineConfig, Settings};
use rustxng::web::{AppState, router};
use scraper::Html;
use tower::ServiceExt;

const MIB: usize = 1024 * 1024;

/// Counts live heap bytes per thread, so parallel tests do not mix.
struct CountingAllocator;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn count(bytes: isize) {
    let _ = LIVE.try_with(|live| {
        live.set(live.get() + bytes);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(live.get())));
    });
}

// SAFETY: every call is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        // SAFETY: the caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count(-(layout.size() as isize));
        // SAFETY: the caller upholds the contract of `dealloc`.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// Runs `work` and returns its result with the extra heap it needed at most.
fn peak_bytes<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let before = LIVE.with(Cell::get);
    PEAK.with(|peak| peak.set(before));
    let result = work();
    (result, (PEAK.with(Cell::get) - before).max(0) as usize)
}

fn record_bytes(records: &[Record]) -> usize {
    let fields = records.iter().flat_map(|record| &record.fields);
    fields.map(|(name, value)| name.len() + value.len()).sum()
}

fn assert_bounded(records: &[Record]) {
    assert!(record_bytes(records) <= MIB, "{}", record_bytes(records));
    for record in records {
        assert!(record.fields.len() <= 256, "{}", record.fields.len());
        for (name, value) in &record.fields {
            assert!(name.chars().count() <= 256, "{} chars", name.len());
            assert!(value.chars().count() <= 2_000);
        }
    }
}

#[test]
fn hostile_json_ld_extracts_within_fixed_bounds() {
    // Every element would repeat the whole key path.
    let long_key = format!(
        r#"{{"name":"kept","{}":[{}1]}}"#,
        "k".repeat(500_000),
        "1,".repeat(250_000)
    );
    let many_fields = format!(
        "{{{}\"last\":1}}",
        (0..60_000)
            .map(|i| format!("\"field{i}\":\"v\","))
            .collect::<String>()
    );
    let deep = format!(
        r#"{{"name":"kept","d":{}1{}}}"#,
        r#"{"a":"#.repeat(100),
        "}".repeat(100)
    );
    let graph = format!(
        r#"{{"@graph":[{}{{"name":"last"}}]}}"#,
        format!(r#"{{"name":"kept","text":"{}"}},"#, "x".repeat(1_900)).repeat(550)
    );
    for (json, has_name) in [
        (long_key, true),
        (many_fields, false),
        (deep, true),
        (graph, true),
    ] {
        let html = format!(r#"<script type="application/ld+json">{json}</script>"#);
        let document = Html::parse_document(&html);
        let started = Instant::now();
        let (records, peak) =
            peak_bytes(|| records_from_document("https://example.test/", &document, 1_000));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(peak < 64 * MIB, "{peak} bytes");
        assert!(!records.is_empty());
        assert_eq!(records[0].source, "jsonld");
        assert_eq!(records[0].fields.contains_key("name"), has_name);
        assert_bounded(&records);
    }
}

#[test]
fn hostile_tables_and_lists_extract_within_fixed_bounds() {
    let wide = format!(
        "<table><tr>{}</tr><tr>{}</tr></table>",
        (0..60_000).map(|i| format!("<th>h{i}")).collect::<String>(),
        "<td>v".repeat(60_000)
    );
    // Each row would repeat both half-megabyte names.
    let long_names = format!(
        "<table><tr><th>{0}a<th>{0}b</tr>{1}</table>",
        "n".repeat(300_000),
        "<tr><td>1<td>2</tr>".repeat(20_000)
    );
    let long_terms = format!(
        "<dl>{}</dl>",
        format!("<dt>{}<dd>v", "t".repeat(2_000)).repeat(500)
    );
    let nested_lists = format!(
        "{}{}",
        "<dl><dt>t<dd>v".repeat(240),
        "<i>x</i>".repeat(60_000)
    );
    let nested_tables = format!(
        "{}{}",
        "<table><tr><th>a<th>b<tr><td>1<td>".repeat(120),
        "<i>x</i>".repeat(60_000)
    );
    for html in [wide, long_names, long_terms, nested_lists, nested_tables] {
        let document = parse_html(&html).unwrap();
        let started = Instant::now();
        let (records, peak) =
            peak_bytes(|| records_from_document("https://example.test/", &document, 201));
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
        assert!(peak < 64 * MIB, "{peak} bytes");
        assert!(!records.is_empty() && records.len() <= 201);
        assert!(records.iter().all(|record| record.source != "document"));
        assert_bounded(&records);
    }
}

/// Nests `levels` copies of the element in `seed` around `bottom`.
///
/// Built directly: the parser itself is quadratic in the depth.
fn nested(seed: &str, levels: usize, bottom: &str) -> Html {
    let mut html = Html::parse_document(&format!("<body><main><u></u>{seed}</main>"));
    let pick = |html: &Html, css: &str| {
        let selector = scraper::Selector::parse(css).unwrap();
        html.select(&selector).next().map(|element| element.id())
    };
    let chain: Vec<scraper::Node> = {
        let first = pick(&html, "u + *").unwrap();
        let mut chain = vec![html.tree.get(first).unwrap().value().clone()];
        let mut at = html.tree.get(first).unwrap();
        while let Some(child) = at.first_child() {
            chain.push(child.value().clone());
            at = child;
        }
        chain
    };
    let bottom = Html::parse_fragment(bottom);
    let mut at = pick(&html, "main").unwrap();
    for _ in 0..levels {
        for node in &chain {
            at = html.tree.get_mut(at).unwrap().append(node.clone()).id();
        }
    }
    let root = bottom.root_element().id();
    let children: Vec<_> = bottom.tree.get(root).unwrap().children().collect();
    for child in children {
        let mut parent = html.tree.get_mut(at).unwrap();
        let copied = parent.append(child.value().clone()).id();
        if let Some(text) = child.first_child() {
            html.tree
                .get_mut(copied)
                .unwrap()
                .append(text.value().clone());
        }
    }
    html
}

#[test]
fn deeply_nested_quotes_and_lists_render_bounded_markdown() {
    // As many levels as 512 KiB of `<blockquote>` and 360 KB of `<ul><li>`.
    for (seed, levels) in [
        ("<blockquote>q</blockquote>", 43_690),
        ("<ul><li>i</li></ul>", 45_000),
    ] {
        let document = nested(seed, levels, "<p>bottom</p>");
        for max in [4_000, usize::MAX] {
            let started = Instant::now();
            let (markdown, peak) = peak_bytes(|| main_markdown(&document, None, max));
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{:?}",
                started.elapsed()
            );
            assert!(peak < 64 * MIB, "{peak} bytes");
            assert!(markdown.chars().count() <= max);
            assert!(!markdown.is_empty());
            let deepest = markdown
                .lines()
                .map(|line| line.len() - line.trim_start_matches(['>', ' ']).len());
            assert!(deepest.max().unwrap() <= 32);
        }
    }
    // Depth is clamped, not the text below it.
    let document = nested("<blockquote></blockquote>", 100, "<p>bottom</p>");
    let expected = format!("{}bottom", "> ".repeat(16));
    assert_eq!(main_markdown(&document, None, usize::MAX), expected);
}

#[test]
fn a_rendering_limit_cuts_like_truncating_the_whole_document() {
    let block = "<h2>Title</h2><p>Some prose here.</p><blockquote><p>one</p><ul><li>a<li>b</ul></blockquote>\
                 <ol><li>x<br>y<li>z</ol><pre>code\n  more</pre><table><tr><th>k<th>v<tr><td>1<td>2</table>";
    let document = Html::parse_document(&format!("<main>{}</main>", block.repeat(3)));
    let whole = main_markdown(&document, None, usize::MAX);
    assert!(!whole.ends_with('…'), "{whole}");
    for max in 1..whole.chars().count() {
        let cut = main_markdown(&document, None, max);
        assert!(
            cut.chars().count() <= max && cut.ends_with(['…', '`']),
            "{max}: {cut}"
        );
        let lines: Vec<&str> = cut.lines().collect();
        // All lines before the cut are those of the whole document.
        let intact = lines.len().saturating_sub(2);
        assert!(
            whole
                .lines()
                .take(intact)
                .eq(lines[..intact].iter().copied()),
            "{max}"
        );
    }
    let length = whole.chars().count();
    assert_eq!(main_markdown(&document, None, length), whole);
}

#[test]
fn list_numbers_saturate_instead_of_overflowing() {
    let max = usize::MAX;
    let document = Html::parse_document(&format!(
        "<main><ol start={max}><li>a<li>b</ol><ol><li value={max}>c<li>d</ol></main>"
    ));
    let markdown = main_markdown(&document, None, usize::MAX);
    assert_eq!(
        markdown,
        format!("{max}. a\n{max}. b\n\n{max}. c\n{max}. d")
    );
}

#[test]
fn chrome_checks_do_not_walk_the_ancestors_of_every_element() {
    let bottom = format!(
        "{}<p>kept</p>",
        "<header>x</header><footer>y</footer>".repeat(10_000)
    );
    let document = nested("<div></div>", 20_000, &bottom);
    let started = Instant::now();
    let text = main_text_limited(&document, usize::MAX);
    let markdown = main_markdown(&document, None, usize::MAX);
    // Headers of an article belong to it; its footers do not.
    assert!(text.starts_with("x\nx") && text.ends_with("kept") && !text.contains('y'));
    assert!(markdown.ends_with("kept") && !markdown.contains('y'));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn quotation_attributions_survive_at_any_depth() {
    let html = "<body><header>site</header><div><figure><div><footer>by A</footer></div></figure></div>\
                <blockquote><header>intro</header><pre>code <footer>by B</footer></pre></blockquote>\
                <footer>legal</footer></body>";
    let text = main_text_limited(&Html::parse_document(html), usize::MAX);
    assert_eq!(text, "by A\nintro\ncode by B");
}

#[test]
fn excessive_html_nesting_is_refused_before_it_is_parsed() {
    for unit in [
        "<div>",
        "<blockquote>",
        "<ul><li>",
        "<table><tr><td>",
        "<svg><g>",
        "<object><p>",
        "<x-y>",
        "<span><div></span>",
        "<template><div><tr>",
    ] {
        let html = unit.repeat(MIB / unit.len());
        let started = Instant::now();
        let error = parse_html(&html).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2), "{unit}");
        assert!(error.contains("deeper than 512"), "{unit}: {error}");
        assert_eq!(rustxng::crawl::error_kind(&error), "body");
    }
    // Few bytes per block, but each reopens all the unclosed formatting.
    let formats: String = (0..400).map(|i| format!("<b id={i}>")).collect();
    let error = parse_html(&format!("<p>{formats}{}", "<p>x".repeat(200_000))).unwrap_err();
    assert!(error.contains("unclosed formatting"), "{error}");
}

/// Parses `html`, which must be refused for its attributes within a second.
fn assert_attribute_bomb_is_refused(label: &str, html: &str) {
    let started = Instant::now();
    let error = match parse_html(html) {
        Ok(_) => panic!("{label} was accepted"),
        Err(error) => error,
    };
    assert!(started.elapsed() < Duration::from_secs(1), "{label}");
    assert!(error.contains("too many attributes"), "{label}: {error}");
    assert_eq!(rustxng::crawl::error_kind(&error), "body");
}

#[test]
fn attribute_bombs_are_refused_before_they_are_parsed() {
    let mut attributes = String::with_capacity(4 * MIB);
    for index in 0.. {
        attributes.push_str(&format!(" a{index:x}"));
        if attributes.len() >= 4 * MIB {
            break;
        }
    }
    for (label, html) in [
        ("start tag", format!("<p{attributes}>x</p>")),
        (
            "slash separated",
            format!("<p{}>", attributes.replace(' ', "/")),
        ),
        ("unterminated tag", format!("<p{attributes}")),
        ("end tag", format!("<p>x</p{attributes}>")),
        ("raw text end tag", format!("<style></style{attributes}>")),
        ("foreign element", format!("<svg><g{attributes}/></svg>")),
        (
            "script in a frameset",
            format!("<frameset><script><p{attributes}>"),
        ),
        (
            "script in a late frameset",
            format!(
                "<template><frameset><textarea><x a=\"</textarea></template>\
                 <frameset><script><p{attributes}>"
            ),
        ),
    ] {
        assert_attribute_bomb_is_refused(label, &html);
    }

    // Each tag is small; the parser merges them all into one element.
    for root in ["body", "html", "BODY"] {
        let repeated: String = (0..4 * MIB / 16)
            .map(|index| format!("<{root} x{index:07x}>"))
            .collect();
        assert_attribute_bomb_is_refused(root, &repeated);
        assert_attribute_bomb_is_refused(root, &format!("<frameset>{repeated}"));
    }
}

#[test]
fn ordinary_attribute_counts_are_accepted() {
    let attributes = |count: usize| (0..count).map(|i| format!(" a{i}=1")).collect::<String>();
    let full = attributes(256);
    parse_html(&format!("<p{full}>x</p>").repeat(100)).unwrap();
    parse_html(&format!("<html{full}><body{full}><p>x</p></body></html>")).unwrap();
    assert!(parse_html(&format!("<p{}>", attributes(257))).is_err());
    assert!(parse_html(&format!("<html{full}><body{full}><body z>")).is_err());

    // Text that only looks like a tag has no attributes.
    let words = " word".repeat(10_000);
    for text in [
        format!("<script>if (a<b{words}) {{}}</script>"),
        format!("<!-- <p{words}> -->"),
        format!("<p title='<p{words}>'>x</p>"),
        format!("<p>1 < 2{words}</p>"),
    ] {
        parse_html(&text).unwrap_or_else(|error| panic!("{text:.40}: {error}"));
    }
}

#[test]
fn legal_markup_without_end_tags_is_not_mistaken_for_nesting() {
    for unit in [
        "<p>text",
        "<p><b>text",
        "<p><font color=red>text",
        "<ul><li>a<li>b<li>c</ul>",
        "<dl><dt>a<dd>b</dl>",
        "<table><tr><td>a<td>b<tr><td>c</table>",
        "<h2>a</h2><br><hr><img src=x><input>",
        "<a href=x>a",
        "<select><option>a<option>b</select>",
        "<svg><path d=M0/><g><title>t</title></g></svg>",
        "<script>'<div>' + '<!--<script>' + '</script>-->'</script>",
        "<!-- <div> --><style>a > b {}</style>",
        "<div title='a>b' class=\"<div>\">x</div>",
        "<template><tr><td>x</td></tr></template>",
        "<b><i>x</b></i>",
        "<form><div></form></div>",
    ] {
        parse_html(&unit.repeat(5_000)).unwrap_or_else(|error| panic!("{unit}: {error}"));
    }
    let rows = "<tr><td>a<td>b".repeat(5_000);
    parse_html(&format!("<table>{rows}</table>")).unwrap();
    let deep = format!("{}x{}", "<div>".repeat(500), "</div>".repeat(500));
    assert_eq!(main_text_limited(&parse_html(&deep).unwrap(), 10), "x");
}

#[test]
fn only_real_frameset_tags_count_towards_the_nesting_limit() {
    let many = "<frameset>".repeat(257);
    for shallow in [
        format!("<!-- {many} --><p>x</p>"),
        format!("<script>{many}</script><p>x</p>"),
        format!("<style>{many}</style><p>x</p>"),
        format!("<textarea>{many}</textarea><p>x</p>"),
        format!("<title>{many}</title><p>x</p>"),
        format!("<xmp>{many}</xmp><p>x</p>"),
        format!("<p title='{many}'>x</p>"),
        format!("<frameset><frame></frameset><!-- {many} -->"),
        format!("<frameset><noframes>{many}</noframes></frameset>"),
    ] {
        let html = parse_html(&shallow).unwrap_or_else(|error| panic!("{shallow:.60}: {error}"));
        assert!(depth_of(&html) < 10, "{shallow:.60}");
    }
    // Inside a frameset these are no text-only elements: the tags are real.
    for deep in [
        many.clone(),
        format!("<frameset><textarea>{many}"),
        format!("<frameset><script>{many}</script>"),
        format!("<frameset><textarea><x a=\"</textarea><!--\">{many}"),
        format!("<template><frameset><textarea><x a=\"</textarea></template>{many}"),
    ] {
        let error = parse_html(&deep).unwrap_err();
        assert!(error.contains("deeper than 512"), "{deep:.60}: {error}");
    }
}

#[test]
fn markdown_stays_within_its_byte_ceiling() {
    const CEILING: usize = 8 * MIB;
    let line = "漢".repeat(1_000);
    let prose = format!("<main>{}</main>", format!("<p>{line}</p>").repeat(2_900));
    let code = format!(
        "<main><pre>{}</pre></main>",
        format!("{line}\n").repeat(2_900)
    );
    for page in [prose, code] {
        let document = Html::parse_document(&page);
        for max in [5_000_000, usize::MAX] {
            let markdown = main_markdown(&document, None, max);
            assert!(markdown.len() <= CEILING, "{} bytes", markdown.len());
            assert!(markdown.len() > CEILING - 8_192, "{} bytes", markdown.len());
            assert!(markdown.ends_with(['…', '`']));
        }
        let short = main_markdown(&document, None, 2_500);
        assert!(short.chars().count() <= 2_500 && short.len() > 4_500);
    }
    // One narrow character after a wide one that no longer fits is no excuse.
    let filler = "x".repeat(CEILING - 4);
    for (tail, whole) in [("é", true), ("漢é", false)] {
        let document = Html::parse_document(&format!("<main><p>{filler}</p><p>{tail}</p></main>"));
        let markdown = main_markdown(&document, None, usize::MAX);
        assert!(markdown.len() <= CEILING);
        assert_eq!(markdown.ends_with(tail), whole);
    }
}

fn depth_of(html: &Html) -> usize {
    let mut pending = vec![(html.tree.root(), 0)];
    let mut deepest = 0;
    while let Some((node, depth)) = pending.pop() {
        deepest = deepest.max(depth);
        let below = node.children();
        pending.extend(below.map(|child| (child, depth + usize::from(child.value().is_element()))));
    }
    deepest
}

#[test]
fn the_nesting_guard_agrees_with_the_parser_on_tag_soup() {
    const TAGS: &[&str] = &[
        "p",
        "li",
        "ul",
        "dd",
        "dl",
        "div",
        "h1",
        "b",
        "a",
        "nobr",
        "font",
        "span",
        "button",
        "form",
        "object",
        "select",
        "option",
        "ruby",
        "rt",
        "table",
        "caption",
        "tbody",
        "tr",
        "td",
        "template",
        "svg",
        "math",
        "mi",
        "foreignObject",
        "title",
        "br",
        "input",
        "style",
        "script",
        "frameset",
    ];
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as usize % below
    };
    for _ in 0..400 {
        let unit: String = (0..1 + next(5))
            .map(|_| {
                let tag = TAGS[next(TAGS.len())];
                match next(8) {
                    0..=3 => format!("<{tag}>"),
                    4 => format!("<{tag} id=1/>"),
                    5 | 6 => format!("</{tag}>"),
                    _ => "x".to_string(),
                }
            })
            .collect();
        let html = unit.repeat(700);
        let deepest = depth_of(&Html::parse_document(&html));
        match parse_html(&html) {
            Ok(_) => assert!(deepest <= MAX_HTML_DEPTH + 8, "missed {deepest}: {unit}"),
            // Framesets are only counted, so they are overestimated.
            Err(_) if unit.contains("frameset") => {}
            Err(_) => assert!(deepest + 10 >= MAX_HTML_DEPTH, "refused {deepest}: {unit}"),
        }
    }
}

#[test]
fn deeply_nested_xml_is_an_error_not_a_stack_overflow() {
    let deep = format!("{}{}", "<a>".repeat(100_000), "</a>".repeat(100_000));
    assert_eq!(deep.len(), 700_000);
    assert!(xml::parse(&deep).unwrap_err().contains("deeper than 128"));
    assert!(XmlDocument::parse(&deep).is_none());
    let nest = |levels: usize| format!("{}{}", "<a>".repeat(levels), "</a>".repeat(levels));
    assert!(xml::parse(&nest(128)).is_ok());
    assert!(xml::parse(&nest(129)).is_err());
    assert!(xml::parse(&format!("{}<a/>{}", "<a>".repeat(128), "</a>".repeat(128))).is_err());
}

fn xml_texts(expression: &str, document: &XmlDocument) -> Vec<String> {
    let path = XPath::parse(expression).unwrap();
    path.select_xml(document)
        .iter()
        .map(XmlNode::text)
        .collect()
}

fn html_texts(expression: &str, document: &Html) -> Vec<String> {
    let path = XPath::parse(expression).unwrap();
    path.select(document).iter().map(Node::text).collect()
}

#[test]
fn mixed_xml_content_keeps_its_order() {
    let document = xml::parse(
        "<r><title>First <b>middle</b> last</title><t><a>1</a>2<b>3<c>4</c>5</b>&amp;<d/>6</t></r>",
    )
    .unwrap();
    assert_eq!(xml_texts("//title", &document), ["First middle last"]);
    assert_eq!(xml_texts("//t/text()", &document), ["1 2 3 4 5 & 6"]);
}

#[test]
fn positional_predicates_count_within_each_context_node() {
    let markup = "<r><ul><li k='1'>a</li><li>b</li><li k='1'>c</li></ul><ul><li>d</li><li k='1'>e</li></ul></r>";
    let html = Html::parse_document(markup);
    let xml = xml::parse(markup).unwrap();
    for (expression, expected) in [
        ("//ul/li[1]", &["a", "d"][..]),
        ("//ul/li[last()]", &["c", "e"]),
        ("//ul/li[2]", &["b", "e"]),
        ("//li[1]", &["a", "d"]),
        ("//ul[2]/li[1]", &["d"]),
        ("//ul/li[9]", &[]),
        ("//ul/li[0]", &[]),
        ("//ul/li[@k][last()]", &["c", "e"]),
        ("//ul/li[1][@k]", &["a"]),
        // A parenthesised path is indexed as one result.
        ("(//ul/li)[1]", &["a"]),
        ("(//ul/li)[last()]", &["e"]),
        ("(//ul/li[1])[2]", &["d"]),
        ("(//li/@k)[last()]", &["1"]),
    ] {
        assert_eq!(html_texts(expression, &html), expected, "{expression}");
        assert_eq!(xml_texts(expression, &xml), expected, "{expression}");
    }
}

#[test]
fn nested_contexts_select_each_node_once_in_document_order() {
    let markup = "<r><div><p>1</p><div><p>2</p></div><p>3</p></div><p>4</p></r>";
    let expected = ["1", "2", "3"];
    assert_eq!(
        html_texts("//div//p", &Html::parse_document(markup)),
        expected
    );
    assert_eq!(
        xml_texts("//div//p", &xml::parse(markup).unwrap()),
        expected
    );
}

#[test]
fn an_absolute_xml_child_step_selects_only_the_document_element() {
    let document = xml::parse("<r>a<r>b<r>c</r></r></r>").unwrap();
    for (expression, expected) in [
        ("/r", &["a b c"][..]),
        ("./r", &["a b c"]),
        ("/*", &["a b c"]),
        ("/r/r", &["b c"]),
        ("/r/r/r", &["c"]),
        ("/r/r/r/r", &[]),
        ("/r//r", &["b c", "c"]),
        ("//r", &["a b c", "b c", "c"]),
        ("(/r)[last()]", &["a b c"]),
    ] {
        assert_eq!(xml_texts(expression, &document), expected, "{expression}");
    }
}

#[test]
fn arxiv_fields_keep_character_references_and_their_spaces() {
    let feed = r#"<?xml version="1.0"?>
<feed xmlns="http://www.w3.org/2005/Atom" xmlns:arxiv="http://arxiv.org/schemas/atom"><entry>
  <id>
    http://arxiv.org/abs/2401.00001v1
  </id>
  <title>  P &lt; NP &amp; Schr&#246;dinger&#x2019;s &#xE9;tude </title>
  <summary>a &gt; b, literal &amp;lt; stays</summary>
  <author><name> Erd&#337;s &amp; R&#233;nyi </name></author>
  <arxiv:comment>5 pages &amp; 2 figures</arxiv:comment>
  <arxiv:journal_ref><![CDATA[J. A&B]]> 1</arxiv:journal_ref>
</entry></feed>"#;
    let engine =
        Arxiv::from_config(&EngineConfig::new("arxiv", "arxiv", "arx", &["science"])).unwrap();
    let response = EngineResponse::new(
        200,
        "https://export.arxiv.org/api/query",
        feed.as_bytes().to_vec(),
    );
    let query = Query::parse("x", &EngineRegistry::default(), &[]);
    let items = engine.parse(&response, &query).unwrap();
    let [EngineItem::Result(result)] = items.as_slice() else {
        panic!("expected one result");
    };
    assert_eq!(result.url, "https://arxiv.org/abs/2401.00001");
    assert_eq!(result.title, "P < NP & Schrödinger’s étude");
    assert_eq!(result.content, "a > b, literal &lt; stays");
    assert_eq!(result.author.as_deref(), Some("Erdős & Rényi"));
    assert_eq!(result.metadata["comments"], "5 pages & 2 figures");
    assert_eq!(result.metadata["journal"], "J. A&B 1");
}

#[test]
fn chunks_keep_characters_that_cost_more_than_the_cap() {
    let markdown = "a 𐍈 b\n\n🜁🜂 end 𒀀\n";
    for tokenizer in [Tokenizer::Cl100kBase, Tokenizer::O200kBase] {
        assert!(count_tokens("𐍈", tokenizer) > 2);
        let chunks = chunk_markdown(markdown, 1, 0, tokenizer);
        let joined: String = chunks.iter().map(|chunk| chunk.text.as_str()).collect();
        assert_eq!(joined, markdown);
        let mut offset = 0;
        for chunk in &chunks {
            assert_eq!(chunk.char_start, offset);
            assert_eq!(chunk.token_count, count_tokens(&chunk.text, tokenizer));
            assert!(
                chunk.token_count <= 2 || chunk.text.chars().count() == 1,
                "{chunk:?}"
            );
            offset = chunk.char_end;
        }
    }
}

#[test]
fn quoted_csv_whitespace_is_data_in_records_only() {
    let csv = "name , code\r\n\"  two  spaces \" , plain \r\n\"line\n  break\",\"\tx\" \r\n\" \",y";
    let document = render_document("text/csv", csv, 10_000);
    assert_eq!(document.records[0]["name"], "  two  spaces ");
    assert_eq!(document.records[0]["code"], "plain");
    assert_eq!(document.records[1]["name"], "line\n  break");
    assert_eq!(document.records[1]["code"], "\tx");
    assert_eq!(document.records[2]["name"], " ");
    assert_eq!(
        document.markdown,
        "| name | code |\n| --- | --- |\n| two spaces | plain |\n| line break | x |\n|  | y |"
    );
}

#[test]
fn sitemaps_cut_inside_an_element_are_errors() {
    use rustxng::crawl::sitemap_locations;
    let whole = "<urlset><url><loc>https://example.test/a</loc></url></urlset>";
    assert_eq!(sitemap_locations(whole.as_bytes(), 10).unwrap().1.len(), 1);
    for cut in ["</urlset>", "</url></urlset>", "</loc></url></urlset>"] {
        let partial = whole.strip_suffix(cut).unwrap();
        assert!(
            sitemap_locations(partial.as_bytes(), 10).is_err(),
            "{partial}"
        );
    }
}

#[test]
fn a_zero_link_limit_returns_no_links() {
    use rustxng::crawl::{crawlable_links_limited, page_links_limited};
    let html = Html::parse_document("<a href=/a>a</a><a href=/b>b</a>");
    let base = url::Url::parse("https://example.test/").unwrap();
    for limit in 0..4 {
        let expected = limit.min(2);
        assert_eq!(page_links_limited(&html, &base, limit).len(), expected);
        assert_eq!(crawlable_links_limited(&html, &base, limit).len(), expected);
    }
}

/// A site on loopback and the application reading it as `example.com`.
struct Site {
    app: Router,
    base: String,
    paths: Arc<Mutex<Vec<String>>>,
}

impl Site {
    async fn serve(page: impl Fn(&str) -> Response + Clone + Send + Sync + 'static) -> Self {
        let paths = Arc::new(Mutex::new(Vec::new()));
        let log = paths.clone();
        let upstream = Router::new().fallback(get(move |uri: Uri| {
            log.lock().unwrap().push(uri.path().to_string());
            let response = match uri.path() {
                "/robots.txt" => "User-agent: *\nAllow: /\n".into_response(),
                path => page(path),
            };
            async move { response }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address: SocketAddr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let mut settings = Settings::defaults();
        settings.engines = Vec::new();
        settings.search.wikipedia_index_path = String::new();
        settings.search.local_index_path = String::new();
        settings.server.secret_key = "test".to_string();
        let mut searcher = Searcher::new(settings).unwrap();
        searcher.page_reader = PageReader::new(
            &searcher.settings.outgoing,
            &[("example.com".into(), address)],
        )
        .unwrap();
        Self {
            app: router(AppState::new(searcher)),
            base: format!("http://example.com:{}", address.port()),
            paths,
        }
    }

    async fn get(
        &self,
        endpoint: &str,
        path: &str,
        extra: &str,
    ) -> (StatusCode, serde_json::Value) {
        let page = format!("{}{path}", self.base);
        let page: String = url::form_urlencoded::byte_serialize(page.as_bytes()).collect();
        let request = Request::builder()
            .uri(format!("{endpoint}?url={page}{extra}"))
            .body(Body::empty())
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body).unwrap())
    }
}

fn html(body: String) -> Response {
    ([(header::CONTENT_TYPE, "text/html")], body).into_response()
}

#[tokio::test]
async fn every_page_endpoint_refuses_hostile_nesting() {
    let site = Site::serve(|path| match path {
        "/deep" => html("<div>".repeat(200_000)),
        "/" => html("<p>Home.</p><a href=/deep>deep</a>".into()),
        _ => StatusCode::NOT_FOUND.into_response(),
    })
    .await;
    let started = Instant::now();
    for endpoint in ["/scrape", "/extract"] {
        let (status, json) = site.get(endpoint, "/deep", "").await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{json}");
        assert_eq!(json["error_kind"], "body", "{json}");
        assert!(
            json["error"].as_str().unwrap().contains("nest deeper"),
            "{json}"
        );
    }
    let (status, json) = site.get("/crawl", "/", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["pages"][0]["status"], "ok", "{json}");
    assert_eq!(json["pages"][1]["error_kind"], "body", "{json}");
    let (status, json) = site.get("/map", "/deep", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(json["errors"].to_string().contains("nest deeper"), "{json}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

/// `#[tokio::test]` has one thread, so parsing on it would stop the ticker.
#[tokio::test]
async fn parsing_does_not_block_the_async_workers() {
    let page = format!(
        "<main>{}</main>",
        "<p>Some <b>prose</b> with <a href=/x>links</a>.</p>".repeat(40_000)
    );
    let site = Site::serve(move |_| html(page.clone())).await;
    for endpoint in ["/extract", "/map"] {
        let longest = Arc::new(AtomicUsize::new(0));
        let gap = longest.clone();
        let ticker = tokio::spawn(async move {
            let mut last = Instant::now();
            loop {
                tokio::time::sleep(Duration::from_millis(1)).await;
                gap.fetch_max(last.elapsed().as_millis() as usize, Ordering::Relaxed);
                last = Instant::now();
            }
        });
        let started = Instant::now();
        let (status, json) = site.get(endpoint, "/", "").await;
        let elapsed = started.elapsed().as_millis() as usize;
        ticker.abort();
        assert_eq!(status, StatusCode::OK, "{json}");
        let longest = longest.load(Ordering::Relaxed);
        assert!(
            longest * 2 < elapsed,
            "{endpoint}: blocked {longest} of {elapsed} ms"
        );
    }
}

#[tokio::test]
async fn converging_redirects_spend_the_page_budget() {
    let site = Site::serve(|path| match path {
        "/" => html(
            (0..60)
                .map(|i| format!("<a href=/r{i}>{i}</a>"))
                .collect::<String>()
                + "<p>Seed.",
        ),
        "/same" => html("<p>The one page.</p>".into()),
        _ => (StatusCode::FOUND, [(header::LOCATION, "/same")]).into_response(),
    })
    .await;
    let (status, json) = site.get("/crawl", "/", "&limit=5&depth=3").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["pages"].as_array().unwrap().len(), 2, "{json}");
    assert_eq!(json["truncated"], true, "{json}");
    let paths = site.paths.lock().unwrap();
    let redirects = paths
        .iter()
        .filter(|path| path.starts_with("/r") && *path != "/robots.txt");
    assert_eq!(redirects.count(), 4, "{paths:?}");
}

#[tokio::test]
async fn path_patterns_are_compiled_within_a_size_limit() {
    let site = Site::serve(|_| html("<p>Page.</p>".into())).await;
    let encoded = |pattern: &str| -> String {
        url::form_urlencoded::byte_serialize(pattern.as_bytes()).collect()
    };
    for name in ["include_paths", "exclude_paths"] {
        let bomb = format!("&{name}={}", encoded("((a{60}){60}){60}"));
        let (status, json) = site.get("/crawl", "/", &bomb).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
        assert!(json["error"].as_str().unwrap().contains(name), "{json}");
    }
    for pattern in [
        r"^/docs/\w+$",
        r"^/\d{4}/\d{2}/",
        r"(?i)^/blog/[\w-]+/\w+",
        r"\.(pdf|html?)$",
    ] {
        let extra = format!("&include_paths={}", encoded(pattern));
        let (status, json) = site.get("/crawl", "/", &extra).await;
        assert_eq!(status, StatusCode::OK, "{pattern}: {json}");
    }
}
