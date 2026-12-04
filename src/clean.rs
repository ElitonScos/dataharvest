use ego_tree::NodeRef;
use scraper::{Html, Node};

const DROPPED_TAGS: &[&str] = &[
    "script", "style", "noscript", "svg", "iframe", "template", "link", "meta", "head",
];
const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "source", "track", "wbr",
];
const KEPT_ATTRIBUTES: &[&str] = &[
    "id",
    "class",
    "href",
    "src",
    "alt",
    "title",
    "name",
    "type",
    "value",
    "role",
    "aria-label",
    "datetime",
    "content",
];

pub struct Cleaned {
    pub title: Option<String>,
    pub html: String,
    pub truncated: bool,
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn keep_attribute(name: &str) -> bool {
    KEPT_ATTRIBUTES.contains(&name) || name.starts_with("data-")
}

fn write_node(node: NodeRef<Node>, out: &mut String) {
    match node.value() {
        Node::Text(text) => {
            let collapsed = collapse_whitespace(text);
            if !collapsed.is_empty() {
                out.push_str(&escape(&collapsed));
            }
        }
        Node::Element(element) => {
            let tag = element.name();
            if DROPPED_TAGS.contains(&tag) {
                return;
            }
            out.push('<');
            out.push_str(tag);
            let mut attributes: Vec<_> = element
                .attrs()
                .filter(|(name, value)| keep_attribute(name) && value.len() <= 300)
                .collect();
            attributes.sort_by_key(|(name, _)| *name);
            for (name, value) in attributes {
                out.push(' ');
                out.push_str(name);
                out.push_str("=\"");
                out.push_str(&escape(&collapse_whitespace(value)));
                out.push('"');
            }
            out.push('>');
            if VOID_TAGS.contains(&tag) {
                return;
            }
            for child in node.children() {
                write_node(child, out);
            }
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
        }
        Node::Document | Node::Fragment => {
            for child in node.children() {
                write_node(child, out);
            }
        }
        _ => {}
    }
}

fn truncate_at_char_boundary(text: &mut String, max_chars: usize) -> bool {
    match text.char_indices().nth(max_chars) {
        Some((index, _)) => {
            text.truncate(index);
            true
        }
        None => false,
    }
}

pub fn clean_html(html: &str, max_chars: usize) -> Cleaned {
    let document = Html::parse_document(html);
    let title = scraper::Selector::parse("title").ok().and_then(|selector| {
        document
            .select(&selector)
            .next()
            .map(|el| collapse_whitespace(&el.text().collect::<String>()))
            .filter(|t| !t.is_empty())
    });

    let body_selector = scraper::Selector::parse("body").expect("static selector");
    let mut out = String::new();
    match document.select(&body_selector).next() {
        Some(body) => write_node(*body, &mut out),
        None => write_node(document.tree.root(), &mut out),
    }

    let truncated = truncate_at_char_boundary(&mut out, max_chars);
    Cleaned {
        title,
        html: out,
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_noise_and_keeps_structure() {
        let html = r#"<html><head><title> Shop </title><style>p{}</style></head>
            <body><script>alert(1)</script>
            <div class="card" onclick="x()" data-id="7"><a href="/p/1">  Item   one </a><img src="a.png"></div>
            <!-- comment --></body></html>"#;
        let cleaned = clean_html(html, 10_000);
        assert_eq!(cleaned.title.as_deref(), Some("Shop"));
        assert_eq!(
            cleaned.html,
            r#"<body><div class="card" data-id="7"><a href="/p/1">Item one</a><img src="a.png"></div></body>"#
        );
        assert!(!cleaned.truncated);
    }

    #[test]
    fn truncates_on_char_boundary() {
        let cleaned = clean_html("<body><p>ação ação ação</p></body>", 12);
        assert!(cleaned.truncated);
        assert_eq!(cleaned.html.chars().count(), 12);
    }
}
