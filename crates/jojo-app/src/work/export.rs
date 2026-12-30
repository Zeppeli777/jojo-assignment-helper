//! 同一份转换供另存文件和内存下载使用。导出不修改版本、卡点或 assignment.json。

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::{ArtifactRef, ArtifactStore};

pub async fn artifact_docx(store: &ArtifactStore, file: &ArtifactRef) -> Result<Vec<u8>> {
    ensure!(file.is_markdown(), "只能导出 Markdown 工件");
    ensure!(store.list().contains(file), "作业中不存在该工件");
    let text = store.read(file)?;
    Ok(jojo_tools::docx::from_markdown(&text).await?)
}

/// 显式另存路径只能由本机用户指定；默认位置与工件目录分离，重复导出保留旧文件。
pub async fn export_docx(
    store: &ArtifactStore,
    file: &ArtifactRef,
    output: Option<&Path>,
) -> Result<PathBuf> {
    let bytes = artifact_docx(store, file).await?;
    let dir = if let Some(path) = output {
        ensure!(
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("docx")),
            "输出文件名须以 .docx 结尾"
        );
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_owned()
    } else {
        let dir = store.root().join("exports");
        std::fs::create_dir_all(&dir)?;
        ensure!(
            dir.canonicalize()? == store.root().canonicalize()?.join("exports"),
            "导出目录越界"
        );
        dir
    };
    ensure!(
        !dir.canonicalize()?
            .starts_with(store.artifacts_dir().canonicalize()?),
        "请在工件目录外另存 Word 文档"
    );
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)
        .with_context(|| format!("无法写入目录 {}", dir.display()))?;
    tmp.write_all(&bytes)?;
    let stem = file.file_name();
    let stem = stem.rsplit_once('.').context("无效工件名")?.0;
    let mut n = 1u64;
    loop {
        let path = match output {
            Some(path) => path.to_owned(),
            None if n == 1 => dir.join(format!("{stem}.docx")),
            None => dir.join(format!("{stem}-{n}.docx")),
        };
        match tmp.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(e) if output.is_none() && e.error.kind() == ErrorKind::AlreadyExists => {
                tmp = e.file;
                n += 1;
            }
            Err(e) => {
                return Err(e.error)
                    .with_context(|| format!("无法另存为 {}（不覆盖已有文件）", path.display()));
            }
        }
    }
}
