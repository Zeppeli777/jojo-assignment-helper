use std::fmt::Write;

use pulldown_cmark::{Alignment, Event, Options, Parser, Tag, TagEnd};
use xml::escape::escape_str_pcdata;

use super::DocxError;

const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

pub(super) fn styles() -> String {
    let mut xml = format!(
        r#"<w:styles xmlns:w="{WORD}">
<w:style w:type="paragraph" w:default="1" w:styleId="Normal">
<w:name w:val="Normal"/><w:pPr><w:spacing w:after="120" w:line="360" w:lineRule="auto"/></w:pPr>
<w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/>
<w:sz w:val="24"/><w:lang w:val="en-US" w:eastAsia="zh-CN"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="CodeBlock"><w:name w:val="Code Block"/>
<w:basedOn w:val="Normal"/><w:pPr><w:shd w:val="clear" w:fill="F2F4F7"/>
<w:spacing w:before="80" w:after="160" w:line="280" w:lineRule="auto"/>
<w:ind w:left="180" w:right="180"/></w:pPr>
<w:rPr><w:rFonts w:ascii="Consolas" w:hAnsi="Consolas" w:eastAsia="等线"/><w:sz w:val="20"/></w:rPr></w:style>"#
    );
    for (index, size) in [36, 32, 28, 26, 24, 24].into_iter().enumerate() {
        let level = index + 1;
        write!(xml, r#"<w:style w:type="paragraph" w:styleId="Heading{level}">
<w:name w:val="heading {level}"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/>
<w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="240" w:after="120"/><w:outlineLvl w:val="{index}"/></w:pPr>
<w:rPr><w:rFonts w:ascii="Arial" w:hAnsi="Arial" w:eastAsia="黑体"/><w:b/><w:sz w:val="{size}"/></w:rPr></w:style>"#).unwrap();
    }
    xml.push_str("</w:styles>");
    xml
}

#[derive(Default)]
struct Document {
    xml: String,
    paragraph_open: bool,
    strong: usize,
    emphasis: usize,
    // 一个 Markdown 列表对应一个编号实例。嵌套只改变缩进，不打断外层计数。
    lists: Vec<(usize, bool)>,
    numbering: String,
    next_number: usize,
    columns: Vec<Alignment>,
    column: usize,
    header: bool,
}

impl Document {
    fn close_paragraph(&mut self) {
        if self.paragraph_open {
            self.xml.push_str("</w:p>");
            self.paragraph_open = false;
        }
    }

    fn paragraph(&mut self, style: &str) {
        self.close_paragraph();
        self.paragraph_open = true;
        self.xml.push_str("<w:p><w:pPr>");
        if !style.is_empty() {
            write!(self.xml, r#"<w:pStyle w:val="{style}"/>"#).unwrap();
        }
        let indent = self.lists.len() * 420;
        if let Some((id, first)) = self.lists.last_mut() {
            if std::mem::take(first) {
                write!(self.xml, r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="{id}"/></w:numPr><w:ind w:left="{indent}" w:hanging="360"/>"#).unwrap();
            } else {
                write!(self.xml, r#"<w:ind w:left="{indent}"/>"#).unwrap();
            }
        }
        if let Some(alignment) = self.columns.get(self.column) {
            let align = match alignment {
                Alignment::Center => "center",
                Alignment::Right => "right",
                _ => "left",
            };
            write!(self.xml, r#"<w:jc w:val="{align}"/>"#).unwrap();
        }
        self.xml.push_str("</w:pPr>");
    }

    fn text(&mut self, text: &str, code: bool) {
        if !self.paragraph_open {
            // 紧凑列表项没有单独的 Paragraph 事件。
            self.paragraph("");
        }
        self.xml.push_str("<w:r><w:rPr>");
        if code {
            self.xml
                .push_str(r#"<w:rFonts w:ascii="Consolas" w:hAnsi="Consolas" w:eastAsia="等线"/>"#);
        }
        if self.strong > 0 || self.header {
            self.xml.push_str("<w:b/>");
        }
        if self.emphasis > 0 {
            self.xml.push_str("<w:i/>");
        }
        if code {
            self.xml
                .push_str(r#"<w:sz w:val="21"/><w:shd w:val="clear" w:fill="E9EDF3"/>"#);
        }
        self.xml.push_str("</w:rPr>");
        for chunk in text.split_inclusive(['\t', '\n']) {
            let content = chunk.trim_end_matches(['\t', '\n']);
            if !content.is_empty() {
                write!(
                    self.xml,
                    r#"<w:t xml:space="preserve">{}</w:t>"#,
                    escape_str_pcdata(content)
                )
                .unwrap();
            }
            if chunk.ends_with('\t') {
                self.xml.push_str("<w:tab/>");
            } else if chunk.ends_with('\n') {
                self.xml.push_str("<w:br/>");
            }
        }
        self.xml.push_str("</w:r>");
    }

    fn list(&mut self, start: Option<u64>) {
        self.close_paragraph();
        self.next_number += 1;
        let id = self.next_number;
        let kind = usize::from(start.is_some());
        let start = start.unwrap_or(1);
        write!(self.numbering, r#"<w:num w:numId="{id}"><w:abstractNumId w:val="{kind}"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="{start}"/></w:lvlOverride></w:num>"#).unwrap();
        self.lists.push((id, false));
    }

    fn table(&mut self, columns: Vec<Alignment>) {
        self.close_paragraph();
        self.columns = columns;
        self.xml
            .push_str(r#"<w:tbl><w:tblPr><w:tblW w:w="5000" w:type="pct"/><w:tblBorders>"#);
        for edge in ["top", "left", "bottom", "right", "insideH", "insideV"] {
            write!(
                self.xml,
                r#"<w:{edge} w:val="single" w:sz="4" w:color="ABB8CB"/>"#
            )
            .unwrap();
        }
        self.xml.push_str("</w:tblBorders></w:tblPr><w:tblGrid>");
        let width = 9026 / self.columns.len().max(1);
        for _ in &self.columns {
            write!(self.xml, r#"<w:gridCol w:w="{width}"/>"#).unwrap();
        }
        self.xml.push_str("</w:tblGrid>");
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Heading { level, .. } => self.paragraph(&format!("Heading{}", level as u8)),
            Tag::Paragraph | Tag::HtmlBlock => self.paragraph(""),
            Tag::Strong => self.strong += 1,
            Tag::Emphasis => self.emphasis += 1,
            Tag::CodeBlock(_) => self.paragraph("CodeBlock"),
            Tag::List(start) => self.list(start),
            Tag::Item => {
                if let Some((_, first)) = self.lists.last_mut() {
                    *first = true;
                }
            }
            Tag::Table(columns) => self.table(columns),
            Tag::TableHead | Tag::TableRow => {
                self.header = matches!(tag, Tag::TableHead);
                self.column = 0;
                self.xml.push_str("<w:tr>");
                if self.header {
                    self.xml.push_str("<w:trPr><w:tblHeader/></w:trPr>");
                }
            }
            Tag::TableCell => {
                self.xml.push_str("<w:tc>");
                if self.header {
                    self.xml
                        .push_str(r#"<w:tcPr><w:shd w:val="clear" w:fill="DFE8F3"/></w:tcPr>"#);
                }
                self.paragraph("");
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph
            | TagEnd::Heading(_)
            | TagEnd::HtmlBlock
            | TagEnd::Item
            | TagEnd::CodeBlock => self.close_paragraph(),
            TagEnd::Strong => self.strong -= 1,
            TagEnd::Emphasis => self.emphasis -= 1,
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::TableCell => {
                self.close_paragraph();
                self.xml.push_str("</w:tc>");
                self.column += 1;
            }
            TagEnd::TableHead | TagEnd::TableRow => {
                self.xml.push_str("</w:tr>");
                self.header = false;
            }
            TagEnd::Table => {
                self.xml.push_str("</w:tbl>");
                self.columns.clear();
            }
            _ => {}
        }
    }
}

pub(super) fn document(markdown: &str) -> Result<(String, String), DocxError> {
    let mut doc = Document {
        xml: format!(r#"<w:document xmlns:w="{WORD}"><w:body>"#),
        numbering: format!(
            r#"<w:numbering xmlns:w="{WORD}">
<w:abstractNum w:abstractNumId="0"><w:multiLevelType w:val="singleLevel"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/><w:lvlJc w:val="left"/></w:lvl></w:abstractNum>
<w:abstractNum w:abstractNumId="1"><w:multiLevelType w:val="singleLevel"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:lvlJc w:val="left"/></w:lvl></w:abstractNum>"#
        ),
        ..Default::default()
    };
    let mut events = Parser::new_ext(markdown, Options::ENABLE_TABLES).peekable();
    while let Some(event) = events.next() {
        match event {
            Event::Start(tag) => doc.start(tag),
            Event::End(tag) => doc.end(tag),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                let content = if matches!(events.peek(), Some(Event::End(TagEnd::CodeBlock))) {
                    text.strip_suffix('\n').unwrap_or(&text)
                } else {
                    &text
                };
                doc.text(content, false);
            }
            Event::Code(text) => doc.text(&text, true),
            Event::SoftBreak | Event::HardBreak => doc.text("\n", false),
            Event::Rule => {
                doc.paragraph("");
                doc.text("——", false);
                doc.close_paragraph();
            }
            _ => {}
        }
    }
    doc.close_paragraph();
    doc.xml.push_str(r#"<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr></w:body></w:document>"#);
    doc.numbering.push_str("</w:numbering>");
    // Markdown 数字实体解码后也可能产生非法控制字符。
    if !doc.xml.chars().all(xml::common::is_xml10_char) {
        return Err(DocxError::InvalidCharacter);
    }
    Ok((doc.xml, doc.numbering))
}
