//! Chat text as Markdown: what a message's body holds once parsed, where a
//! draft's cursor sits, and rich clipboard text turned back into Markdown.

use htmd::element_handler::{HandlerResult, Handlers};
use markup5ever_rcdom::{Node, NodeData};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use rune::{El, Tx, col, el, text};
use rune_kit::{CopyButton, Markdown, MarkdownStyle};
use ureq::http::Uri;

use super::App;
use super::chat::edited_note;
use crate::image_preview;
use crate::theme::{self, kit};

/// A message body ready to show.
pub(super) struct Body {
    /// Markdown, with each code block swapped for an HTML comment naming it.
    pub text: String,
    /// The Markdown drawn: chat line breaks kept and images as links below
    /// their preview, code blocks in place.
    pub markdown: String,
    pub link: Option<Uri>,
    /// False when the text shows as typed, with no Markdown.
    pub rich: bool,
}

impl Body {
    pub fn plain(text: String) -> Self {
        Self { markdown: String::new(), text, link: None, rich: false }
    }

    pub fn parse(mut text: String) -> Self {
        let mut rich = false;
        let mut in_code = false;
        let mut link = None;
        let mut edits = Vec::new();
        let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
        for (event, range) in Parser::new_ext(&text, options).into_offset_iter() {
            match event {
                Event::Start(Tag::CodeBlock(_)) => {
                    rich = true;
                    in_code = true;
                }
                Event::End(TagEnd::CodeBlock) => in_code = false,
                Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                    rich = true;
                    if link.is_none() {
                        link = image_preview::link(&dest_url);
                    }
                    if text.as_bytes()[range.start] == b'!' {
                        edits.push(image_to_link_below_preview(range.start));
                    }
                }
                Event::Text(s) if !in_code => {
                    rich |= s.as_ref() != &text[range];
                    if link.is_none() {
                        link = s.split_whitespace().find_map(image_preview::link);
                    }
                }
                Event::SoftBreak => edits.push((range, "\\\n".to_owned())),
                // Code text is the code block's, already counted as rich.
                Event::Text(_) | Event::Start(Tag::Paragraph) | Event::End(_) => {}
                _ => rich = true,
            }
        }
        let mut markdown = String::new();
        if rich {
            markdown.clone_from(&text);
            for (range, replacement) in edits.iter().rev() {
                markdown.replace_range(range.clone(), replacement);
            }
        }
        if rich {
            for (range, replacement) in edits.into_iter().rev() {
                text.replace_range(range, &replacement);
            }
        }
        Self { text, markdown, link, rich }
    }
}

/// Draws a message body: its Markdown when it has any, else the text as
/// typed. `edited` follows the text's last line in small type, or sits under
/// it when it doesn't fit or the body has Markdown.
pub(super) fn show(body: &Body, edited: Option<&str>) -> El {
    const GAP: f32 = 6.0;
    if !body.rich {
        let said = text(body.text.clone()).font(theme::text().chat).color(kit().c.text_base).wrap().selectable(true);
        let said = match edited {
            Some(edited) => said.trailing_on_last_line(GAP, edited_note(edited)),
            None => said,
        };
        // As wide as its text, so "edited" follows the words rather than the column's edge.
        return col().w_full().items_start().child(said);
    }
    let markdown = Markdown::new(body.markdown.clone())
        .selectable(true)
        .code_frame(|card: El, frame: &rune_kit::markdown::CodeFrame<'_>| {
            let mut code = frame.source.to_owned();
            if !code.ends_with('\n') {
                code.push('\n');
            }
            let copy = CopyButton::new(code).label("Copy code").copied_label("Copied").help("Copy code").build(kit());
            el().w_full().child(card).child(el().pin(None, Some(4.0), Some(4.0), None).child(copy))
        })
        .on_link_tx(|_app: &mut App, url: &str, tx: &mut Tx| {
            if let Err(error) = tx.open_url(url) {
                tracing::warn!("opening {url}: {error}");
            }
        });
    let style = MarkdownStyle::from_kit(kit()).body_font(theme::text().chat);
    col().w_full().child(markdown.render(&style).w_full()).children(edited.map(edited_note))
}

pub(super) fn in_fenced_code(draft: &str, cursor: usize) -> bool {
    if !draft.contains("```") && !draft.contains("~~~") {
        return false;
    }
    let offset = draft.char_indices().nth(cursor).map_or(draft.len(), |(i, _)| i);
    let with_next_line = format!("{}\nx", &draft[..offset]);
    let next_line = with_next_line.len() - 1;
    let mut fenced = false;
    for (event, range) in Parser::new(&with_next_line).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => fenced = true,
            Event::Text(_) if range.contains(&next_line) => return fenced,
            Event::End(TagEnd::CodeBlock) => fenced = false,
            _ => {}
        }
    }
    false
}

