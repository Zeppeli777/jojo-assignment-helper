//! Johnny-Style 主题与色板（GPUI 版，精确映射 `Johnny-Style/src/tokens.css`）。

use gpui::{App, Hsla, Window, rgb};
use gpui_component::{Theme, ThemeMode as ComponentThemeMode};

/// 主题模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

impl ThemeMode {
    /// 从环境变量 `JOJO_GUI_THEME` 读取初始主题（`dark` / `light`，默认 `light`）。
    pub fn from_env() -> Self {
        match std::env::var("JOJO_GUI_THEME")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "dark" => Self::Dark,
            _ => Self::Light,
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }

    pub fn palette(self) -> JnPalette {
        match self {
            Self::Light => JnPalette::light(),
            Self::Dark => JnPalette::dark(),
        }
    }

    #[allow(dead_code)] // 供 Phase 2B 面板便捷判断深色模式
    pub fn is_dark(self) -> bool {
        self == Self::Dark
    }
}

/// Johnny-Style 色板（精确取自 `tokens.css`）。
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // 完整 Johnny-Style 色板，surface_hero 供 Phase 2B Hero 卡片使用
pub struct JnPalette {
    pub surface_page: Hsla,
    pub surface_card: Hsla,
    pub surface_subtle: Hsla,
    pub surface_hero: Hsla,
    pub brand_blue: Hsla,
    pub brand_pink: Hsla,
    pub brand_gold: Hsla,
    pub navy_800: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub border_default: Hsla,
    pub border_strong: Hsla,
    pub status_success: Hsla,
    pub status_error: Hsla,
    pub user_tint: Hsla,
    pub is_dark: bool,
}

impl JnPalette {
    pub fn light() -> Self {
        Self {
            surface_page: rgb(0xFB_F7_EF).into(),   // --jn-paper #fbf7ef
            surface_card: rgb(0xFF_FF_FF).into(),   // #ffffff
            surface_subtle: rgb(0xF7_F4_EE).into(), // --jn-gray-50 #f7f4ee
            surface_hero: rgb(0x2E_3D_7D).into(),   // --jn-navy-800 #2e3d7d
            brand_blue: rgb(0x2F_A3_DE).into(),     // --jn-blue-500 #2fa3de
            brand_pink: rgb(0xEE_7D_B5).into(),     // --jn-pink-500 #ee7db5
            brand_gold: rgb(0xE2_B2_3C).into(),     // --jn-gold-500 #e2b23c
            navy_800: rgb(0x2E_3D_7D).into(),
            text_primary: rgb(0x23_2F_5E).into(), // --jn-navy-900 #232f5e
            text_secondary: rgb(0x5E_6D_A8).into(),
            border_default: rgb(0xDC_D4_C4).into(), // --jn-gray-200 #dcd4c4
            border_strong: rgb(0x3A_4C_99).into(),  // --jn-navy-700 #3a4c99
            status_success: rgb(0x2E_9E_6B).into(),
            status_error: rgb(0xD8_4A_6B).into(),
            user_tint: rgb(0xEA_F7_FD).into(), // --jn-blue-50 #eaf7fd
            is_dark: false,
        }
    }

    pub fn dark() -> Self {
        Self {
            surface_page: rgb(0x0C_15_30).into(),   // #0c1530
            surface_card: rgb(0x16_22_4A).into(),   // #16224a
            surface_subtle: rgb(0x11_1C_40).into(), // #111c40
            surface_hero: rgb(0x23_31_69).into(),
            brand_blue: rgb(0x6F_C9_EF).into(), // --jn-blue-300 #6fc9ef
            brand_pink: rgb(0xF5_A9_CD).into(), // --jn-pink-300 #f5a9cd
            brand_gold: rgb(0xF1_D3_7D).into(), // --jn-gold-300 #f1d37d
            navy_800: rgb(0x2E_3D_7D).into(),
            text_primary: rgb(0xEE_F2_FF).into(),   // #eef2ff
            text_secondary: rgb(0x9F_B0_E0).into(), // #9fb0e0
            border_default: rgb(0x26_35_6B).into(), // #26356b
            border_strong: rgb(0x5C_70_C4).into(),  // #5c70c4
            status_success: rgb(0x4C_C5_8E).into(),
            status_error: rgb(0xF0_78_95).into(),
            user_tint: rgb(0x19_2B_5A).into(),
            is_dark: true,
        }
    }
}

