//! 离线、无模板文件依赖的 WordprocessingML 导出。所有关系都指向包内文件。
//! 仅渲染 Markdown 的可见文字，绝不加载图片、链接、HTML 或其他外部资源。

mod render;

use async_zip::{Compression, ZipDateTimeBuilder, ZipEntryBuilder, base::write::ZipFileWriter};

const CONTENT_TYPES: &str = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
<Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
<Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
</Types>"#;

const ROOT_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

const DOCUMENT_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>
</Relationships>"#;

#[derive(Debug, thiserror::Error)]
pub enum DocxError {
    #[error("Markdown 文本为空")]
    Empty,
    #[error("文本含 XML 1.0 不支持的字符")]
    InvalidCharacter,
    #[error("Word 文档打包失败: {0}")]
    Zip(#[from] async_zip::error::ZipError),
}

/// 返回完整的 .docx 文件字节。纯内存操作，不依赖 tokio runtime 或 pandoc。
pub async fn from_markdown(markdown: &str) -> Result<Vec<u8>, DocxError> {
    let markdown = markdown.trim_start_matches('\u{feff}');
    if markdown.trim().is_empty() {
        return Err(DocxError::Empty);
    }
    if !markdown.chars().all(xml::common::is_xml10_char) {
        return Err(DocxError::InvalidCharacter);
    }

    let (document, numbering) = render::document(markdown)?;
    let styles = render::styles();
    let mut zip = ZipFileWriter::new(Vec::new()).force_no_zip64();
    // ZIP 的默认全零日期是 1980-00-00。用合法纪元，保证相同输入的导出可复现。
    let epoch = ZipDateTimeBuilder::new().year(1980).month(1).day(1).build();
    for (name, xml) in [
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("word/_rels/document.xml.rels", DOCUMENT_RELS),
        ("word/styles.xml", &styles),
        ("word/numbering.xml", &numbering),
        ("word/document.xml", &document),
    ] {
        let entry = ZipEntryBuilder::new(name.to_owned().into(), Compression::Deflate)
            .last_modification_date(epoch);
        zip.write_entry_whole(entry, xml.as_bytes()).await?;
    }
    Ok(zip.close().await?)
}