pub(super) fn in_code(draft: &str, cursor: usize) -> bool {
    let offset = draft.char_indices().nth(cursor).map_or(draft.len(), |(i, _)| i);
    let mut probe = draft.to_owned();
    probe.insert(offset, 'x');
    let mut block = false;
    Parser::new(&probe).into_offset_iter().any(|(event, range)| match event {
        Event::Start(Tag::CodeBlock(_)) => {
            block = true;
            false
        }
        Event::End(TagEnd::CodeBlock) => {
            block = false;
            false
        }
        Event::Text(_) if block => range.contains(&offset),
        Event::Code(_) => range.contains(&offset),
        _ => false,
    })
}

/// Markdown for what the clipboard holds as HTML, when it holds any.
pub(super) fn rich_paste(content: &rune::ClipboardContent) -> Option<String> {
    from_html(content.html()?)
}

fn image_to_link_below_preview(bang: usize) -> (std::ops::Range<usize>, String) {
    (bang..bang + 1, String::new())
}

fn from_html(html: &str) -> Option<String> {
    if html.len() > 256 * 1024 {
        return None;
    }
    let converter = htmd::HtmlToMarkdown::builder()
        .skip_tags(vec!["head", "style", "script", "img"])
        .add_handler(vec!["pre", "span", "div"], styled_element)
        .build();
    let tree = converter.html_to_tree(html).ok()?;
    fn within_depth(node: &Node, remaining: usize) -> bool {
        remaining > 0 && node.children.borrow().iter().all(|child| within_depth(child, remaining - 1))
    }
    if !within_depth(&tree, 64) {
        return None;
    }
    let markdown = converter.tree_to_markdown(&tree);
    (!markdown.trim().is_empty()).then_some(markdown)
}

fn styled_element(handlers: &dyn Handlers, element: htmd::Element<'_>) -> Option<HandlerResult> {
    let style = element.attrs.iter().find(|a| a.name.local.as_ref() == "style").map_or("", |a| a.value.as_ref());
    let mut preformatted = element.tag == "pre";
    let mut bold = false;
    let mut italic = false;
    for (property, value) in style.split(';').filter_map(|pair| pair.split_once(':')) {
        match property.trim() {
            "white-space" => preformatted |= matches!(value.trim(), "pre" | "break-spaces"),
            "font-weight" => bold = value.trim() == "bold" || value.trim().parse::<u16>().is_ok_and(|w| w >= 600),
            "font-style" => italic = matches!(value.trim(), "italic" | "oblique"),
            _ => {}
        }
    }
    if preformatted {
        if element.tag == "pre" {
            let children = element.node.children.borrow();
            if let [child] = children.as_slice()
                && matches!(&child.data, NodeData::Element { name, .. } if name.local.as_ref() == "code")
            {
                return handlers.fallback(element);
            }
        }
        let mut code = String::new();
        code_text(element.node, &mut code);
        let ticks = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
        let fence = "`".repeat(3.max(ticks + 1));
        let end = if code.ends_with('\n') { "" } else { "\n" };
        return Some(format!("\n\n{fence}\n{code}{end}{fence}\n\n").into());
    }
    let mut result = handlers.fallback(element)?;
    if bold || italic {
        let marker = "*".repeat(usize::from(bold) * 2 + usize::from(italic));
        let content = &result.content;
        let inner = content.trim();
        if !inner.is_empty() {
            let start = content.len() - content.trim_start().len();
            result.content = format!("{}{marker}{inner}{marker}{}", &content[..start], &content[start + inner.len()..]);
        }
    }
    Some(result)
}

