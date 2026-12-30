//! 不启动 Office/pandoc。实际解压并校验每个条目的 CRC、XML 和关系。
use std::collections::BTreeMap;

use async_zip::base::read::mem::ZipFileReader;
use jojo_tools::docx::{DocxError, from_markdown};
use roxmltree::Document;

const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

async fn unpack(markdown: &str) -> BTreeMap<String, String> {
    let bytes = from_markdown(markdown).await.unwrap();
    let zip = ZipFileReader::new(bytes).await.unwrap();
    let mut parts = BTreeMap::new();
    for (i, entry) in zip.file().entries().iter().enumerate() {
        let name = entry.filename().as_str().unwrap().to_owned();
        let date = entry.last_modification_date();
        assert_eq!((date.year(), date.month(), date.day()), (1980, 1, 1));
        let mut xml = String::new();
        zip.reader_with_entry(i)
            .await
            .unwrap()
            .read_to_string_checked(&mut xml)
            .await
            .unwrap();
        Document::parse(&xml).unwrap();
        assert!(parts.insert(name, xml).is_none());
    }
    parts
}

#[tokio::test]
async fn package_has_complete_internal_relationships_and_content_types() {
    let parts = unpack("# 归档\n\n[说明](https://invalid.example) ![图注](file:///missing)").await;
    assert_eq!(parts.len(), 6);
    let types = Document::parse(&parts["[Content_Types].xml"]).unwrap();
    for name in ["document", "styles", "numbering"] {
        let part = format!("/word/{name}.xml");
        assert!(types.descendants().any(|n| {
            n.attribute("PartName") == Some(&part)
                && n.attribute("ContentType")
                    .unwrap()
                    .contains("wordprocessingml")
        }));
    }
    for (rel, base, count) in [
        ("_rels/.rels", "", 1),
        ("word/_rels/document.xml.rels", "word/", 2),
    ] {
        let rels = Document::parse(&parts[rel]).unwrap();
        let mut seen = std::collections::HashSet::new();
        for node in rels.root_element().children().filter(|n| n.is_element()) {
            assert!(seen.insert(node.attribute("Id").unwrap()));
            assert!(node.attribute("TargetMode").is_none());
            let target = node.attribute("Target").unwrap();
            assert!(parts.contains_key(&format!("{base}{target}")));
        }
        assert_eq!(seen.len(), count);
    }
    assert!(parts["word/document.xml"].contains("图注"));
    assert!(
        !parts
            .values()
            .any(|s| s.contains("invalid.example") || s.contains("file:///"))
    );
}

#[tokio::test]
async fn utf8_chinese_and_escaped_runs_round_trip_without_xml_injection() {
    let parts = unpack("\u{feff}# 采样与混叠 🧪\r\n\r\n### 自测题\r\n\r\n**费曼**：`x < 甲 && y > 乙` 与 &amp;。\n\n第二段。").await;
    let doc = Document::parse(&parts["word/document.xml"]).unwrap();
    assert!(doc.root_element().has_tag_name((WORD, "document")));
    let text = doc
        .descendants()
        .filter(|n| n.has_tag_name((WORD, "t")))
        .filter_map(|n| n.text())
        .collect::<String>();
    assert_eq!(
        text,
        "采样与混叠 🧪自测题费曼：x < 甲 && y > 乙 与 &。第二段。"
    );
    assert_eq!(
        doc.descendants()
            .filter(|n| n.has_tag_name((WORD, "p")))
            .count(),
        4
    );
    for style in ["Heading1", "Heading3"] {
        assert!(
            doc.descendants()
                .any(|n| n.has_tag_name((WORD, "pStyle"))
                    && n.attribute((WORD, "val")) == Some(style))
        );
        assert!(parts["word/styles.xml"].contains(style));
    }
    assert!(parts["word/styles.xml"].contains("eastAsia=\"宋体\""));
    assert!(doc.descendants().any(|n| n.has_tag_name((WORD, "b"))));
    assert!(
        doc.descendants()
            .any(|n| n.attribute((WORD, "ascii")) == Some("Consolas"))
    );
}

#[tokio::test]
async fn native_numbering_handles_tight_nested_and_loose_lists() {
    let parts = unpack("3. 外层甲\n   - 内层\n4. 外层乙\n\n新段\n\n- 一\n\n- 二\n\n  续段").await;
    let doc = Document::parse(&parts["word/document.xml"]).unwrap();
    let numbers: Vec<_> = doc
        .descendants()
        .filter(|n| n.has_tag_name((WORD, "numId")))
        .map(|n| n.attribute((WORD, "val")).unwrap())
        .collect();
    assert_eq!(numbers, ["1", "2", "1", "3", "3"]);
    let nums = &parts["word/numbering.xml"];
    for expected in ["decimal", "bullet", r#"startOverride w:val="3""#] {
        assert!(nums.contains(expected));
    }
}

#[tokio::test]
async fn tables_and_multiline_code_keep_cells_spaces_and_breaks() {
    let parts = unpack("| 项目 | 数值 |\n|:---|---:|\n| 频率 | **500** |\n| 时长 | |\n\n```rust\n  let a = 1;\n\t// 中文 <&>\n```").await;
    let doc = Document::parse(&parts["word/document.xml"]).unwrap();
    let count = |name: &str| {
        doc.descendants()
            .filter(|n| n.has_tag_name((WORD, name)))
            .count()
    };
    assert_eq!((count("tbl"), count("tr"), count("tc")), (1, 3, 6));
    for cell in doc.descendants().filter(|n| n.has_tag_name((WORD, "tc"))) {
        assert!(cell.children().any(|p| p.has_tag_name((WORD, "p"))));
    }
    assert_eq!((count("br"), count("tab")), (1, 1));
    assert!(doc.descendants().any(|n| n.text() == Some("  let a = 1;")));
    assert!(doc.descendants().any(|n| n.text() == Some("// 中文 <&>")));
    assert!(parts["word/document.xml"].contains("CodeBlock"));
}

#[tokio::test]
async fn invalid_input_never_produces_an_unreadable_package() {
    for input in ["", "\u{feff} \r\n"] {
        assert!(matches!(from_markdown(input).await, Err(DocxError::Empty)));
    }
    for input in ["ab\0c", "甲\u{1f}乙", "\u{ffff}"] {
        assert!(matches!(
            from_markdown(input).await,
            Err(DocxError::InvalidCharacter)
        ));
    }
}
