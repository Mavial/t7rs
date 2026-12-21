//! Chat text as Markdown: what a message's body holds once parsed, where a
//! draft's cursor sits, and rich clipboard text turned back into Markdown.

use htmd::element_handler::{HandlerResult, Handlers};
use markup5ever_rcdom::{Node, NodeData};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use rune::{El, Tx, col, el, text};
use rune_kit::{CopyButton, Markdown};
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
    /// The code blocks, in order, with their language.
    pub code: Vec<CodeBlock>,
    /// What every code block's comment starts with, chosen so no text holds it.
    marker: String,
}

/// A code block taken out of a message so it can show with a copy button.
pub(super) struct CodeBlock {
    pub language: String,
    pub code: String,
}

impl Body {
    pub fn plain(text: String) -> Self {
        Self { markdown: String::new(), text, link: None, rich: false, code: Vec::new(), marker: String::new() }
    }

    /// The code block an HTML comment in [`Body::text`] stands for.
    pub fn code_block(&self, html: &str) -> Option<&CodeBlock> {
        if self.marker.is_empty() {
            return None;
        }
        let index = html.trim().strip_prefix(&self.marker)?.strip_suffix("-->")?.parse::<usize>().ok()?;
        self.code.get(index)
    }

    pub fn parse(mut text: String) -> Self {
        let mut rich = false;
        let mut code = None;
        let mut snippets = Vec::new();
        let mut link = None;
        let mut edits = Vec::new();
        let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
        for (event, mut range) in Parser::new_ext(&text, options).into_offset_iter() {
            match event {
                Event::Start(Tag::CodeBlock(kind)) => {
                    rich = true;
                    code = Some((kind, String::new()));
                }
                Event::End(TagEnd::CodeBlock) => {
                    let (kind, contents) = code.take().expect("paired code block events");
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or("").to_owned(),
                        CodeBlockKind::Indented => {
                            // The parser's range begins after the four columns that introduce
                            // indented code. Remove those too, retaining any quote/list prefix.
                            let mut columns = 0;
                            for c in text[..range.start].chars().rev() {
                                match c {
                                    ' ' => columns += 1,
                                    '\t' => columns = 4,
                                    _ => break,
                                }
                                range.start -= 1;
                                if columns == 4 {
                                    break;
                                }
                            }
                            String::new()
                        }
                    };
                    snippets.push((range, lang, contents));
                }
                Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                    rich = true;
                    if link.is_none() {
                        link = image_preview::link(&dest_url);
                    }
                    if text.as_bytes()[range.start] == b'!' {
                        edits.push(image_to_link_below_preview(range.start));
                    }
                }
                Event::Text(s) if code.is_none() => {
                    rich |= s.as_ref() != &text[range];
                    if link.is_none() {
                        link = s.split_whitespace().find_map(image_preview::link);
                    }
                }
                Event::Text(s) => code.as_mut().expect("inside code block").1.push_str(&s),
                Event::SoftBreak => edits.push((range, "\\\n".to_owned())),
                Event::Start(Tag::Paragraph) | Event::End(_) => {}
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
        // Stand-ins retain the surrounding Markdown document, including lists, quotes and
        // link definitions across snippets, while each block shows on its own.
        let mut marker = String::new();
        if !snippets.is_empty() {
            marker.push_str("<!--t7-code");
            while text.contains(&marker) {
                marker.push('_');
            }
            for (index, (range, _, _)) in snippets.iter().enumerate() {
                let newline = if text[range.clone()].ends_with('\n') { "\n" } else { "" };
                edits.push((range.clone(), format!("{marker}{index}-->{newline}")));
            }
            edits.sort_by_key(|(range, _)| range.start);
        }
        if rich {
            for (range, replacement) in edits.into_iter().rev() {
                text.replace_range(range, &replacement);
            }
        }
        let code = snippets.into_iter().map(|(_, language, code)| CodeBlock { language, code }).collect();
        Self { text, markdown, link, rich, code, marker }
    }
}

/// Draws a message body: its Markdown when it has any, else the text as
/// typed. `edited` follows the text's last line in small type, or sits under
/// it when it doesn't fit or the body has Markdown.
pub(super) fn show(body: &Body, edited: Option<&str>) -> El {
    const GAP: f32 = 6.0;
    if !body.rich {
        let said = text(body.text.clone()).font(theme::text().body).color(kit().c.text_base).wrap().selectable(true);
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
    // Paragraphs span the column, so "edited" goes under the last block, as it always did.
    col().w_full().child(markdown.build(kit()).w_full()).children(edited.map(edited_note))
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
    use super::*;

    #[test]
    fn code_blocks_stay_in_the_markdown_document() {
        for (source, count) in [
            ("    alpha\n    beta\n", 1),
            ("> ```python\n> print(1)\n> ```", 1),
            ("- item\n\n      nested\n      code\n", 1),
            ("```\na\n```\n```\nb\n```", 2),
        ] {
            let body = Body::parse(source.into());
            let blocks: Vec<_> = Parser::new(&body.text)
                .filter_map(|event| match event {
                    Event::Html(html) => Some(html),
                    _ => None,
                })
                .collect();
            assert_eq!(blocks.len(), count, "{}", body.text);
            assert!(blocks.iter().all(|html| body.code_block(html).is_some()), "{}", body.text);
        }
    }

    #[test]
    fn styled_clipboard_text_and_editor_code_keep_their_structure() {
        let html = r#"<p><b>Review</b> <span style="font-style: italic">this</span></p><pre>fn f() {
    println!("**literal**");
}</pre>"#;
        let markdown = from_html(html).unwrap();
        assert!(markdown.contains("**Review**") && markdown.contains("*this*"), "{markdown}");
        assert!(markdown.contains("```\nfn f() {\n    println!(\"**literal**\");\n}\n```"), "{markdown}");
        let editor =
            r#"<div style="white-space: pre"><div><span>line one</span></div><div>    line two &lt; 3</div></div>"#;
        let markdown = from_html(editor).unwrap();
        assert_eq!(markdown, "```\nline one\n    line two < 3\n```");
    }

    #[test]
    fn preserves_chat_newlines_and_only_previews_urls_outside_code() {
        let plain = "line one\n  line two\n\nlast";
        let body = Body::parse(plain.into());
        assert_eq!(body.text, plain);
        let body = Body::parse("**line one**\nline two\n\n```\nhttps://example.org/in-code\n```".into());
        assert!(body.text.starts_with("**line one**\\\nline two"));
        assert!(body.link.is_none());
        let body = Body::parse("`https://example.org/in-code` [photo](https://example.org/p.png)".into());
        assert_eq!(body.link.unwrap().path(), "/p.png");
        let draft = "🐈\n```rust\n";
        assert!(in_code(draft, draft.chars().count()));
        let draft = format!("{draft}    body\n```\n");
        assert!(!in_code(&draft, draft.chars().count()));
    }
}
