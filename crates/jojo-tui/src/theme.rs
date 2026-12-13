//! Johnny-Style TUI 配色板（参考 `Johnny-Style/src/tokens.css` 深色午夜靛蓝主题）。
//!
//! 面向 Windows Terminal（真彩 RGB），保持终端高对比度与可读性。

use ratatui::style::Color;

/// 赛道蓝 Track Blue (`#6FC9EF`)
pub const TRACK_BLUE: Color = Color::Rgb(0x6F, 0xC9, 0xEF);
/// 亮赛道蓝 (`#2FA3DE`)
pub const TRACK_BLUE_STRONG: Color = Color::Rgb(0x2F, 0xA3, 0xDE);
/// 星粉 Star Pink (`#F5A9CD`)
pub const STAR_PINK: Color = Color::Rgb(0xF5, 0xA9, 0xCD);
/// 马蹄金 Horseshoe Gold (`#F1D37D`)
pub const HORSESHOE_GOLD: Color = Color::Rgb(0xF1, 0xD3, 0x7D);
/// 骑手靛蓝 Jockey Indigo (`#16224A`)
pub const JOCKEY_INDIGO: Color = Color::Rgb(0x16, 0x22, 0x4A);
/// 午夜深蓝底 Deep Navy (`#0C1530`)
pub const DEEP_NAVY: Color = Color::Rgb(0x0C, 0x15, 0x30);
/// 徽章靛蓝 (`#2E3D7D`)
pub const BADGE_INDIGO: Color = Color::Rgb(0x2E, 0x3D, 0x7D);
/// 主字色 (`#EEF2FF`)
pub const INK_PRIMARY: Color = Color::Rgb(0xEE, 0xF2, 0xFF);
/// 次字色 (`#9FB0E0`)
pub const INK_SECONDARY: Color = Color::Rgb(0x9F, 0xB0, 0xE0);
/// 默认边框 (`#26356B`)
pub const BORDER_DEFAULT: Color = Color::Rgb(0x26, 0x35, 0x6B);
/// 强调边框 (`#5C70C4`)
pub const BORDER_STRONG: Color = Color::Rgb(0x5C, 0x70, 0xC4);
/// 成功绿 (`#4CC58E`)
pub const STATUS_SUCCESS: Color = Color::Rgb(0x4C, 0xC5, 0x8E);
/// 错误红粉 (`#F07895`)
pub const STATUS_ERROR: Color = Color::Rgb(0xF0, 0x78, 0x95);