fn code_text(node: &Node, out: &mut String) {
    match &node.data {
        NodeData::Text { contents } => out.push_str(&contents.borrow()),
        NodeData::Element { name, .. } if name.local.as_ref() == "br" => out.push('\n'),
        _ => {
            // Editors such as VS Code put each line in a separate div.
            for (i, child) in node.children.borrow().iter().enumerate() {
                if i > 0 && matches!(&child.data, NodeData::Element { name, .. } if name.local.as_ref() == "div") {
                    out.push('\n');
                }
                code_text(child, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rune::ClipboardContent;

    use crate::app::App;
    use crate::app::chat::{Line, LineKind};
    use crate::app::harness::{Rt, connected, post_of, press, runtime, settle, shows, visible_strings};

    /// What the chat shows for a message: its lines, how many code blocks
    /// it has, and the picture it links to.
    #[test]
    fn a_message_shows_as_it_was_written() {
        for (message, lines, blocks, picture) in [
            ("line one\n  line two\n\nlast", &["line one", "  line two", "last"][..], 0, None),
            ("**line one**\nline two", &["line one", "line two"], 0, None),
            ("    alpha\n    beta\n", &["alpha", "beta"], 1, None),
            ("> ```python\n> print(1)\n> ```", &["print(1)"], 1, None),
            ("- item\n\n      nested\n      code\n", &["item", "nested", "code"], 1, None),
            ("```\na\n```\n```\nb\n```", &["a", "b"], 2, None),
            ("see https://example.org/cat.png!", &["see https://example.org/cat.png!"], 0, Some("cat.png")),
            ("```\nhttps://example.org/in-code.png\n```", &["https://example.org/in-code.png"], 1, None),
            ("```\na\n```\nhttps://example.org/after.png", &["a"], 1, Some("after.png")),
            ("`https://example.org/in-code.png` [photo](https://example.org/p.png)", &[], 0, Some("p.png")),
            ("ftp://example.org/cat.png https://me@example.org/cat.png", &[], 0, None),
        ] {
            let mut app = connected();
            let (post, now) = (post_of(&app, 1), chrono::Local::now().naive_local());
            app.tabs[1].lines = vec![Line::new(now, LineKind::Msg { name: "Marta".into(), post }, message.into())];
            let mut rt = runtime(app, (1100.0, 900.0));
            settle(&mut rt);
            for line in lines {
                assert!(shows(&rt, line), "{message:?} shows {line:?}: {:?}", visible_strings(&rt));
            }
            let shown = rt.elements();
            let copies =
                shown.iter().filter(|e| e.role == "button" && e.accessible_name.as_deref() == Some("Copy code"));
            assert_eq!(copies.count(), blocks, "code blocks in {message:?}");
            let linked = shown.iter().find_map(|e| e.key.as_deref()?.strip_prefix("linked-https://example.org/"));
            assert_eq!(linked, picture, "the picture under {message:?}");
        }
    }

    #[test]
    fn formatted_text_is_pasted_as_markdown_except_into_code() {
        const REVIEW: &str = r#"<p><b>Review</b> <span style="font-style: italic">this</span></p><pre>fn f() {
    println!("**literal**");
}</pre>"#;
        // As VS Code puts a copied selection on the clipboard.
        const EDITOR: &str =
            r#"<div style="white-space: pre"><div><span>line one</span></div><div>    line two &lt; 3</div></div>"#;
        let review = "**Review** *this*\n\n```\nfn f() {\n    println!(\"**literal**\");\n}\n```";
        // The caret is at the bar.
        for (draft, html, pasted) in [
            ("|", REVIEW, review),
            ("|", EDITOR, "```\nline one\n    line two < 3\n```"),
            ("🐈\n```rust\n|", REVIEW, "plain"),
            ("🐈\n```rust\n    body\n```\n|", REVIEW, review),
            ("run `cargo |` first", REVIEW, "plain"),
            ("`|", "<script>alert(1)</script>", "plain"),
        ] {
            let (before, after) = draft.split_once('|').expect("a caret");
            let mut app = connected();
            app.input = rune::TextEdit::new(format!("{before}{after}"));
            app.input.focused = true;
            let mut rt: Rt = runtime(app, (1100.0, 900.0));
            settle(&mut rt);
            for _ in after.chars() {
                press(&mut rt, rune::Key::Left, rune::Mods::NONE);
            }
            rt.paste_content(ClipboardContent::new("plain").with_html(html));
            settle(&mut rt);
            let App { input, .. } = &rt.state;
            assert_eq!(input.text, format!("{before}{pasted}{after}"), "{html} into {draft:?}");
        }
    }

    #[test]
    fn rich_paste_escapes_fences_styles_and_enforces_limits() {
        let paste = |html: &str| super::rich_paste(&ClipboardContent::new("plain").with_html(html));

        assert_eq!(super::rich_paste(&ClipboardContent::new("plain")), None);
        assert_eq!(paste(r#"<pre>let s = "```";</pre>"#).as_deref(), Some("````\nlet s = \"```\";\n````"));
        assert_eq!(paste("<pre>a<br>b</pre>").as_deref(), Some("```\na\nb\n```"));
        assert_eq!(
            paste(r#"<pre><code class="language-rust">fn main() {}</code></pre>"#).as_deref(),
            Some("```rust\nfn main() {}\n```")
        );
        assert_eq!(
            paste(r#"<span style="font-weight: 600">six</span> <span style="font-weight: 500">five</span>"#).as_deref(),
            Some("**six** five")
        );
        assert_eq!(
            paste(r#"<span style="font-weight: bold; font-style: oblique">both</span>"#).as_deref(),
            Some("***both***")
        );
        assert_eq!(paste(r#"<p>a<span style="font-weight: bold"> hi </span>b</p>"#).as_deref(), Some("a **hi** b"));

        let oversized = format!("<p>{}</p>", "a".repeat(256 * 1024));
        assert_eq!(paste(&oversized), None);

        let deep = format!("{}x{}", "<div>".repeat(70), "</div>".repeat(70));
        assert_eq!(paste(&deep), None);
    }
}