/// Johnny-Style 语义色调。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // 完整语义色枚举，Error 供 Phase 2B 工具卡/审批按钮使用
pub enum Tone {
    Blue,
    Pink,
    Gold,
    Navy,
    Ghost,
    Success,
    Error,
}

impl Tone {
    /// 返回 `(填充色, 边框色, 文字色)`。
    pub fn colors(self, p: &JnPalette) -> (Hsla, Option<Hsla>, Hsla) {
        let dark_ink: Hsla = rgb(0x17_24_49).into();
        let white: Hsla = rgb(0xFF_FF_FF).into();
        match self {
            Self::Blue => (p.brand_blue, None, dark_ink),
            Self::Pink => (p.brand_pink, None, dark_ink),
            Self::Gold => (p.brand_gold, None, dark_ink),
            Self::Navy => (p.navy_800, None, white),
            Self::Ghost => (p.surface_card, Some(p.border_strong), p.text_primary),
            Self::Success => (p.status_success, None, dark_ink),
            Self::Error if p.is_dark => (p.status_error, None, dark_ink),
            Self::Error => (p.status_error, None, white),
        }
    }
}

/// 平台默认 CJK 字体族（DirectWrite / CoreText / fontconfig 会自动回退）。
pub fn cjk_font_family() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Microsoft YaHei"
    }
    #[cfg(target_os = "macos")]
    {
        "PingFang SC"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "Noto Sans CJK SC"
    }
}

/// 将 Johnny-Style 色板同步到 `gpui_component::Theme`，使 Input / TextView / Scrollbar 视觉一致。
pub fn sync_component_theme(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    let comp_mode = match mode {
        ThemeMode::Light => ComponentThemeMode::Light,
        ThemeMode::Dark => ComponentThemeMode::Dark,
    };
    Theme::change(comp_mode, window, cx);
    let p = mode.palette();
    let white: Hsla = rgb(0xFF_FF_FF).into();
    let dark_ink: Hsla = rgb(0x17_24_49).into();
    let theme = Theme::global_mut(cx);
    theme.colors.background = p.surface_page;
    theme.colors.foreground = p.text_primary;
    theme.colors.muted = p.surface_subtle;
    theme.colors.muted_foreground = p.text_secondary;
    theme.colors.border = p.border_default;
    theme.colors.input = p.border_default;
    theme.colors.caret = p.brand_blue;
    theme.colors.ring = p.brand_blue;
    theme.colors.selection = p.brand_blue.opacity(0.35);
    theme.colors.primary = p.navy_800;
    theme.colors.primary_foreground = white;
    theme.colors.secondary = p.surface_subtle;
    theme.colors.secondary_foreground = p.text_primary;
    theme.colors.accent = p.user_tint;
    theme.colors.accent_foreground = p.text_primary;
    theme.colors.danger = p.status_error;
    theme.colors.danger_foreground = if p.is_dark { dark_ink } else { white };
    theme.colors.success = p.status_success;
    theme.colors.success_foreground = dark_ink;
    theme.colors.link = p.brand_blue;
    theme.colors.link_hover = p.border_strong;
    theme.colors.popover = p.surface_card;
    theme.colors.popover_foreground = p.text_primary;
    theme.colors.sidebar = p.surface_subtle;
    theme.colors.sidebar_foreground = p.text_primary;
    theme.colors.sidebar_border = p.border_default;
    theme.colors.list = p.surface_card;
    theme.colors.list_hover = p.user_tint;
    theme.colors.list_active = p.user_tint;
    theme.colors.list_active_border = p.brand_blue;
    theme.colors.progress_bar = p.brand_blue;
    theme.colors.table = p.surface_card;
    theme.colors.table_head = p.surface_subtle;
    theme.colors.table_head_foreground = p.text_primary;
    theme.colors.table_even = p.surface_subtle;
    theme.colors.table_active = p.user_tint;
    theme.colors.table_active_border = p.brand_blue;
    theme.font_family = cjk_font_family().into();
}
