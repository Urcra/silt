//! A web page's readable part as Markdown: its article when Readability
//! finds one, else its body without what's only for navigating or for
//! scripts.

use dom_smoothie::Readability;

/// What a page reads as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub title: Option<String>,
    pub markdown: String,
}

/// Tags whose content is never the page's text.
const SKIPPED: [&str; 14] = [
    "script", "style", "noscript", "template", "svg", "canvas", "iframe", "nav", "header", "footer", "aside", "form", "button",
    "head",
];

/// How deep a page's elements may nest. Parsing and Readability take time
/// growing with the square of the depth, which no real page comes near: a
/// page nested deeper skips Readability, what's deeper is left out, and a
/// page whose tags reach past [`MOST_ROUGH_DEPTH`] isn't parsed at all.
const MOST_DEPTH: usize = 256;
const MOST_ROUGH_DEPTH: usize = 1024;
/// Elements that hold nothing, or that close by themselves, which an
/// estimate of depth from the tags alone doesn't count.
const NOT_NESTING: [&str; 25] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr", "p", "li", "dt", "dd",
    "tr", "td", "th", "option", "tbody", "thead", "tfoot", "colgroup",
];

/// How deep `html`'s tags nest, estimated from the tags alone, in one pass.
fn rough_depth(html: &str) -> usize {
    let lower = html.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let (mut depth, mut deepest, mut at) = (0_usize, 0, 0);
    while let Some(found) = lower[at..].find('<') {
        at += found + 1;
        match bytes.get(at) {
            Some(b'/') => depth = depth.saturating_sub(1),
            Some(letter) if letter.is_ascii_alphabetic() => {
                let name_end = lower[at..].find(|c: char| !c.is_ascii_alphanumeric()).map_or(lower.len(), |end| at + end);
                let name = &lower[at..name_end];
                let tag_end = lower[name_end..].find('>').map_or(lower.len(), |end| name_end + end);
                if name == "script" || name == "style" {
                    at = lower[tag_end..].find(&format!("</{name}")).map_or(lower.len(), |end| tag_end + end);
                    continue;
                }
                if !NOT_NESTING.contains(&name) && !lower[..tag_end].ends_with('/') {
                    depth += 1;
                    deepest = deepest.max(depth);
                }
                at = tag_end;
            }
            _ => {}
        }
    }
    deepest
}

/// How deep `document`'s nodes nest, walked without recursion so a deep
/// page can't overflow the stack.
fn depth(document: &dom_query::Document) -> usize {
    let mut deepest = 0;
    let mut pending = vec![(document.root(), 0)];
    while let Some((node, depth)) = pending.pop() {
        deepest = deepest.max(depth);
        if let Some(sibling) = node.next_sibling() {
            pending.push((sibling, depth));
        }
        if let Some(child) = node.first_child() {
            pending.push((child, depth + 1));
        }
    }
    deepest
}

pub fn html_to_markdown(html: &str, url: Option<&str>) -> Page {
    if rough_depth(html) > MOST_ROUGH_DEPTH {
        return Page { title: None, markdown: tidy(&without_tags(html)) };
    }
    let document = dom_query::Document::from(html);
    let title = Some(document.select("title").text().trim().to_owned()).filter(|title| !title.is_empty());
    let article = (depth(&document) <= MOST_DEPTH)
        .then(|| Readability::with_document(document, url, None).ok()?.parse().ok())
        .flatten()
        .filter(|article| article.length > 0);
    let (title, content) = match article {
        Some(article) => {
            (Some(article.title.trim().to_owned()).filter(|title| !title.is_empty()).or(title), article.content.to_string())
        }
        None => (title, html.to_owned()),
    };
    let options = htmd::options::Options {
        bullet_list_marker: htmd::options::BulletListMarker::Dash,
        ul_bullet_spacing: 1,
        ol_number_spacing: 1,
        br_style: htmd::options::BrStyle::Backslash,
        pad_table_cells: false,
        nesting_depth_limit: htmd::options::NestingDepthLimit::Omit(MOST_DEPTH),
        ..htmd::options::Options::default()
    };
    let converter = htmd::HtmlToMarkdown::builder().skip_tags(SKIPPED.to_vec()).options(options).build();
    let markdown = converter.convert(&content).map(|markdown| tidy(&markdown)).unwrap_or_default();
    Page { title, markdown }
}

