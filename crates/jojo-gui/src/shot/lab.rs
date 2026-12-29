//! 纯绘制的虚拟信号分析仪占位 stub（Phase 2B Author D 移植自 egui 绘制逻辑到 RGBA 缓冲）。

use std::path::Path;

#[allow(dead_code)]
pub const W: f32 = 1120.0;
#[allow(dead_code)]
pub const H: f32 = 630.0;

#[allow(dead_code)]
pub fn save(_image: &image::RgbaImage, _workspace: &Path) -> anyhow::Result<()> {
    anyhow::bail!("shot::lab::save 尚未在 Phase 2B 实现")
}