/// A page's text with its tags dropped, for one too deep to parse.
fn without_tags(html: &str) -> String {
    let mut text = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    text.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&")
}

/// Blank lines run together, and trailing spaces dropped.
fn tidy(markdown: &str) -> String {
    let mut tidied = String::with_capacity(markdown.len());
    let mut blank = 0;
    for line in markdown.lines().map(str::trim_end) {
        if line.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        tidied.push_str(line);
        tidied.push('\n');
    }
    tidied.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARTICLE: &str = r#"<!doctype html><html><head><title>Day 1 - Advent</title>
        <script>var tracking = 1;</script><style>body { color: red }</style></head>
        <body>
          <nav><a href="/">Home</a> <a href="/about">About</a></nav>
          <main><article>
            <h2>--- Day 1: Secret Entrance ---</h2>
            <p>The Elves have good news and bad news. The good news is that they've discovered project management!
            This has given them the tools they need to prevent their usual Christmas emergency.</p>
            <p>For example, suppose the attached document contained the following rotations:</p>
            <pre><code>L68
L30
R48</code></pre>
            <p>Following these rotations would cause the dial to move as follows, which is <em>exactly</em> what
            the <a href="/2026/day/1/input">puzzle input</a> needs, and what you need to find out.</p>
            <ul><li>The dial starts by pointing at 50.</li><li>It is rotated L68 to point at 82.</li></ul>
          </article></main>
          <footer>Copyright</footer>
        </body></html>"#;

    #[test]
    fn an_article_becomes_markdown_without_the_rest() {
        let page = html_to_markdown(ARTICLE, Some("https://adventofcode.com/2026/day/1"));
        assert!(page.markdown.contains("Day 1: Secret Entrance"), "{}", page.markdown);
        assert!(page.markdown.contains("L68\nL30\nR48"), "{}", page.markdown);
        assert!(page.markdown.contains("*exactly*") || page.markdown.contains("_exactly_"), "{}", page.markdown);
        assert!(page.markdown.contains("- The dial starts"), "{}", page.markdown);
        for left_out in ["tracking", "color: red", "Copyright", "About"] {
            assert!(!page.markdown.contains(left_out), "{left_out} in {}", page.markdown);
        }
        assert!(page.title.is_some_and(|title| title.contains("Day 1")));
    }

    #[test]
    fn a_page_with_no_article_keeps_its_body() {
        let page = html_to_markdown(
            "<html><head><title> Tiny </title></head><body><nav>Menu</nav><p>Just this.</p><script>x()</script></body></html>",
            None,
        );
        assert_eq!(page.markdown, "Just this.");
        assert_eq!(page.title.as_deref(), Some("Tiny"));
    }

    #[test]
    fn a_page_nested_without_end_is_read_quickly_and_without_overflowing() {
        let nested = |depth: usize| {
            format!("<html><body>{}<p>bottom</p>{}<p>top</p></body></html>", "<div>".repeat(depth), "</div>".repeat(depth))
        };
        let read = |html: String| {
            std::thread::Builder::new()
                .stack_size(2 << 20)
                .spawn(move || html_to_markdown(&html, None))
                .expect("a thread")
                .join()
                .expect("no overflow")
        };
        let started = std::time::Instant::now();
        let deep = read(nested(600));
        assert!(deep.markdown.contains("top") && !deep.markdown.contains("bottom"), "{}", deep.markdown);
        let deeper = read(nested(1_000_000));
        assert_eq!(deeper.markdown, "bottomtop");
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
    }

    #[test]
    fn depth_is_estimated_from_the_tags() {
        assert_eq!(rough_depth("<html><body><div><p>a<p>b<br><img src=x/></div></body></html>"), 3);
        assert_eq!(rough_depth("<div><script>for (i=0;i<n;i++) { if (a<b) {} }</script><x-y/></div>"), 1);
        assert_eq!(rough_depth("<DIV><Span>x</SPAN></div><!-- <a> --><a>"), 2);
    }

    #[test]
    fn blank_lines_run_together() {
        assert_eq!(tidy("a  \n\n\n\nb\n\n"), "a\n\nb");
    }
}
